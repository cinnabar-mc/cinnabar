package proxy

import (
	"context"
	"errors"
	"log/slog"
	"net/http"
	"sync/atomic"
	"testing"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/discovery"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"golang.org/x/oauth2"
)

// fakeLANWorlds lists one world and counts releases.
type fakeLANWorlds struct {
	world     minecraft.LANWorld
	signaling nethernet.Signaling
	released  int
}

func (f *fakeLANWorlds) Find(_ context.Context, id uint64) (minecraft.LANWorld, nethernet.Signaling, func(), error) {
	if id != f.world.NetworkID {
		return minecraft.LANWorld{}, nil, nil, errors.New("not listed")
	}
	return f.world, f.signaling, func() { f.released++ }, nil
}

// A LAN world logs in online only when signed in and the host accepts it, else self-signed, and
// always sends the host's nonce.
func TestResolveLANTargetChoosesLoginAndNonce(t *testing.T) {
	account := authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
	for _, tt := range []struct {
		name        string
		online      bool
		selfSigned  bool
		account     *authcache.Account
		wantOffline bool
		wantErr     bool
	}{
		{name: "signed in, online accepted", online: true, selfSigned: true, account: account},
		{name: "signed out", online: true, selfSigned: true, wantOffline: true},
		{name: "signed in, self-signed only", selfSigned: true, account: account, wantOffline: true},
		{name: "signed out, online only", online: true, wantErr: true},
	} {
		t.Run(tt.name, func(t *testing.T) {
			lan := &fakeLANWorlds{world: minecraft.LANWorld{NetworkID: 42, ServerData: discovery.ServerData{
				LevelName: "World", Nonce: "nonce-1", AcceptsOnlineAuth: tt.online, AcceptsSelfSignedAuth: tt.selfSigned,
			}}}
			target, err := resolveLANTarget(t.Context(), "lan/42", lan, tt.account, nil)
			if tt.wantErr {
				if err == nil || lan.released != 1 {
					t.Fatalf("resolveLANTarget() = %v with %d releases, want an error and a release", err, lan.released)
				}
				return
			}
			if err != nil {
				t.Fatalf("resolveLANTarget() error = %v", err)
			}
			if target.offline != tt.wantOffline || target.address != "42" {
				t.Fatalf("target offline = %t address %q, want offline %t", target.offline, target.address, tt.wantOffline)
			}
			var data login.ClientData
			target.clientData(&data)
			if data.Nonce != "nonce-1" {
				t.Fatalf("nonce = %q, want the host's", data.Nonce)
			}
			if err := target.close(); err != nil || lan.released != 1 {
				t.Fatalf("close() = %v with %d releases, want one", err, lan.released)
			}
		})
	}
}

// Malformed or unlisted LAN targets fail before dialing.
func TestResolveLANTargetRejectsBadTargets(t *testing.T) {
	lan := &fakeLANWorlds{world: minecraft.LANWorld{NetworkID: 42}}
	for _, address := range []string{"lan/", "lan/0", "lan/abc", "lan/43", "lan/192.168.1.4:19132"} {
		if _, err := resolveLANTarget(t.Context(), address, lan, nil, nil); err == nil {
			t.Fatalf("resolveLANTarget(%q) succeeded", address)
		}
	}
	if _, err := resolveLANTarget(t.Context(), "lan/42", nil, nil, nil); err == nil {
		t.Fatal("resolveLANTarget without a LAN service succeeded")
	}
	if !isLANTarget(" LAN/42") || isLANTarget("lanparty.example:19132") {
		t.Fatal("isLANTarget misclassified an address")
	}
}

// A signed-in player logs into a self-signed-only LAN host offline, but a transfer from it logs in
// online and keeps the account's relay config.
func TestLANHostOfflineLoginStaysOnTheHost(t *testing.T) {
	account := authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
	lan := &fakeLANWorlds{world: minecraft.LANWorld{NetworkID: 42, ServerData: discovery.ServerData{AcceptsSelfSignedAuth: true}}}
	target, err := resolveLANTarget(t.Context(), "lan/42", lan, account, new(xboxRelay))
	if err != nil {
		t.Fatalf("resolveLANTarget() error = %v", err)
	}
	if target.relay == nil {
		t.Fatal("transfers from the LAN host lost the account's relay config")
	}
	if !target.offline {
		t.Fatal("a self-signed-only host got an online login")
	}
	tokens := oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "account"})
	if hop := localHopDialer(target, target.address, minecraft.Dialer{}, tokens); hop.TokenSource != nil {
		t.Fatal("the LAN host itself got an online login")
	}
	if hop := localHopDialer(target, "play.example.net:19132", minecraft.Dialer{}, tokens); hop.TokenSource == nil {
		t.Fatal("a transfer from the LAN host kept the offline login")
	}
}

