package proxy

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"encoding/base64"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/netip"
	"strconv"
	"strings"
	"sync/atomic"
	"syscall"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/go-jose/go-jose/v4"
	"github.com/go-jose/go-jose/v4/jwt"
	"github.com/hashimthearab/rust-mcbe/core/localworld"
	"github.com/pion/ice/v5"
	"github.com/pion/webrtc/v5"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
)

// LocalTargetFunc supplies the local server's address and transport together.
type LocalTargetFunc func(context.Context) (localworld.ConnectionTarget, bool, error)

// Neither status requests nor offers may leave loopback through a proxy or redirect.
var loopbackSignalingClient = &http.Client{
	Timeout:       30 * time.Second,
	CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	Transport: &http.Transport{
		IdleConnTimeout:   90 * time.Second,
		ForceAttemptHTTP2: true,
		DialContext:       (&net.Dialer{Control: requireLoopbackIP}).DialContext,
	},
}

// requireLoopbackIP checks the resolved destination before connect, even for a misconfigured localhost.
func requireLoopbackIP(_, address string, _ syscall.RawConn) error {
	destination, err := netip.ParseAddrPort(address)
	if err != nil || !destination.Addr().IsLoopback() {
		return fmt.Errorf("local signaling resolved outside loopback: %q", address)
	}
	return nil
}

// withLocalTarget never routes a selected local world through online discovery or authentication.
func withLocalTarget(local LocalTargetFunc, online func(context.Context) (*resolvedUpstreamTarget, error)) func(context.Context) (*resolvedUpstreamTarget, error) {
	if local == nil {
		return online
	}
	return func(ctx context.Context) (*resolvedUpstreamTarget, error) {
		target, ok, err := local(ctx)
		if err != nil {
			return nil, err
		}
		if !ok {
			return online(ctx)
		}
		switch target.Transport {
		case localworld.TransportNetherNetLAN:
			return resolveLocalLANTarget(ctx, target)
		case localworld.TransportNetherNetHTTP:
			host, port, err := net.SplitHostPort(target.Address)
			ip := net.ParseIP(host)
			portNumber, portErr := strconv.ParseUint(port, 10, 16)
			isLoopback := ip != nil && ip.IsLoopback()
			if err != nil || !isLoopback {
				return nil, fmt.Errorf("local NetherNet target is not a loopback address: %q", target.Address)
			}
			if portErr != nil || portNumber == 0 {
				return nil, fmt.Errorf("local NetherNet target has invalid port: %q", target.Address)
			}
			client := endpoint.ClientConfig{HTTPClient: loopbackSignalingClient}.New()
			return &resolvedUpstreamTarget{
				address:         "http://" + target.Address,
				localServer:     target.Address,
				keylessFallback: true,
				network: localNetherNetNetwork{
					NetherNet:    minecraft.NetherNet{Signaling: localSignaling{client}},
					status:       client,
					loopbackOnly: target.LoopbackOnly,
				},
			}, nil
		default:
			return nil, fmt.Errorf("unsupported local transport %q", target.Transport)
		}
	}
}

// netherNetDialSettings gives one offer the same 4 and 24 ICE characters as
// go-nethernet's default dialer. Pion keeps them for the life of the API,
// so never share these settings between dials or with a listener.
func netherNetDialSettings() webrtc.SettingEngine {
	settings := nethernet.NewSettingEngine()
	var random [21]byte
	rand.Read(random[:])
	settings.SetICECredentials(base64.StdEncoding.EncodeToString(random[:3]), base64.StdEncoding.EncodeToString(random[3:]))
	return settings
}

// forDial applies the route policy to a fresh copy for each login attempt.
func (n localNetherNetNetwork) forDial() minecraft.NetherNet {
	settings := netherNetDialSettings()
	settings.SetIncludeLoopbackCandidate(true)
	if n.loopbackOnly {
		// A higher-ranked LAN or VPN pair would delay loopback nomination by a check interval.
		settings.SetIPFilter(func(info webrtc.IPFilterInfo) bool { return info.IP.IsLoopback() })
		settings.SetRemoteIPFilter(net.IP.IsLoopback)
		settings.SetICEMulticastDNSMode(ice.MulticastDNSModeDisabled)
	}
	n.Dialer.API = webrtc.NewAPI(webrtc.WithSettingEngine(settings))
	return n.NetherNet
}

// errLocalServerNoRoute reports a local server that answered a join without any ICE candidate.
// BDS gathers none from loopback alone, so it cannot be reached while the device is offline.
var errLocalServerNoRoute = errors.New("local server offered no network route; Bedrock Dedicated Server worlds need a network connection")

