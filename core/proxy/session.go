package proxy

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"reflect"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/hashimthearab/rust-mcbe/core/internal/joinprofile"
	"github.com/hashimthearab/rust-mcbe/core/internal/redact"
	"github.com/hashimthearab/rust-mcbe/core/internal/streamnet"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/device"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
	"github.com/sandertv/gophertunnel/minecraft/resource"
)

// sessionConnectTimeout bounds the wait for Connect; a client sends it as soon as it connects.
const sessionConnectTimeout = 10 * time.Second

// errSessionEnded marks a session ended by a terminal message; it classifies as an ordinary close.
var errSessionEnded = fmt.Errorf("proxy: session ended: %w", net.ErrClosed)

// sessionServer serves the session endpoint, where the core makes the only Minecraft login.
// Each connection carries one upstream session: Connect, the handoff, then raw batches both ways.
type sessionServer struct {
	listener      net.Listener
	prepared      *preparedConnections
	transfers     *TransferState
	onDisconnect  func(DisconnectInfo)
	onNetwork     func(NetworkObservation)
	selectTarget  func(ctx context.Context, kind, value string) (string, error) // nil rejects targeted Connects
	dialTarget    func(ctx context.Context, address string) (*resolvedUpstreamTarget, error)
	device        *device.Profile // nil keeps the client's claimed device
	loginDeviceID login.DeviceID  // claimed by signed-in logins; empty claims authcache.LoginDeviceID
	delay         *PacketDelay
	logger        *slog.Logger

	acceptDone chan struct{}
	closing    chan struct{} // closed by close, ending an accept retry wait
	sessions   sync.WaitGroup
	mu         sync.Mutex
	closed     bool
	conns      map[net.Conn]struct{}
}

// start accepts sessions until close; ctx ends every session.
func (server *sessionServer) start(ctx context.Context) {
	server.conns = make(map[net.Conn]struct{})
	server.acceptDone = make(chan struct{})
	server.closing = make(chan struct{})
	go server.accept(ctx)
}

// sessionAcceptRetryLimit caps the backoff after a failed Accept, such as one out of file descriptors.
const sessionAcceptRetryLimit = time.Second

func (server *sessionServer) accept(ctx context.Context) {
	defer close(server.acceptDone)
	var retry time.Duration
	for {
		conn, err := server.listener.Accept()
		if err != nil {
			if errors.Is(err, net.ErrClosed) || ctx.Err() != nil {
				return
			}
			retry = min(max(2*retry, 5*time.Millisecond), sessionAcceptRetryLimit)
			server.logger.Warn("session accept failed; retrying", "error", redact.Error(err), "retry", retry)
			select {
			case <-time.After(retry):
				continue
			case <-ctx.Done():
			case <-server.closing:
			}
			return
		}
		retry = 0
		server.mu.Lock()
		if server.closed {
			server.mu.Unlock()
			_ = conn.Close()
			return
		}
		server.conns[conn] = struct{}{}
		server.sessions.Add(1)
		server.mu.Unlock()
		go func() {
			defer server.sessions.Done()
			err := server.serveConn(ctx, conn)
			server.mu.Lock()
			delete(server.conns, conn)
			server.mu.Unlock()
			_ = conn.Close()
			if err != nil && !streamnet.IsClosed(err) {
				server.logger.Warn("session ended", "error", redact.Error(err))
			}
		}()
	}
}

// close stops accepting, ends every session and waits for them.
func (server *sessionServer) close() error {
	server.mu.Lock()
	if !server.closed {
		close(server.closing)
	}
	server.closed = true
	conns := make([]net.Conn, 0, len(server.conns))
	for conn := range server.conns {
		conns = append(conns, conn)
	}
	server.mu.Unlock()
	err := server.listener.Close()
	for _, conn := range conns {
		_ = conn.Close()
	}
	<-server.acceptDone
	server.sessions.Wait()
	return err
}

// serveConn keeps native archive delivery on the play connection.
func (server *sessionServer) serveConn(ctx context.Context, raw net.Conn) error {
	return server.serveConnWithPacks(ctx, raw, nil)
}

