package proxy

import (
	"cmp"
	"context"
	"crypto/ecdsa"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/df-mc/go-xsapi/v2"
	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/catalog"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/hashimthearab/rust-mcbe/core/internal/joinprofile"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/p2p"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/realms"
	"github.com/sandertv/gophertunnel/minecraft/service"
	"github.com/sandertv/gophertunnel/minecraft/service/gatherings"
)

// A raw NetherNet target names its signaling and ID: NetherNetTargetPrefix + signaling + "/" + id.
const (
	NetherNetTargetPrefix     = bridgecontract.NetherNetTargetPrefix
	NetherNetSignalingJSONRPC = bridgecontract.NetherNetSignalingJSONRPC
	NetherNetSignalingHTTP    = bridgecontract.NetherNetSignalingHTTP
)

const (
	netherNetHTTPPrefix     = NetherNetTargetPrefix + NetherNetSignalingHTTP + "/"
	friendTargetPrefix      = bridgecontract.FriendTargetPrefix
	worldInviteTargetPrefix = bridgecontract.WorldInviteTargetPrefix
	realmTargetPrefix       = bridgecontract.RealmTargetPrefix
	realmCodePrefix         = bridgecontract.RealmCodePrefix
)

// remoteServerNetwork is the network for a server named by host:port rather than found on the
// LAN: it joins through the NetherNet HTTP signaling a probe of the address finds, and fails when
// none answers. A nil trust joins any server. A nil relay, for signed-out joins, gathers local
// candidates only.
func remoteServerNetwork(logger *slog.Logger, trust minecraft.ServerTrust, relay *joinRelay) addressedServerNetwork {
	dialer := nethernet.Dialer{Log: logger, AllowIdentitylessServer: true}
	if relay != nil {
		dialer.Credentials = relay.Credentials
	}
	return addressedServerNetwork{NetherNetHTTP: minecraft.NetherNetHTTP{
		NetherNet:   minecraft.NetherNet{Dialer: dialer},
		ServerTrust: trust,
	}, relay: relay}
}

// checkedServerNetwork joins the server at address, asking trust about it. A loopback address signals
// only on this device, since the server there may send its player on unasked.
func checkedServerNetwork(logger *slog.Logger, address string, trust minecraft.ServerTrust, relay *joinRelay) addressedServerNetwork {
	network := remoteServerNetwork(logger, trust, relay)
	if isLoopbackServer(address) {
		network.HTTPClient = loopbackSignalingClient
	}
	return network
}

// loopbackServerNetwork joins a server on this device without first-use trust. It still requires
// the server's identity when trust is configured.
func loopbackServerNetwork(logger *slog.Logger, trust minecraft.ServerTrust) addressedServerNetwork {
	network := remoteServerNetwork(logger, nil, nil)
	network.NetherNet.Dialer.AllowIdentitylessServer = trust == nil
	network.HTTPClient = loopbackSignalingClient
	return network
}

// addressedServerNetwork presents a self-signed identity on signed-out dials, which BDS requires
// even with online-mode off; signed-in dials present the account's.
type addressedServerNetwork struct {
	minecraft.NetherNetHTTP
	relay *joinRelay // the signed-in account's relay config; nil when signed out
}

// withLoginClient makes an addressed server's probe report the version, protocol and device that
// dialer logs in with. A Dialer does this only for a network whose endpoint it selects itself.
func withLoginClient(network minecraft.Network, dialer minecraft.Dialer) minecraft.Network {
	addressed, ok := network.(addressedServerNetwork)
	if !ok {
		return network
	}
	proto := dialer.Protocol
	if proto == nil {
		proto = minecraft.DefaultProtocol
	}
	addressed.ProbeClientInfo = endpoint.ClientInfo{
		Version:  cmp.Or(dialer.ClientData.GameVersion, proto.Ver()),
		Protocol: int(proto.ID()),
		Platform: int(dialer.ClientData.DeviceOS), // an unset device probes and logs in as Android
	}
	return addressed
}

// Select returns the server's network bound to the signaling endpoint a probe finds.
func (n addressedServerNetwork) Select(ctx context.Context, address string) (minecraft.Network, error) {
	return n.bind(ctx, address)
}