// A signed-in join to a LAN host that also admits self-signed login retries self-signed when the
// account cannot log in before the transport starts, and only then.
func TestLANOnlineLoginFallsBackSelfSignedWhenAccountServicesFail(t *testing.T) {
	account := authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
	defer account.Close()
	for _, tt := range []struct {
		name         string
		failure      error
		wantAttempts int
	}{
		{name: "account services fail", failure: &localBDSLoginError{err: errors.New("no token"), beforeTransport: true}, wantAttempts: 2},
		{name: "host refuses", failure: &localBDSLoginError{err: errors.New("refused"), beforeTransport: false}, wantAttempts: 1},
	} {
		t.Run(tt.name, func(t *testing.T) {
			connections := newPreparedConnections("unused.invalid:19132", account, slog.New(slog.DiscardHandler))
			defer connections.shutdown()
			lan := &fakeLANWorlds{world: minecraft.LANWorld{NetworkID: 42, ServerData: discovery.ServerData{
				AcceptsOnlineAuth: true, AcceptsSelfSignedAuth: true,
			}}}
			connections.resolveTarget = func(ctx context.Context) (*resolvedUpstreamTarget, error) {
				return resolveLANTarget(ctx, "lan/42", lan, account, nil)
			}
			var online []bool
			connections.dialTarget = func(_ context.Context, _ *resolvedUpstreamTarget, dialer minecraft.Dialer) (upstreamSession, error) {
				online = append(online, dialer.TokenSource != nil)
				if len(online) == 1 {
					return nil, tt.failure
				}
				return nil, errors.New("stop")
			}
			_, _ = connections.connect(t.Context(), dialerTestDownstream{
				protocol: minecraft.DefaultProtocol,
				identity: login.IdentityData{DisplayName: "Player", Identity: "player"},
			})
			if len(online) != tt.wantAttempts || !online[0] || (len(online) == 2 && online[1]) {
				t.Fatalf("attempts online = %v, want %d attempts, online first", online, tt.wantAttempts)
			}
		})
	}
}

// refusingLANSignaling counts join offers and refuses each one.
type refusingLANSignaling struct {
	*memorySignaling
	offers atomic.Int32
}

func (s *refusingLANSignaling) Signal(_ context.Context, signal *nethernet.Signal) error {
	if signal.Type == nethernet.SignalTypeOffer {
		s.offers.Add(1)
	}
	return errors.New("stop after the offer")
}

// A LAN host that admits self-signed login gets one self-signed offer when account services fail or
// hang, instead of the join waiting on them.
func TestLANJoinWithoutAccountServices(t *testing.T) {
	for name, service := range map[string]http.RoundTripper{
		"failing": unavailableLocalAccountService{}, "hanging": hungAccountService{},
	} {
		t.Run(name, func(t *testing.T) {
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
			defer cancel()
			account := authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
			defer account.Close()
			hub := &memorySignalHub{peers: map[string]*memorySignaling{}}
			signaling := &refusingLANSignaling{memorySignaling: hub.peer("1")}
			defer signaling.Close()
			lan := &fakeLANWorlds{signaling: signaling, world: minecraft.LANWorld{NetworkID: 42, ServerData: discovery.ServerData{
				AcceptsOnlineAuth: true, AcceptsSelfSignedAuth: true,
			}}}
			connections := newPreparedConnections("unused.invalid:19132", account, slog.New(slog.DiscardHandler))
			defer connections.shutdown()
			connections.httpClient = &http.Client{Transport: service}
			connections.loopbackAccountWait = 50 * time.Millisecond
			connections.resolveTarget = func(ctx context.Context) (*resolvedUpstreamTarget, error) {
				return resolveLANTarget(ctx, "lan/42", lan, account, nil)
			}
			_, err := connections.connect(ctx, dialerTestDownstream{
				protocol: minecraft.DefaultProtocol,
				identity: login.IdentityData{DisplayName: "Local Player", Identity: "local-player"},
			})
			if err == nil || ctx.Err() != nil || signaling.offers.Load() != 1 || lan.released != 1 {
				t.Fatalf("offers = %d, releases = %d, error = %v; want one self-signed offer and a release", signaling.offers.Load(), lan.released, err)
			}
		})
	}
}