// serveConnWithPacks injects archive delivery at the existing handoff owner.
func (server *sessionServer) serveConnWithPacks(ctx context.Context, raw net.Conn, delivery *sessionPackDelivery) error {
	framed := streamnet.NewFramedConn(raw)
	if err := raw.SetReadDeadline(time.Now().Add(sessionConnectTimeout)); err != nil {
		return err
	}
	frame, err := framed.ReadPacket()
	if err != nil {
		return err
	}
	if err := raw.SetReadDeadline(time.Time{}); err != nil {
		return err
	}
	request, err := decodeSessionConnect(frame)
	var downstream *sessionDownstream
	if err == nil {
		downstream, err = server.newDownstream(request)
	}
	if err != nil {
		return errors.Join(err, refuseSessionConnect(raw, framed, err))
	}
	sessionCtx, cancel := context.WithCancelCause(joinprofile.Start(ctx, request.JoinProfileID))
	defer cancel(nil)
	session := newSessionConn(framed)
	defer func() { _ = session.Close() }()
	if joinprofile.Active(sessionCtx) {
		session.transferWritten = func() { joinprofile.Mark(sessionCtx, "transfer_written") }
	}

	plan, prepared, err := server.prepare(sessionCtx, cancel, session, downstream, request.Target)
	if err != nil {
		if sessionCtx.Err() == nil {
			relayPreLoginDisconnect(session, err)
			reportDisconnect(server.onDisconnect, err)
		}
		return err
	}
	if server.onNetwork != nil && prepared.packAdmission != nil {
		attempt := prepared.packAdmission.attemptID
		server.onNetwork(NetworkObservation{AttemptID: attempt, LocalRuntimeID: session.runtimeID.Load(), RoundTripMillis: plan.latency})
		defer server.onNetwork(NetworkObservation{AttemptID: attempt})
	}
	if delivery != nil {
		if err := delivery.prepare(sessionCtx, &plan); err != nil {
			return errors.Join(err, prepared.close())
		}
	} else {
		// Browser joins never ask about servers, and older browsers reject the transfer's field.
		session.server = prepared.server
	}
	return handOffSession(sessionCtx, session, prepared, plan)
}

// sessionPlan is what the handoff carries, taken from a prepared upstream.
type sessionPlan struct {
	packSink func([]*resource.Pack) error // nil preserves native serial delivery
	latency  func() *uint32
	handoff  sessionHandoff
	packs    []*resource.Pack // content of handoff.Packs, in the same order
	startup  [][]byte         // packets through StartGame
	rest     [][]byte         // the rest of StartGame's batch
}