// bind probes for the server's signaling endpoint and, once one answers, starts fetching the relay
// config so the request overlaps authentication.
func (n addressedServerNetwork) bind(ctx context.Context, address string) (bound minecraft.NetherNetHTTP, err error) {
	selectionDone := joinprofile.Stage(ctx, "transport_selection")
	selected, err := n.NetherNetHTTP.Select(ctx, address)
	selectionDone()
	if err != nil {
		return bound, err
	}
	bound, ok := selected.(minecraft.NetherNetHTTP)
	if !ok {
		return bound, fmt.Errorf("proxy: probe of an addressed server selected %T", selected)
	}
	joinprofile.Mark(ctx, "nethernet_selected")
	if n.relay != nil {
		n.relay.start()
	}
	return bound, nil
}

// DialContext is the signed-out dial.
func (n addressedServerNetwork) DialContext(ctx context.Context, address string) (net.Conn, error) {
	bound, err := n.bind(ctx, address)
	if err != nil {
		return nil, err
	}
	return dialSignedOut(ctx, bound, address)
}

// dialSignedOut dials network with a self-signed identity.
func dialSignedOut(ctx context.Context, network minecraft.NetherNetHTTP, address string) (net.Conn, error) {
	defer joinprofile.Stage(ctx, "transport_dial")()
	identity, err := selfSignedIdentity(time.Now())
	if err != nil {
		return nil, err
	}
	return network.DialContextIdentityProvider(ctx, address, identity.Token, identity.PrivateKey, identity.Domain)
}

type resolvedUpstreamTarget struct {
	address         string
	localServer     string // host:port of a local world's server, whose address is not one
	lastHop         string // host:port of the last login hop's server, which sends the next transfer
	network         minecraft.Network
	relay           *joinRelay              // signed-in relay config for addressed NetherNet joins and transfers
	clientData      func(*login.ClientData) // applies a joined session's login fields
	loginTokens     service.TokenSource     // account used by the last login hop, nil for offline
	signedIn        signedInClaims          // IDs this join's signed-in logins claim
	profileHash     string                  // persona hash of profileAccount, claimed by its logins in this join
	profileAccount  *authcache.Account      // nil until a login reads its persona
	friend          interface{ Close() error }
	xbox            interface{ Close() error }
	local           interface{ Close() error }
	offline         bool // explicit own-world offline login, never an authentication fallback
	keylessFallback bool // same-device server may admit an offline login when account services are unavailable
	hostOffline     bool // offline only because this host accepts no online login; transfers log in online
	lanFallback     bool // a LAN host that also admits self-signed login when account services fail
	realm           bool // vanilla words a failed Realm join as its own

	// friendDestination is the contract's FriendDestination a joined friend was playing; empty for
	// any other target.
	friendDestination string
}

// realmJoinError marks a failure while joining a Realm.
type realmJoinError struct{ err error }

func (e *realmJoinError) Error() string { return e.err.Error() }
func (e *realmJoinError) Unwrap() error { return e.err }

// matchesAddress checks byte length too so Unicode folds cannot match an ASCII host.
func (target *resolvedUpstreamTarget) matchesAddress(address string) bool {
	return len(address) == len(target.address) && strings.EqualFold(address, target.address)
}

// serverAt returns the host:port of the server a login hop to address reaches.
func (target *resolvedUpstreamTarget) serverAt(address string) string {
	if target.localServer != "" && target.matchesAddress(address) {
		return target.localServer
	}
	return address
}

// close leaves the joined session before shutting down its Xbox services.
func (target *resolvedUpstreamTarget) close() error {
	if target == nil {
		return nil
	}
	var joined error
	if target.friend != nil {
		joined = errors.Join(joined, target.friend.Close())
	}
	if target.xbox != nil {
		joined = errors.Join(joined, target.xbox.Close())
	}
	if target.local != nil {
		joined = errors.Join(joined, target.local.Close())
	}
	return joined
}

// targetServices opens only the clients needed for the selected activity.
type targetServices struct {
	xbox       func(context.Context, *authcache.Account) (*xsapi.Client, error)
	realms     func(context.Context, *authcache.Account) (*realms.Client, error)
	gatherings func(context.Context, *authcache.Account) (*gatherings.Client, error)
}

