package proxy

import (
	"context"
	"errors"
	"log/slog"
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
		"localho\u017ft:19132": false, "localhost.:19132": false, "[::2]:19132": false, "localhost:0": false,
		"localhost:19132@play.example": false, netherNetHTTPPrefix + "localhost:19132": false,
		"0.0.0.0:19132": false, "play.example:19132": false, "127.0.0.1": false, ":19132": false, "": false,
	} {
		if got := isLoopbackServer(address); got != want {
			t.Errorf("isLoopbackServer(%q) = %v, want %v", address, got, want)
		}
	}
}

// Neither a remote sender nor a remote target may skip the key check, however local its name looks.
func TestLoopbackTransferNeedsBothServersOnThisDevice(t *testing.T) {
	for _, route := range [][2]string{
		{"localhost:19132", "127.0.0.1:19133"}, {"127.0.0.1:19132", "[::1]:19132"},
		{"[::1]:19132", "localhost:19133"}, {"127.0.0.1:19132", "127.0.0.1:19133"},
	} {
		if !isLoopbackTransfer(route[0], route[1]) {
			t.Errorf("transfer from %q to %q asks for trust", route[0], route[1])
		}
	}
	const local = "127.0.0.1:19132"
	for _, other := range []string{
		"", "play.example:19132", "192.168.0.2:19132", "localhost.:19132", "localhost.example:19132",
		"localho\u017ft:19132", "1234", "http://" + local, netherNetHTTPPrefix + local,
	} {
		if isLoopbackTransfer(other, local) || isLoopbackTransfer(local, other) {
			t.Errorf("transfer between %q and %q skips trust", other, local)
		}
	}
}

// The socket check accepts only numeric loopback destinations after name resolution.
func TestLoopbackSignalingRequiresLocalIP(t *testing.T) {
	for address, want := range map[string]bool{
		"127.0.0.2:19132": true, "[::1]:19132": true,
		"localhost:19132": false, "192.0.2.1:19132": false, "[2001:db8::1]:19132": false,
	} {
		if err := requireLoopbackIP("tcp", address, nil); (err == nil) != want {
			t.Errorf("destination %q: %v, want allowed = %v", address, err, want)
		}
	}
}

// Only a direct loopback join may fall back to a local identity. All targets keep the transfer relay.
func TestSignedInTargetsFallBackOnlyOnLoopback(t *testing.T) {
	account := authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
	defer account.Close()
	relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) { return relayConfig(), nil })
	defer relay.signOut()
	const loopback = "127.0.0.1:19132"
	for address, want := range map[string]bool{
		loopback:                       true,
		netherNetHTTPPrefix + loopback: false,
		"192.168.0.2:19132":            false,
		"play.example:19132":           false,
	} {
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