// prepare joins upstream while watching the client, then reads startup and selects the packs.
// A target is resolved for this session alone. The returned connection owns the upstream leg;
// the caller still owns session.
func (server *sessionServer) prepare(
	ctx context.Context,
	cancel context.CancelCauseFunc,
	session *sessionConn,
	downstream *sessionDownstream,
	target *sessionTarget,
) (plan sessionPlan, prepared *preparedConnection, err error) {
	stopWatch := session.watchPeer(cancel)
	defer stopWatch()
	if target != nil {
		if server.selectTarget == nil || server.dialTarget == nil {
			return plan, nil, errors.New("proxy: session targets are unavailable")
		}
		address, err := server.selectTarget(ctx, target.Kind, target.Value)
		if err != nil {
			return plan, nil, err
		}
		downstream.resolve = func(ctx context.Context) (*resolvedUpstreamTarget, error) {
			return server.dialTarget(ctx, address)
		}
	}
	err = server.prepared.tracked(ctx, func(prepareCtx context.Context) error {
		connected, err := server.prepared.connectPrepared(prepareCtx, downstream)
		if err != nil {
			return errors.Join(err, connected.close())
		}
		prepared = connected
		return nil
	})
	if err != nil {
		return plan, nil, err
	}
	prepared.packetDelay = server.delay
	latency := latencySampler(prepared.upstream)
	// The dial returned at StartGame; the observing wrappers below hide the upstream's game data.
	if game, ok := prepared.upstream.(interface{ GameData() minecraft.GameData }); ok {
		session.runtimeID.Store(game.GameData().EntityRuntimeID)
	}
	prepared.upstream = observeTransfers(prepared.upstream, prepared.server, server.transfers, server.logger)
	defer func() {
		if err != nil {
			err = errors.Join(err, prepared.close())
			prepared = nil
		}
	}()
	owner := prepared
	stopRead := context.AfterFunc(ctx, func() { _ = owner.close() })
	plan.startup, plan.rest, err = readSessionStartup(prepared.upstream)
	if !stopRead() && err == nil {
		err = context.Cause(ctx)
	}
	if err != nil {
		return plan, prepared, err
	}
	// The caller reports a disconnect read above, so the disconnect observer wraps only the relay.
	prepared.upstream = observeDisconnects(prepared.upstream, server.onDisconnect)
	selected, packs, err := selectSessionPacks(prepared.packStack, server.logger)
	prepared.packAdmission.observePolicyOutcome(prepared.packStack, err == nil)
	if err != nil {
		return plan, prepared, err
	}
	stopWatch()
	if err = context.Cause(ctx); err != nil {
		return plan, prepared, err
	}
	identity := prepared.upstream.IdentityData()
	plan.handoff = sessionHandoff{
		Identity:      sessionIdentity{DisplayName: identity.DisplayName, XUID: identity.XUID, UUID: identity.Identity},
		ClientCache:   server.prepared.upstreamClientCache && downstream.clientCache,
		PacksRequired: prepared.packStack.required,
		StackRequired: new(prepared.packStack.snapshot.Required()),
		PackMetadata:  prepared.packStack.sessionMetadata(),
		Packs:         selected,
		TraceConn:     session.traceConn,

		FriendDestination: prepared.friendDestination,
	}
	prepared.releasePacks = referenceSessionPacks(server.prepared.resourcePackCache, selected, packs)
	plan.packs = packs
	plan.latency = latency
	return plan, prepared, nil
}

// handOffSession writes the handoff, the pack archives and the rest of StartGame's batch, then relays.
func handOffSession(ctx context.Context, session *sessionConn, prepared *preparedConnection, plan sessionPlan) error {
	deliveryDone := joinprofile.Stage(ctx, "core_pack_handoff")
	if err := writeSessionHandoff(session, plan); err != nil {
		if errors.Is(err, errSessionEnded) {
			err = nil
		}
		deliveryDone()
		return errors.Join(err, prepared.close())
	}
	deliveryDone()
	prepared.packAdmission.observeLocalHandoff(prepared.packStack)
	return servePreparedConnection(ctx, session, prepared)
}

func writeSessionHandoff(session *sessionConn, plan sessionPlan) error {
	for _, data := range plan.startup {
		session.observeItemRegistry(data)
	}
	frame, err := encodeSessionHandoff(plan.handoff, plan.startup)
	if err != nil {
		return err
	}
	if err := session.writeFrame(frame); err != nil {
		return err
	}
	sink := plan.packSink
	if sink == nil {
		sink = func(packs []*resource.Pack) error { return writeSessionPacks(session.writeFrame, packs) }
	}
	if err := sink(plan.packs); err != nil {
		return err
	}
	for _, data := range plan.rest {
		if err := session.WritePacketRaw(data); err != nil {
			return err
		}
	}
	return session.Flush()
}

// readSessionStartup reads upstream batches through StartGame, which a HandoffAtStartGame dial has
// already received. The packets up to StartGame travel in the handoff; the rest of its batch follows.
func readSessionStartup(upstream packetSession) (startup, rest [][]byte, err error) {
	size := 0
	for {
		batch, err := upstream.ReadBatchRaw(nil)
		if err != nil {
			return nil, nil, err
		}
		for index, raw := range batch {
			if size += len(raw.Data); size > streamnet.MaxCoreFrameLen {
				return nil, nil, errors.New("proxy: session startup packets exceed one frame")
			}
			startup = append(startup, raw.Data)
			if raw.ID == packet.IDStartGame {
				for _, after := range batch[index+1:] {
					rest = append(rest, after.Data)
				}
				return startup, rest, nil
			}
		}
	}
}

