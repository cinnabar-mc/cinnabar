package proxy

import (
	"context"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"sync/atomic"
	"testing"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/sandertv/go-raknet"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
	"golang.org/x/oauth2"
)

func TestLoopbackServerAddresses(t *testing.T) {
	t.Parallel()
	for address, want := range map[string]bool{
		"127.0.0.1:19132": true, "127.8.9.1:1": true, "[::1]:19132": true, "[::ffff:127.0.0.1]:19132": true,
		"localhost:19132": true, "LocalHost:19132": true,
		"localhost.example:19132": false, "127.0.0.1.example:19132": false, "192.168.0.2:19132": false,
		"0.0.0.0:19132": false, "play.example:19132": false, "127.0.0.1": false, ":19132": false, "": false,
	} {
		if got := isLoopbackServer(address); got != want {
			t.Errorf("isLoopbackServer(%q) = %v, want %v", address, got, want)
		}
	}
}

// Only servers on this device may fall back to a local identity; none loses the transfer relay.
func TestSignedInTargetsFallBackOnlyOnLoopback(t *testing.T) {
	account := authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
	defer account.Close()
	relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) { return relayConfig(), nil })
	defer relay.signOut()
	for address, want := range map[string]bool{"127.0.0.1:19132": true, "192.168.0.2:19132": false, "play.example:19132": false} {
		target, err := resolveUpstreamTarget(t.Context(), address, account, slog.New(slog.DiscardHandler), nil, relay.shared)
		if err != nil {
			t.Fatal(err)
		}
		if target.keylessFallback != want || target.relay == nil {
			t.Errorf("%s: fallback = %v, relay = %v; want fallback %v and a relay", address, target.keylessFallback, target.relay, want)
		}
		if usesRelay := target.network.(addressedServerNetwork).relay != nil; usesRelay == want {
			t.Errorf("%s: dial uses the relay = %v", address, usesRelay)
		}
	}
}

// loopbackSignaling answers NetherNet probes like BDS, counts offers and refuses each one.
func loopbackSignaling(t *testing.T, offers *atomic.Int32) string {
	signaling := endpoint.HandlerConfig{Logger: slog.New(slog.DiscardHandler)}.New()
	t.Cleanup(func() { _ = signaling.Close() })
	listener, err := nethernet.ListenConfig{Log: slog.New(slog.DiscardHandler), DisableTrickleICE: true}.Listen(signaling)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = listener.Close() })
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodPost {
			offers.Add(1)
			http.Error(w, "stop after the offer", http.StatusBadRequest)
			return
		}
		signaling.ServeHTTP(w, r)
	}))
	t.Cleanup(server.Close)
	return server.Listener.Addr().String()
}

// hungAccountService never answers, like an unreachable Xbox endpoint.
type hungAccountService struct{}

func (hungAccountService) RoundTrip(request *http.Request) (*http.Response, error) {
	<-request.Context().Done()
	return nil, request.Context().Err()
}

// A server the player added at a loopback address gets one local-identity login when account
// services fail or hang.
func TestAddedLoopbackServerJoinsWithoutAccountServices(t *testing.T) {
	for name, service := range map[string]http.RoundTripper{
		"failing": unavailableLocalAccountService{}, "hanging": hungAccountService{},
	} {
		t.Run(name, func(t *testing.T) {
			var offers atomic.Int32
			address := loopbackSignaling(t, &offers)
			account := authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
			defer account.Close()
			connections := newPreparedConnections(address, account, slog.New(slog.DiscardHandler))
			defer connections.shutdown()
			connections.httpClient = &http.Client{Transport: service}
			connections.loopbackAccountWait = 50 * time.Millisecond
			_, err := connections.connect(t.Context(), dialerTestDownstream{
				protocol: minecraft.DefaultProtocol,
				identity: login.IdentityData{DisplayName: "Local Player", Identity: "local-player"},
			})
			if err == nil || offers.Load() != 1 {
				t.Fatalf("offers = %d, error = %v; want one offline offer", offers.Load(), err)
			}
		})
	}
}

// openLoginTransport opens network as the Dialer does once authentication is done.
func openLoginTransport(ctx context.Context, network minecraft.Network, address string) error {
	selected, err := network.(*accountLogin).Select(ctx, address)
	if err != nil {
		return err
	}
	conn, err := selected.DialContext(ctx, address)
	if err == nil {
		_ = conn.Close()
	}
	return err
}

// A login that reached the server is only retried when the server says it lacks account keys.
func TestLoopbackLoginThatReachedTheServer(t *testing.T) {
	var offers atomic.Int32
	address := loopbackSignaling(t, &offers)
	for reason, wantRetry := range map[int32]bool{
		packet.DisconnectReasonHostWithoutKeys: true, packet.DisconnectReasonNotAuthenticated: false,
	} {
		_, err := dialLoopbackAccount(t.Context(), remoteServerNetwork(slog.New(slog.DiscardHandler), nil, nil), address, time.Hour,
			func(ctx context.Context, network minecraft.Network, address string) (*minecraft.Conn, error) {
				attempt := network.(*accountLogin)
				if _, err := attempt.Select(ctx, address); err != nil || attempt.abandon() {
					t.Errorf("a login that reached the server was abandoned: %v", err)
				}
				return nil, &minecraft.DisconnectPacketError{Reason: reason}
			})
		var failure *localBDSLoginError
		if !errors.As(err, &failure) || failure.admitsOfflineRetry() != wantRetry {
			t.Errorf("reason %d: error = %v, want retry %v", reason, err, wantRetry)
		}
	}
}