// resolveUpstreamTarget skips first-use trust only for a plain loopback host:port, which the player
// or another loopback server chose. Other transfers and assignments use explicit signaling.
func resolveUpstreamTarget(ctx context.Context, address string, account *authcache.Account, logger *slog.Logger, trust minecraft.ServerTrust, accountRelay *xboxRelay) (*resolvedUpstreamTarget, error) {
	address = strings.TrimSpace(address)
	if address == "" {
		return nil, errors.New("upstream target is empty")
	}
	lower := strings.ToLower(address)
	if account == nil && requiresAccount(lower) {
		return nil, errors.New("authenticated target requires a Microsoft session")
	}

	resolveContext, cancel := context.WithTimeout(ctx, 45*time.Second)
	defer cancel()
	// Every signed-in target keeps the relay config for addressed transfers, as vanilla's applies
	// to the whole session.
	relay := accountRelay.join()
	withRelay := func(target *resolvedUpstreamTarget, err error) (*resolvedUpstreamTarget, error) {
		if target != nil {
			target.relay = relay
		}
		return target, err
	}
	services := targetServices{xbox: catalog.XboxClient, realms: catalog.RealmsClient, gatherings: catalog.GatheringsClient}
	switch {
	case strings.HasPrefix(lower, friendTargetPrefix):
		return withRelay(services.resolveFriendTarget(resolveContext, address, account, logger, trust, relay))
	case strings.HasPrefix(lower, worldInviteTargetPrefix):
		return withRelay(services.resolveWorldInviteTarget(resolveContext, address, account, logger))
	case strings.HasPrefix(lower, realmTargetPrefix), strings.HasPrefix(lower, realmCodePrefix):
		return withRelay(services.resolveRealmTarget(resolveContext, address, account, logger))
	case strings.HasPrefix(lower, NetherNetTargetPrefix):
		return withRelay(resolveRawNetherNetTarget(resolveContext, address, account, logger, trust, relay))
	case account != nil && isRawNetherNetAddress(address):
		return nil, fmt.Errorf("NetherNet target %q needs its signaling: use %s%s/<id>", address, NetherNetTargetPrefix, NetherNetSignalingJSONRPC)
	case isLoopbackServer(address):
		return withRelay(&resolvedUpstreamTarget{address: address, network: loopbackServerNetwork(logger, trust), keylessFallback: account != nil}, nil)
	default:
		return withRelay(&resolvedUpstreamTarget{address: address, network: remoteServerNetwork(logger, trust, relay)}, nil)
	}
}

// resolveRealmTarget marks both address lookup and subsequent login failures as Realm joins.
func (s targetServices) resolveRealmTarget(ctx context.Context, address string, account *authcache.Account, logger *slog.Logger) (*resolvedUpstreamTarget, error) {
	reportConnectStage(ctx, ConnectStageRealm)
	target, err := s.lookupRealmTarget(ctx, address, account, logger)
	if err != nil {
		return nil, &realmJoinError{err: err}
	}
	target.realm = true
	return target, nil
}

// lookupRealmTarget resolves a Realm ID or invitation code to its signaling ID.
func (s targetServices) lookupRealmTarget(ctx context.Context, address string, account *authcache.Account, logger *slog.Logger) (*resolvedUpstreamTarget, error) {
	client, err := s.realms(ctx, account)
	if err != nil {
		return nil, err
	}
	var realmAddress realms.RealmAddress
	if strings.HasPrefix(strings.ToLower(address), realmTargetPrefix) {
		id, parseErr := strconv.Atoi(strings.TrimSpace(address[len(realmTargetPrefix):]))
		if parseErr != nil || id <= 0 {
			return nil, fmt.Errorf("invalid realm target %q", address)
		}
		realmAddress, err = client.RealmAddress(ctx, id)
	} else {
		code := strings.TrimSpace(address[len(realmCodePrefix):])
		realm, lookupErr := client.Realm(ctx, code)
		if lookupErr == nil {
			realmAddress, err = realm.Address(ctx)
		} else {
			err = lookupErr
		}
	}
	if err != nil {
		return nil, fmt.Errorf("resolve realm %q: %w", address, err)
	}
	if strings.TrimSpace(realmAddress.Address) == "" {
		return nil, fmt.Errorf("resolve realm %q: empty address", address)
	}
	// Vanilla joins a realm only through JSON-RPC signaling to its NetherNet ID.
	id, err := realmAddress.NetherNetID()
	if err != nil {
		return nil, fmt.Errorf("resolve realm %q: %w", address, err)
	}
	return newNetherNetTarget(id, account, logger), nil
}