// sessionMetadata keeps offer and stack flags even when no archive was selected.
func (stack *selectedResourcePackStack) sessionMetadata() *bridgecontract.PackMetadata {
	offer, snapshot := stack.offer, stack.snapshot
	toggles := snapshot.Experiments()
	experiments := make([]bridgecontract.PackExperiment, len(toggles))
	for i, toggle := range toggles {
		experiments[i] = bridgecontract.PackExperiment{Name: toggle.Name, Enabled: toggle.Enabled}
	}
	return &bridgecontract.PackMetadata{
		OfferRequired:                offer.TexturePackRequired(),
		HasAddOnPacks:                offer.HasAddons(),
		HasScripts:                   offer.HasScripts(),
		ForceDisableVibrantVisuals:   offer.ForceDisableVibrantVisuals(),
		WorldTemplateUUID:            offer.WorldTemplateUUID().String(),
		WorldTemplateVersion:         offer.WorldTemplateVersion(),
		BaseGameVersion:              snapshot.BaseGameVersion(),
		Experiments:                  experiments,
		ExperimentsPreviouslyToggled: snapshot.ExperimentsPreviouslyToggled(),
		EditorPackTypes:              snapshot.EditorPackTypes(),
	}
}

// selectSessionPacks lists the archives to apply from the projected offer and the server's stack.
func selectSessionPacks(stack *selectedResourcePackStack, logger *slog.Logger) ([]sessionPack, []*resource.Pack, error) {
	if stack == nil {
		return nil, nil, errResourcePackStackUnavailable
	}
	var offers []sessionOffer
	for _, entry := range stack.offer.TexturePacks() {
		offers = append(offers, sessionOffer{info: entry.Info(), pack: entry.Pack()})
	}
	var entries []sessionStackEntry
	for _, entry := range stack.snapshot.Entries() {
		entries = append(entries, sessionStackEntry{uuid: entry.UUID(), version: entry.Version(), subPack: entry.SubPackName()})
	}
	// Offer requirements govern acquisition; the stack's own bit governs selection.
	return chooseSessionPacks(offers, entries, stack.snapshot.Required(), logger)
}

// sessionOffer is one offered pack with its acquired content.
type sessionOffer struct {
	info protocol.TexturePackInfo
	pack *resource.Pack
}

// sessionStackEntry is one ResourcePackStack entry as the server sent it.
type sessionStackEntry struct {
	uuid, version, subPack string
}

// chooseSessionPacks selects archives in stack order: an offer repeating an identity keeps its first
// entry, as vanilla requests each identity once; built-in packs need no archive; and an unavailable
// pack, a repeated stack entry or a sub-pack that differs from the offer is skipped, or refuses the
// join when the stack is required. A nil logger drops the skip count.
func chooseSessionPacks(offers []sessionOffer, entries []sessionStackEntry, required bool, logger *slog.Logger) ([]sessionPack, []*resource.Pack, error) {
	refuse := &PackAdmissionError{Reason: PackAdmissionRequiredUnsupported, PackCount: len(offers)}
	byIdentity := make(map[string]sessionOffer, len(offers))
	repeated := 0
	for _, offer := range offers {
		id := resourcePackIdentity(offer.info.UUID.String(), offer.info.Version)
		if _, ok := byIdentity[id]; ok {
			repeated++
			continue
		}
		byIdentity[id] = offer
	}
	if repeated != 0 && logger != nil {
		logger.Warn("ignoring repeated resource-pack offer entries", "count", repeated)
	}
	var selected []sessionPack
	var packs []*resource.Pack
	seen := make(map[string]bool)
	for _, entry := range entries {
		if minecraft.IsBuiltinResourcePack(entry.uuid, entry.version) {
			continue
		}
		// Parsed as the client's selection did, so a stack may spell an offered UUID in any case.
		var id string
		var offer sessionOffer
		if parsed, err := uuid.Parse(entry.uuid); err == nil {
			id = resourcePackIdentity(parsed.String(), entry.version)
			offer = byIdentity[id]
		}
		if offer.pack == nil || seen[id] || offer.info.SubPackName != entry.subPack {
			if required {
				return nil, nil, refuse
			}
			continue
		}
		seen[id] = true
		selected = append(selected, sessionPack{
			UUID: offer.info.UUID.String(), Version: offer.info.Version, SubPack: entry.subPack,
			ContentKey: sessionContentKey(offer.info.ContentKey), Size: uint64(max(offer.pack.Size(), 0)),
		})
		packs = append(packs, offer.pack)
	}
	return selected, packs, nil
}