// localSignaling fails an offer whose SDP answer carries no candidate. The dial would otherwise
// wait forever for one, since the HTTP exchange returns every candidate in that single answer.
type localSignaling struct {
	*endpoint.Client
}

func (s localSignaling) Signal(ctx context.Context, signal *nethernet.Signal) error {
	if signal.Type != nethernet.SignalTypeOffer {
		return s.Client.Signal(ctx, signal)
	}
	// The client delivers the answer to its notifiers before Signal returns.
	answer := &answerWatch{connectionID: signal.ConnectionID}
	stop := s.Client.Notify(answer)
	err := s.Client.Signal(ctx, signal)
	stop()
	if err == nil && answer.candidateless.Load() {
		return errLocalServerNoRoute
	}
	return err
}

// answerWatch records whether the answer to one connection's offer lacked candidates.
type answerWatch struct {
	connectionID  uint64
	candidateless atomic.Bool
}

func (w *answerWatch) NotifySignal(signal *nethernet.Signal) bool {
	if signal.Type != nethernet.SignalTypeAnswer || signal.ConnectionID != w.connectionID {
		return false
	}
	w.candidateless.Store(!sdpHasCandidate(signal.Data))
	return true
}

// sdpHasCandidate reports whether an SDP body has an ICE candidate attribute line.
func sdpHasCandidate(description string) bool {
	for line := range strings.Lines(description) {
		if strings.HasPrefix(line, "a=candidate:") {
			return true
		}
	}
	return false
}

// Local worlds use either LAN discovery or HTTP signaling with a status endpoint.
type localNetherNetNetwork struct {
	minecraft.NetherNet
	status       *endpoint.Client
	loopbackOnly bool
}

func (n localNetherNetNetwork) PingContext(ctx context.Context, address string) ([]byte, error) {
	if n.status == nil {
		return n.NetherNet.PingContext(ctx, address)
	}
	return n.status.PingContext(ctx, address)
}

// DialContext is the signed-out dial. BDS requires a self-signed identity even with
// online mode off; authenticated dials present the account's identity instead.
func (n localNetherNetNetwork) DialContext(ctx context.Context, address string) (net.Conn, error) {
	if n.status == nil {
		return n.forDial().DialContext(ctx, address)
	}
	identity, err := selfSignedIdentity(time.Now())
	if err != nil {
		return nil, err
	}
	n.Dialer.Identity = identity
	return n.forDial().DialContext(ctx, address)
}

// DialContextIdentity binds a signed-out login to the connection key.
func (n localNetherNetNetwork) DialContextIdentity(ctx context.Context, address, token string, key *ecdsa.PrivateKey) (net.Conn, error) {
	return n.forDial().DialContextIdentity(ctx, address, token, key)
}

// DialContextIdentityProvider presents the signed-in login's identity.
func (n localNetherNetNetwork) DialContextIdentityProvider(ctx context.Context, address, token string, key *ecdsa.PrivateKey, provider string) (net.Conn, error) {
	return n.forDial().DialContextIdentityProvider(ctx, address, token, key, provider)
}

// selfSignedLifetime outlives a join left waiting on the server trust question, whose redial
// presents the same identity again.
const selfSignedLifetime = time.Hour

// selfSignedIdentity carries cpk as base64 DER: BDS rejects the JWK form.
func selfSignedIdentity(now time.Time) (*nethernet.Identity, error) {
	key, err := ecdsa.GenerateKey(elliptic.P384(), rand.Reader)
	if err != nil {
		return nil, fmt.Errorf("local NetherNet identity key: %w", err)
	}
	publicKey := login.MarshalPublicKey(&key.PublicKey)
	signer, err := jose.NewSigner(jose.SigningKey{Algorithm: jose.ES384, Key: key}, (&jose.SignerOptions{}).WithHeader("x5u", publicKey))
	if err != nil {
		return nil, fmt.Errorf("local NetherNet identity signer: %w", err)
	}
	token, err := jwt.Signed(signer).Claims(struct {
		jwt.Claims
		PublicKey string `json:"cpk"`
	}{
		Claims:    jwt.Claims{IssuedAt: jwt.NewNumericDate(now), Expiry: jwt.NewNumericDate(now.Add(selfSignedLifetime))},
		PublicKey: publicKey,
	}).Serialize()
	if err != nil {
		return nil, fmt.Errorf("local NetherNet identity token: %w", err)
	}
	return &nethernet.Identity{PrivateKey: key, Token: token, Domain: "self"}, nil
}