// resolveFriendTarget refreshes activities at join time and names the kind it found on the target.
// Only a P2P session retains the Xbox client.
func (s targetServices) resolveFriendTarget(ctx context.Context, address string, account *authcache.Account, logger *slog.Logger, trust minecraft.ServerTrust, relay *joinRelay) (found *resolvedUpstreamTarget, err error) {
	xuid := strings.TrimSpace(address[len(friendTargetPrefix):])
	if separator := strings.IndexByte(xuid, ':'); separator >= 0 {
		xuid = xuid[:separator]
	}
	if xuid == "" {
		return nil, fmt.Errorf("invalid friend target %q", address)
	}
	xbl, err := s.xbox(ctx, account)
	if err != nil {
		return nil, err
	}
	retained := false
	defer func() {
		if !retained {
			_ = xbl.Close()
		}
	}()
	worlds, err := catalog.FriendWorlds(ctx, xbl)
	if err != nil {
		return nil, err
	}
	index := slices.IndexFunc(worlds, func(w catalog.FriendWorld) bool { return w.Card.XUID == xuid })
	if index < 0 {
		return nil, fmt.Errorf("friend world %q is no longer joinable", xuid)
	}
	world, kind := worlds[index].World, worlds[index].Kind
	defer func() {
		if found != nil {
			found.friendDestination = kind.Destination()
		}
	}()
	switch kind {
	case catalog.FriendRealm:
		return s.resolveRealmTarget(ctx, realmTargetPrefix+strconv.FormatInt(world.RealmID, 10), account, logger)
	case catalog.FriendExperience:
		client, err := s.gatherings(ctx, account)
		if err != nil {
			return nil, err
		}
		var assignment *gatherings.Address
		if world.ExperienceWorldID != uuid.Nil {
			assignment, err = client.JoinFriend(ctx, world.ExperienceID, world.ExperienceWorldID, strings.TrimSpace(world.FriendID))
		} else {
			assignment, err = client.JoinExperience(ctx, world.ExperienceID)
		}
		if err != nil {
			return nil, fmt.Errorf("join friend's experience: %w", err)
		}
		target, err := GatheringTarget(assignment)
		if err != nil {
			return nil, err
		}
		return resolveRawNetherNetTarget(ctx, target, account, logger, trust, relay)
	}
	session, err := world.Join(ctx)
	if err != nil {
		return nil, fmt.Errorf("join friend world %q: %w", xuid, err)
	}
	target, err := joinedWorldTarget(session, xbl, account, logger)
	if err != nil {
		return nil, fmt.Errorf("join friend world %q: %w", xuid, err)
	}
	retained = true
	return target, nil
}

// joinedWorldTarget dials a joined session's host with the login nonce it issued. The target then owns
// the session and xbl; on failure only the session is closed.
func joinedWorldTarget(session *p2p.Session, xbl *xsapi.Client, account *authcache.Account, logger *slog.Logger) (*resolvedUpstreamTarget, error) {
	joined, err := p2p.ClientTargetFromSession(session)
	if err != nil {
		_ = session.Close()
		return nil, err
	}
	target := newNetherNetTarget(joined.DialAddress(), account, logger)
	target.clientData = joined.ApplyClientData
	target.friend = joined
	target.xbox = xbl
	return target, nil
}