// sessionDownstream is the login a Connect asks the core to make upstream.
type sessionDownstream struct {
	identity    login.IdentityData
	clientData  login.ClientData // as an offline login claims it
	signedIn    signedInClaims   // what a login with an account claims instead
	clientCache bool
	resolve     func(context.Context) (*resolvedUpstreamTarget, error) // nil uses the core's selection
}

// sessionJoinDownstream lets a session narrow the core's static upstream blob-cache opt-in to the
// client's answer, replace the shared target selection with its own target and claim other IDs once signed in.
type sessionJoinDownstream interface {
	sessionClientCache() bool
	sessionSignedInClaims() signedInClaims
	sessionResolveTarget() func(context.Context) (*resolvedUpstreamTarget, error)
}

func (downstream *sessionDownstream) IdentityData() login.IdentityData { return downstream.identity }
func (downstream *sessionDownstream) ClientData() login.ClientData     { return downstream.clientData }
func (downstream *sessionDownstream) Proto() minecraft.Protocol        { return minecraft.DefaultProtocol }
func (downstream *sessionDownstream) sessionClientCache() bool         { return downstream.clientCache }
func (downstream *sessionDownstream) sessionSignedInClaims() signedInClaims {
	return downstream.signedIn
}
func (downstream *sessionDownstream) sessionResolveTarget() func(context.Context) (*resolvedUpstreamTarget, error) {
	return downstream.resolve
}

// sessionRefusedError carries the lang key a refused Connect is answered with.
type sessionRefusedError struct {
	key string
	err error
}

func (err *sessionRefusedError) Error() string { return err.err.Error() }
func (err *sessionRefusedError) Unwrap() error { return err.err }

// refuseSessionConnect answers a refused Connect with a Disconnect naming why, before the caller closes.
func refuseSessionConnect(raw net.Conn, framed *streamnet.FramedConn, cause error) error {
	key := bridgecontract.DisconnectKeyCantConnect
	var refused *sessionRefusedError
	if errors.As(cause, &refused) {
		key = refused.key
	}
	frame, err := encodeSessionJSON(bridgecontract.SessionKindDisconnect, sessionDisconnect{Message: key})
	if err != nil {
		return err
	}
	if err := raw.SetWriteDeadline(time.Now().Add(sessionConnectTimeout)); err != nil {
		return err
	}
	_, err = framed.Write(frame)
	return err
}

// newDownstream claims the server's device for request, and its login device ID once signed in.
func (server *sessionServer) newDownstream(request sessionConnectRequest) (*sessionDownstream, error) {
	downstream, err := newSessionDownstream(request, server.device)
	if err == nil && server.device != nil && server.loginDeviceID != "" {
		downstream.signedIn.deviceID = server.loginDeviceID
	}
	return downstream, err
}