// A login ready only after its wait never reaches the server, so it still gets the local retry.
func TestLoopbackLoginReadyAfterItsWait(t *testing.T) {
	var offers atomic.Int32
	address := loopbackSignaling(t, &offers)
	_, err := dialLoopbackAccount(t.Context(), remoteServerNetwork(slog.New(slog.DiscardHandler), nil, nil), address, time.Millisecond,
		func(ctx context.Context, network minecraft.Network, address string) (*minecraft.Conn, error) {
			<-ctx.Done()
			return nil, openLoginTransport(t.Context(), network, address)
		})
	var failure *localBDSLoginError
	if !errors.As(err, &failure) || !failure.admitsOfflineRetry() || !errors.Is(err, errAccountWait) || offers.Load() != 0 {
		t.Fatalf("offers = %d, error = %v; want an account timeout that admits the local retry", offers.Load(), err)
	}
}

// loopbackRakNet accepts RakNet connections and leaves them idle.
func loopbackRakNet(t *testing.T) string {
	listener, err := raknet.Listen("127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = listener.Close() })
	go func() {
		for {
			if _, err := listener.Accept(); err != nil {
				return
			}
		}
	}()
	return listener.Addr().String()
}

// When the prepared transport goes stale, the redial authenticates again: that login has its own
// wait, and only its own outcome decides the local retry.
func TestLoopbackRedialIsItsOwnLogin(t *testing.T) {
	refused := func(reason int32) func(context.Context, minecraft.Network, string) error {
		return func(ctx context.Context, network minecraft.Network, address string) error {
			if err := openLoginTransport(ctx, network, address); err != nil {
				return err
			}
			return &minecraft.DisconnectPacketError{Reason: reason}
		}
	}
	for _, test := range []struct {
		name      string
		wait      time.Duration
		redial    func(context.Context, minecraft.Network, string) error
		wantRetry bool
		wantErr   error
	}{
		{name: "account services hang", wait: 500 * time.Millisecond, wantRetry: true, wantErr: errAccountWait,
			redial: func(ctx context.Context, _ minecraft.Network, _ string) error {
				<-ctx.Done()
				return ctx.Err()
			}},
		{name: "account services fail", wait: time.Hour, wantRetry: true,
			redial: func(context.Context, minecraft.Network, string) error { return errors.New("account service offline") }},
		{name: "server without keys", wait: time.Hour, wantRetry: true, redial: refused(packet.DisconnectReasonHostWithoutKeys)},
		{name: "server refusal", wait: time.Hour, redial: refused(packet.DisconnectReasonNotAuthenticated)},
		{name: "stale again", wait: time.Hour, wantErr: net.ErrClosed,
			redial: func(ctx context.Context, network minecraft.Network, address string) error {
				return errors.Join(openLoginTransport(ctx, network, address), net.ErrClosed)
			}},
	} {
		t.Run(test.name, func(t *testing.T) {
			t.Parallel()
			ctx, cancel := context.WithTimeout(t.Context(), testwait.DefaultTimeout)
			defer cancel()
			dials := 0
			_, err := dialLoopbackAccount(ctx, remoteServerNetwork(slog.New(slog.DiscardHandler), nil, nil), loopbackRakNet(t), test.wait,
				func(ctx context.Context, network minecraft.Network, address string) (*minecraft.Conn, error) {
					if dials++; dials > 1 {
						return nil, test.redial(ctx, network, address)
					}
					return nil, errors.Join(openLoginTransport(ctx, network, address), net.ErrClosed)
				})
			if ctx.Err() != nil {
				t.Fatal("the redial outlasted its account wait")
			}
			var failure *localBDSLoginError
			if !errors.As(err, &failure) || dials != 2 || failure.admitsOfflineRetry() != test.wantRetry || test.wantErr != nil && !errors.Is(err, test.wantErr) {
				t.Fatalf("dials = %d, error = %v; want a redial with retry %v", dials, err, test.wantRetry)
			}
		})
	}
}

// This opt-in probe adds a real loopback BDS with online-mode off as an ordinary server and joins
// it with a saved account whose services hang.
func TestAddedLoopbackLiveBDSReachesWorldWithoutAccountServices(t *testing.T) {
	address := os.Getenv("CINNABAR_TEST_BDS_ADDRESS")
	if address == "" {
		t.Skip("set CINNABAR_TEST_BDS_ADDRESS to an explicitly approved loopback BDS")
	}
	ctx, cancel := context.WithTimeout(t.Context(), 45*time.Second)
	defer cancel()
	account := authcache.NewAccount(ctx, "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
	defer account.Close()
	connections := newPreparedConnections(address, account, slog.New(slog.DiscardHandler))
	defer connections.shutdown()
	connections.httpClient = &http.Client{Transport: hungAccountService{}}
	prepared, err := connections.connect(ctx, dialerTestDownstream{
		protocol: minecraft.DefaultProtocol,
		identity: login.IdentityData{DisplayName: "LocalPlayer", Identity: uuid.NewString()},
	})
	if err != nil {
		t.Fatalf("login without account services: %v", err)
	}
	defer prepared.close()
	conn := prepared.upstream.(*minecraft.Conn)
	deadline, _ := ctx.Deadline()
	if err := conn.SetReadDeadline(deadline); err != nil {
		t.Fatal(err)
	}
	for {
		batch, err := conn.ReadBatch()
		if err != nil {
			t.Fatalf("read world handoff: %v", err)
		}
		for _, pk := range batch {
			if start, ok := pk.(*packet.StartGame); ok {
				if start.EntityRuntimeID == 0 {
					t.Fatal("world handoff has no player")
				}
				return
			}
		}
	}
}