// resolveWorldInviteTarget joins the invited session, which needs no listing and so reaches
// invite-only worlds.
func (s targetServices) resolveWorldInviteTarget(ctx context.Context, address string, account *authcache.Account, logger *slog.Logger) (*resolvedUpstreamTarget, error) {
	xbl, err := s.xbox(ctx, account)
	if err != nil {
		return nil, err
	}
	session, err := catalog.JoinWorldInvite(ctx, account, xbl, strings.TrimSpace(address[len(worldInviteTargetPrefix):]))
	var target *resolvedUpstreamTarget
	if err == nil {
		target, err = joinedWorldTarget(session, xbl, account, logger)
	}
	if err != nil {
		_ = xbl.Close()
		return nil, fmt.Errorf("join world invite: %w", err)
	}
	return target, nil
}

// GatheringTarget returns an explicit signaling target so HTTP assignments retain server trust checks.
func GatheringTarget(address *gatherings.Address) (string, error) {
	if address == nil {
		return "", errors.New("gathering returned no address")
	}
	switch protocol := realms.ParseNetworkProtocol(string(address.NetworkProtocol)); protocol {
	case realms.NetworkProtocolDefault, "":
		return "", errors.New("gathering assigned a RakNet server, which is no longer supported")
	case realms.NetworkProtocolNetherNet:
		host := strings.TrimSpace(address.IPv4Address)
		if host == "" || address.Port == 0 {
			return "", fmt.Errorf("%s assignment has no host or port", protocol)
		}
		return netherNetHTTPPrefix + net.JoinHostPort(host, strconv.Itoa(int(address.Port))), nil
	case realms.NetworkProtocolNetherNetJSONRPC:
		id := strings.TrimSpace(address.NetherNetID)
		if !isRawNetherNetAddress(id) {
			return "", errors.New("gathering assigned an invalid NetherNet ID")
		}
		return NetherNetTargetPrefix + NetherNetSignalingJSONRPC + "/" + id, nil
	default:
		return "", fmt.Errorf("unsupported gathering network protocol %q", address.NetworkProtocol)
	}
}

// resolveRawNetherNetTarget dials nethernet/jsonrpc/<id> through Xbox signaling, or
// nethernet/http/<host:port> through the HTTP signaling a probe of host:port finds.
func resolveRawNetherNetTarget(_ context.Context, address string, account *authcache.Account, logger *slog.Logger, trust minecraft.ServerTrust, relay *joinRelay) (*resolvedUpstreamTarget, error) {
	signaling, value, err := parseNetherNetTarget(address)
	if err != nil {
		return nil, err
	}
	if signaling == NetherNetSignalingHTTP {
		return &resolvedUpstreamTarget{address: value, network: checkedServerNetwork(logger, value, trust, relay)}, nil
	}
	return newNetherNetTarget(value, account, logger), nil
}

// IsNetherNetTarget reports whether address is a valid explicit NetherNet target.
func IsNetherNetTarget(address string) bool {
	if !strings.HasPrefix(strings.ToLower(address), NetherNetTargetPrefix) {
		return false
	}
	_, _, err := parseNetherNetTarget(address)
	return err == nil
}

// parseNetherNetTarget splits nethernet/jsonrpc/<id> or nethernet/http/<host:port> into its
// lower-case signaling and value. Vanilla signals a NetherNet ID only over JSON-RPC, so no other
// signaling is accepted for one, and none is inferred from the value.
func parseNetherNetTarget(address string) (string, string, error) {
	signaling, value, _ := strings.Cut(address[len(NetherNetTargetPrefix):], "/")
	switch signaling = strings.ToLower(signaling); {
	case signaling == NetherNetSignalingJSONRPC && isRawNetherNetAddress(value):
		return signaling, value, nil
	case signaling == NetherNetSignalingHTTP:
		if _, ok := serverHost(value); ok {
			return signaling, value, nil
		}
	}
	return "", "", fmt.Errorf("invalid NetherNet target %q: want %s%s/<id> or %s%s/<host:port>", address, NetherNetTargetPrefix, NetherNetSignalingJSONRPC, NetherNetTargetPrefix, NetherNetSignalingHTTP)
}

// serverHost returns the host of a server address with a port from 1 to 65535.
func serverHost(address string) (string, bool) {
	host, port, err := net.SplitHostPort(address)
	number, portErr := strconv.ParseUint(port, 10, 16)
	return host, err == nil && portErr == nil && host != "" && number != 0
}