// newSessionDownstream accepts only the pinned protocol and valid login client data; a device
// replaces the client's claimed device and lets the upstream dialer derive SelfSignedId.
// A core device also scopes offline identity to the install and persona. Without it,
// client device claims remain intact and offline login gets a fresh identity. Claims are sorted either way.
func newSessionDownstream(request sessionConnectRequest, claimed *device.Profile) (*sessionDownstream, error) {
	var clientData login.ClientData
	if err := json.Unmarshal(request.ClientData, &clientData); err != nil {
		return nil, fmt.Errorf("%w: client data: %v", errMalformedSession, err)
	}
	canonicalizeClaims(&clientData)
	signedIn := signedInClaims{clientRandomID: request.SignedInClientRandomID}
	if claimed != nil {
		switch claimed.OS {
		case protocol.DeviceOSX, protocol.DeviceWin10, protocol.DeviceWin32, protocol.DeviceLinux:
			clientData.PlatformType = login.PlatformTypeDesktop
			clientData.MarkClaims("PlatformType")
		case protocol.DeviceIOS:
			clientData.PlatformType = login.PlatformTypeMobile
			clientData.MarkClaims("PlatformType")
		}
		claimed.Apply(&clientData)
	}
	pinned := minecraft.DefaultProtocol
	if request.Protocol != pinned.ID() || clientData.GameVersion != bridgecontract.GameVersion {
		// A newer client protocol finds this core outdated; any other mismatch is the client's, as
		// gophertunnel's listener answers it.
		key := bridgecontract.DisconnectKeyOutdatedClient
		if request.Protocol > pinned.ID() {
			key = bridgecontract.DisconnectKeyOutdatedServer
		}
		return nil, &sessionRefusedError{key: key, err: fmt.Errorf("unsupported session protocol %d/%s; want %d/%s", request.Protocol, clientData.GameVersion, pinned.ID(), bridgecontract.GameVersion)}
	}
	if err := clientData.Validate(); err != nil {
		return nil, &sessionRefusedError{key: clientDataRefusalKey(clientData), err: fmt.Errorf("%w: client data: %v", errMalformedSession, err)}
	}
	if claimed != nil {
		if clientData.DeviceID == "" {
			return nil, fmt.Errorf("%w: core device ID is empty", errMalformedSession)
		}
		signedIn.deviceID = authcache.LoginDeviceID(*claimed)
		clientData.SelfSignedID = ""
		clientData.MarkClaims("SelfSignedId")
	}
	sortClaims(&clientData, "Nonce") // a joined session may set it later; an empty one is not written
	if clientData.DeviceOS == protocol.DeviceAndroid && clientData.PlatformType == login.PlatformTypeDesktop {
		sortClaims(&clientData, "PlatformType") // the dialer claims the mobile platform
	}
	profile := device.Profile{}
	if claimed != nil {
		profile = *claimed
	}
	return &sessionDownstream{
		identity:    authcache.OfflineIdentity(profile, clientData.ThirdPartyName),
		clientData:  clientData,
		signedIn:    signedIn,
		clientCache: request.ClientCache,
	}, nil
}

// sortClaims adds names to the claims data writes and sorts them all by name, as vanilla does and
// MarkClaims does not. Data that was never decoded has no recorded claims and is left alone.
func sortClaims(data *login.ClientData, names ...string) {
	if data.ClaimOrder == nil {
		return
	}
	order := append(slices.Clone(data.ClaimOrder), names...)
	slices.Sort(order)
	data.ClaimOrder = slices.Compact(order)
}

// modelledClaims names the claims login.ClientData has a field for.
var modelledClaims = func() []string {
	var names []string
	for _, field := range reflect.VisibleFields(reflect.TypeFor[login.ClientData]()) {
		switch name, _, _ := strings.Cut(field.Tag.Get("json"), ","); name {
		case "-":
		case "":
			names = append(names, field.Name)
		default:
			names = append(names, name)
		}
	}
	return names
}()

// canonicalizeClaims renames modelled claims a client spelled in another case. They decode into the same field
// but would be written next to the claim the core sets, and a server may then read either.
func canonicalizeClaims(data *login.ClientData) {
	for at, name := range data.ClaimOrder {
		known := slices.IndexFunc(modelledClaims, func(claim string) bool { return strings.EqualFold(claim, name) })
		if known >= 0 && modelledClaims[known] != name {
			delete(data.ExtraData, name)
			data.ClaimOrder[at] = modelledClaims[known]
		}
	}
}

// clientDataRefusalKey names the screen for client data that failed validation: an invalid skin
// or name when replacing only that part makes the data valid, otherwise vanilla's cantConnect.
func clientDataRefusalKey(data login.ClientData) string {
	skinless := data
	skinless.SkinID = "Standard_Custom"
	skinless.SkinData = base64.StdEncoding.EncodeToString(make([]byte, 64*64*4))
	skinless.SkinImageWidth, skinless.SkinImageHeight = 64, 64
	skinless.CapeData, skinless.CapeImageWidth, skinless.CapeImageHeight = "", 0, 0
	skinless.AnimatedImageData = nil
	skinless.SkinGeometry, skinless.SkinResourcePatch = "", ""
	if skinless.Validate() == nil {
		return bridgecontract.DisconnectKeyInvalidSkin
	}
	renamed := data
	renamed.ThirdPartyName = "Steve"
	if renamed.Validate() == nil {
		return bridgecontract.DisconnectKeyInvalidName
	}
	return bridgecontract.DisconnectKeyCantConnect
}