// isLoopbackServer reports whether host:port names a server on this device. Only the reserved
// name localhost counts besides loopback IPs, so no lookup can make a remote server look local.
func isLoopbackServer(address string) bool {
	host, ok := serverHost(address)
	if !ok {
		return false
	}
	return strings.ToLower(host) == "localhost" || net.ParseIP(host).IsLoopback()
}

// isLoopbackTransfer reports whether a server on this device sent the player to another one. Only
// then may a transfer skip first-use trust: a remote server must never open a local one unasked.
func isLoopbackTransfer(from, to string) bool {
	return isLoopbackServer(from) && isLoopbackServer(to)
}

// newNetherNetTarget signals over JSON-RPC with the account's Minecraft service token.
func newNetherNetTarget(address string, account *authcache.Account, logger *slog.Logger) *resolvedUpstreamTarget {
	return &resolvedUpstreamTarget{
		address: address,
		network: newScopedNetherNetNetwork(account, logger),
	}
}

// requiresAccount excludes HTTP targets because signed-out sessions can follow transfers.
func requiresAccount(lower string) bool {
	return strings.HasPrefix(lower, friendTargetPrefix) || strings.HasPrefix(lower, worldInviteTargetPrefix) ||
		strings.HasPrefix(lower, realmTargetPrefix) ||
		strings.HasPrefix(lower, realmCodePrefix) ||
		strings.HasPrefix(lower, NetherNetTargetPrefix) && !strings.HasPrefix(lower, netherNetHTTPPrefix)
}

func isRawNetherNetAddress(address string) bool {
	if _, err := strconv.ParseUint(address, 10, 64); err == nil {
		return true
	}
	return uuid.Validate(address) == nil
}

// scopedNetherNetNetwork dials through gophertunnel's NetherNet so authenticated dials present
// the Login's multiplayer token and key as the SDP identity, as vanilla does.
type scopedNetherNetNetwork struct {
	signal minecraft.DialSignalingFunc // fresh signaling per dial; the transport owns and closes it
	logger *slog.Logger
}

func newScopedNetherNetNetwork(serviceSource service.TokenSource, logger *slog.Logger) scopedNetherNetNetwork {
	signal := func(ctx context.Context, _ string) (minecraft.SignalingConn, error) {
		conn, err := p2p.DialClientSignaling(ctx, serviceSource, p2p.ClientSignalingOptions{Log: logger})
		if err != nil {
			return nil, fmt.Errorf("establish NetherNet signaling: %w", err)
		}
		return stunOnlySignaling{conn}, nil
	}
	return scopedNetherNetNetwork{signal: signal, logger: logger}
}

// transport accepts identityless answers as vanilla does, while
// go-nethernet still verifies a server identity that is present.
func (network scopedNetherNetNetwork) transport() minecraft.NetherNet {
	return minecraft.NetherNet{
		DialSignaling: network.signal,
		Dialer:        nethernet.Dialer{Log: network.logger, AllowIdentitylessServer: true},
	}
}

func (network scopedNetherNetNetwork) DialContext(ctx context.Context, address string) (net.Conn, error) {
	defer joinprofile.Stage(ctx, "transport_dial")()
	return wrapNetherNetDial(network.transport().DialContext(ctx, address))
}

// DialContextIdentityProvider is used by minecraft.Dialer for authenticated dials.
func (network scopedNetherNetNetwork) DialContextIdentityProvider(ctx context.Context, address, token string, key *ecdsa.PrivateKey, identityProvider string) (net.Conn, error) {
	defer joinprofile.Stage(ctx, "transport_dial")()
	return wrapNetherNetDial(network.transport().DialContextIdentityProvider(ctx, address, token, key, identityProvider))
}

func wrapNetherNetDial(conn net.Conn, err error) (net.Conn, error) {
	if err != nil {
		return nil, fmt.Errorf("dial NetherNet: %w", err)
	}
	return conn, nil
}

func (scopedNetherNetNetwork) PingContext(context.Context, string) ([]byte, error) {
	return nil, errors.New("NetherNet ping is unsupported")
}

func (scopedNetherNetNetwork) Listen(string) (minecraft.NetworkListener, error) {
	return nil, errors.New("NetherNet listen is unsupported")
}
