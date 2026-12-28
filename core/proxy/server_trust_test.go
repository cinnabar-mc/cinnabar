package proxy

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"encoding/json"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/discovery"
	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/go-jose/go-jose/v4"
	"github.com/go-jose/go-jose/v4/jwt"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/hashimthearab/rust-mcbe/core/internal/streamnet"
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/hashimthearab/rust-mcbe/core/localworld"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/p2p"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

func TestServerTrustFileRoundTripsKeys(t *testing.T) {
	path := ServerTrustFile(filepath.Join(t.TempDir(), "nested", "trusted_server_public_keys.json"))
	if keys, err := path.LoadTrustedKeys(); err != nil || len(keys) != 0 {
		t.Fatalf("missing file = %q, %v; want no keys", keys, err)
	}
	if err := path.SaveTrustedKeys([]string{"a", "b"}); err != nil {
		t.Fatal(err)
	}
	keys, err := path.LoadTrustedKeys()
	if err != nil || !slices.Equal(keys, []string{"a", "b"}) {
		t.Fatalf("keys = %q, %v; want [a b]", keys, err)
	}
	data, _ := os.ReadFile(string(path))
	if string(data) != `{"keys":["a","b"]}` {
		t.Fatalf("file = %s, want vanilla's {\"keys\":[...]} shape", data)
	}
}

// A trust file that cannot be decoded asks on every join and keeps its contents.
func TestUndecodableServerTrustFileAsksAndIsKept(t *testing.T) {
	path := filepath.Join(t.TempDir(), "trusted_server_public_keys.json")
	if err := os.WriteFile(path, []byte("{"), 0o600); err != nil {
		t.Fatal(err)
	}
	key, err := ecdsa.GenerateKey(elliptic.P384(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	asked := 0
	trust := &minecraft.FirstUseTrust{
		Store:   ServerTrustFile(path),
		Confirm: func(context.Context, string) (bool, error) { asked++; return true, nil },
		Log:     slog.New(slog.DiscardHandler),
	}
	for range 2 {
		if trusted, err := trust.TrustServer(t.Context(), "http://127.0.0.1:19132", &key.PublicKey); err != nil || !trusted {
			t.Fatalf("trust = %v, %v; want the confirmed server", trusted, err)
		}
	}
	if data, _ := os.ReadFile(path); asked != 2 || string(data) != "{" {
		t.Fatalf("asked %d times, file = %q; want 2 and the original contents", asked, data)
	}
}

type promptLog struct {
	mu      sync.Mutex
	pending map[uint64]ServerTrustPrompt
	shown   chan ServerTrustPrompt
}

func newPromptLog() *promptLog {
	return &promptLog{pending: map[uint64]ServerTrustPrompt{}, shown: make(chan ServerTrustPrompt, 8)}
}

func (log *promptLog) publish(prompt ServerTrustPrompt, pending bool) {
	log.mu.Lock()
	defer log.mu.Unlock()
	if pending {
		log.pending[prompt.ID] = prompt
		log.shown <- prompt
	} else {
		delete(log.pending, prompt.ID)
	}
}

func (log *promptLog) count() int {
	log.mu.Lock()
	defer log.mu.Unlock()
	return len(log.pending)
}

func TestServerTrustPromptsDeliverTheAnswerAndWithdraw(t *testing.T) {
	log := newPromptLog()
	prompts := NewServerTrustPrompts(log.publish)
	result := make(chan bool, 1)
	go func() {
		trusted, _ := prompts.Confirm(t.Context(), "http://127.0.0.1:19132")
		result <- trusted
	}()
	prompt := <-log.shown
	if prompt.URL != "http://127.0.0.1:19132" {
		t.Fatalf("prompt URL = %q", prompt.URL)
	}
	if !prompts.Answer(prompt.ID, true) || !<-result {
		t.Fatal("the answer did not reach Confirm")
	}
	if prompts.Answer(prompt.ID, false) {
		t.Fatal("an answered prompt accepted a second answer")
	}
	if log.count() != 0 {
		t.Fatal("an answered prompt stayed published")
	}
}

func TestServerTrustPromptsEndWithTheirJoin(t *testing.T) {
	log := newPromptLog()
	prompts := NewServerTrustPrompts(log.publish)
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan error, 1)
	go func() {
		_, err := prompts.Confirm(ctx, "http://example.com:19132")
		done <- err
	}()
	<-log.shown
	cancel()
	if err := <-done; !errors.Is(err, context.Canceled) {
		t.Fatalf("Confirm error = %v, want the join's cancellation", err)
	}
	if log.count() != 0 {
		t.Fatal("a cancelled prompt stayed published")
	}
}

// trustedListenerAddress serves a NetherNet listener over plain HTTP signaling, as BDS does.
func trustedListenerAddress(t *testing.T) string {
	t.Helper()
	server := httptest.NewServer(trustedSignaling(t))
	t.Cleanup(server.Close)
	return server.Listener.Addr().String()
}

// trustedSignaling serves offers from a server with a verified identity.
func trustedSignaling(t *testing.T) http.Handler {
	t.Helper()
	signaling := endpoint.HandlerConfig{Logger: slog.New(slog.DiscardHandler)}.New()
	t.Cleanup(func() { _ = signaling.Close() })
	listener, err := nethernet.ListenConfig{Log: slog.New(slog.DiscardHandler), DisableTrickleICE: true, AllowAnonymous: true}.Listen(signaling)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = listener.Close() })
	go func() {
		for {
			conn, err := listener.Accept()
			if err != nil {
				return
			}
			t.Cleanup(func() { _ = conn.Close() })
		}
	}()
	return signaling
}

type denyingTrust struct{ calls atomic.Int32 }

// TrustServer counts every key check, including checks that would not prompt.
func (trust *denyingTrust) TrustServer(context.Context, string, *ecdsa.PublicKey) (bool, error) {
	trust.calls.Add(1)
	return false, nil
}

// dialTrustNetwork closes the transport as soon as the key decision is known.
func dialTrustNetwork(t *testing.T, network minecraft.Network, address string) error {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	conn, err := network.DialContext(ctx, address)
	if conn != nil {
		_ = conn.Close()
	}
	return err
}

// Only the player's direct loopback selection skips the key store and prompt.
func TestDirectLoopbackSkipsServerTrust(t *testing.T) {
	for _, host := range []string{"127.0.0.1", "localhost", "::1"} {
		t.Run(host, func(t *testing.T) {
			server := httptest.NewUnstartedServer(trustedSignaling(t))
			if host == "::1" {
				_ = server.Listener.Close()
				listener, err := net.Listen("tcp6", "[::1]:0")
				if err != nil {
					t.Skipf("IPv6 loopback unavailable: %v", err)
				}
				server.Listener = listener
			}
			server.Start()
			defer server.Close()
			_, port, _ := net.SplitHostPort(server.Listener.Addr().String())
			address := net.JoinHostPort(host, port)
			for _, account := range []*authcache.Account{nil, {}} {
				trust := new(denyingTrust)
				target, err := resolveUpstreamTarget(t.Context(), address, account, slog.Default(), trust, nil)
				if err != nil {
					t.Fatal(err)
				}
				err = dialTrustNetwork(t, target.network, target.address)
				if err != nil || trust.calls.Load() != 0 {
					t.Errorf("signed in = %t: dial = %v, trust calls = %d", account != nil, err, trust.calls.Load())
				}
			}
		})
	}
}

// A redirect must not carry either a probe or an offer to another origin.
func TestDirectLoopbackRefusesSignalingRedirects(t *testing.T) {
	for _, method := range []string{http.MethodGet, http.MethodPost} {
		t.Run(method, func(t *testing.T) {
			var redirected, reached atomic.Bool
			other := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) {
				reached.Store(true)
			}))
			defer other.Close()
			server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if r.Method == method {
					redirected.Store(true)
					http.Redirect(w, r, other.URL, http.StatusTemporaryRedirect)
				}
			}))
			defer server.Close()
			target, err := resolveUpstreamTarget(t.Context(), server.Listener.Addr().String(), nil, slog.Default(), new(denyingTrust), nil)
			if err != nil {
				t.Fatal(err)
			}
			err = dialTrustNetwork(t, target.network, target.address)
			if err == nil || !redirected.Load() || reached.Load() {
				t.Fatalf("dial = %v, redirected = %t, other origin reached = %t", err, redirected.Load(), reached.Load())
			}
		})
	}
}

// A confirmed remote key persists across joins, while declining it fails the join.
func TestAddressedHTTPServerTrustPromptsOnceAndPersists(t *testing.T) {
	listener := trustedListenerAddress(t)
	_, port, _ := net.SplitHostPort(listener)
	address := net.JoinHostPort("play.example", port)
	// Even a hostname that resolves to loopback still needs trust.
	transport := &http.Transport{DialContext: func(ctx context.Context, network, _ string) (net.Conn, error) {
		return new(net.Dialer).DialContext(ctx, network, listener)
	}}
	defer transport.CloseIdleConnections()
	file := ServerTrustFile(filepath.Join(t.TempDir(), "trusted_server_public_keys.json"))
	log := newPromptLog()
	prompts := NewServerTrustPrompts(log.publish)
	trust := &minecraft.FirstUseTrust{Store: file, Confirm: prompts.Confirm, Log: slog.New(slog.DiscardHandler)}
	join := func() error {
		target, err := resolveUpstreamTarget(t.Context(), address, nil, slog.New(slog.DiscardHandler), trust, nil)
		if err != nil {
			return err
		}
		network := target.network.(addressedServerNetwork)
		network.HTTPClient = &http.Client{Transport: transport}
		return dialTrustNetwork(t, network, target.address)
	}
	answer := func(trusted bool) {
		go func() { prompt := <-log.shown; prompts.Answer(prompt.ID, trusted) }()
	}

	answer(false)
	if err := join(); !errors.Is(err, minecraft.ErrServerNotTrusted) {
		t.Fatalf("declined join error = %v, want ErrServerNotTrusted", err)
	}
	answer(true)
	if err := join(); err != nil {
		t.Fatalf("trusted join: %v", err)
	}
	if keys, _ := file.LoadTrustedKeys(); len(keys) != 1 {
		t.Fatalf("persisted %d keys, want the trusted one", len(keys))
	}
	if err := join(); err != nil {
		t.Fatalf("second join: %v", err)
	}
	select {
	case prompt := <-log.shown:
		t.Fatalf("second join prompted again for %q", prompt.URL)
	default:
	}
}

// A signed-out join's identity is presented again by the redial after a slow trust answer, so it
// must outlive the question.
func TestSignedOutIdentityOutlivesTheTrustQuestion(t *testing.T) {
	now := time.Now()
	identity, err := selfSignedIdentity(now)
	if err != nil {
		t.Fatal(err)
	}
	parsed, err := jwt.ParseSigned(identity.Token, []jose.SignatureAlgorithm{jose.ES384})
	if err != nil {
		t.Fatal(err)
	}
	var claims jwt.Claims
	if err := parsed.UnsafeClaimsWithoutVerification(&claims); err != nil {
		t.Fatal(err)
	}
	if claims.Expiry.Time().Sub(now) < 10*time.Minute {
		t.Fatalf("identity expires after %v, sooner than a join may wait on the trust question", claims.Expiry.Time().Sub(now))
	}
}

// A transfer hop asks about the server whatever kind of target it left, local worlds included.
func TestTransferHopsCarryTheConfiguredTrust(t *testing.T) {
	trust := &minecraft.FirstUseTrust{}
	local := &resolvedUpstreamTarget{address: "http://127.0.0.1:19132", network: localNetherNetNetwork{}}
	hop, ok := networkForAddress(local, "play.example:19132", trust).(addressedServerNetwork)
	if !ok || hop.ServerTrust != trust {
		t.Fatalf("hop network = %#v, want the configured trust", hop)
	}
}

// Remote login hops and explicit targets reselected by the launcher must honor a refusal.
func TestLoopbackTransferRequiresServerTrust(t *testing.T) {
	address := trustedListenerAddress(t)
	check := func(t *testing.T, network minecraft.Network, trust *denyingTrust) {
		t.Helper()
		err := dialTrustNetwork(t, network, address)
		if !errors.Is(err, minecraft.ErrServerNotTrusted) || trust.calls.Load() != 1 {
			t.Fatalf("dial = %v, trust calls = %d; want one denial", err, trust.calls.Load())
		}
	}
	t.Run("login hop", func(t *testing.T) {
		trust := new(denyingTrust)
		prepared := preparedConnections{serverTrust: trust}
		entry := &resolvedUpstreamTarget{address: "play.example:19132"}
		check(t, prepared.hopNetwork(entry, address), trust)
	})
	for name, account := range map[string]*authcache.Account{"launcher": {}, "signed-out launcher": nil} {
		t.Run(name, func(t *testing.T) {
			trust := new(denyingTrust)
			target, err := resolveUpstreamTarget(t.Context(), netherNetHTTPPrefix+address, account, slog.Default(), trust, nil)
			if err != nil || target.address != address {
				t.Fatalf("transfer target = %v, %v", target, err)
			}
			check(t, target.network, trust)
		})
	}
}

// acceptingTrust approves every server and records the hosts it was asked about.
type acceptingTrust struct {
	mu    sync.Mutex
	asked []string
}

func (trust *acceptingTrust) TrustServer(_ context.Context, address string, _ *ecdsa.PublicKey) (bool, error) {
	server, err := url.Parse(address)
	trust.mu.Lock()
	defer trust.mu.Unlock()
	trust.asked = append(trust.asked, server.Hostname())
	return true, err
}

// transferringServer sends its player to host:port, after StartGame when inGame, and returns its own port.
func transferringServer(t *testing.T, host string, port uint16, inGame bool) uint16 {
	t.Helper()
	signaling := endpoint.HandlerConfig{Logger: slog.New(slog.DiscardHandler)}.New()
	sendTransfer(t, signaling, host, port, inGame)
	server := httptest.NewServer(signaling)
	t.Cleanup(server.Close)
	return netip.MustParseAddrPort(server.Listener.Addr().String()).Port()
}

// fixedAdvertisement keeps the game listener from replacing its LAN advertisement.
type fixedAdvertisement struct{ *discovery.Listener }

func (fixedAdvertisement) PongData([]byte) {}

// transferringLANWorld is transferringServer for a world joined through LAN discovery on this device.
func transferringLANWorld(t *testing.T, level, host string, port uint16, inGame bool) string {
	t.Helper()
	conn, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	address := conn.LocalAddr().String()
	_ = conn.Close()
	signaling, err := discovery.ListenConfig{DisableRequests: true, Log: slog.New(slog.DiscardHandler)}.Listen(address)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = signaling.Close() })
	signaling.ServerData(&discovery.ServerData{
		LevelName: level, AcceptsSelfSignedAuth: true, Nonce: "fixture", ConnectionType: p2p.ConnectionTypeSignalingOverLAN,
	})
	sendTransfer(t, fixedAdvertisement{signaling}, host, port, inGame)
	return address
}

// sendTransfer transfers the first player to join through signaling to host:port.
func sendTransfer(t *testing.T, signaling nethernet.Signaling, host string, port uint16, inGame bool) {
	t.Helper()
	log := slog.New(slog.DiscardHandler)
	listener, err := minecraft.ListenConfig{AuthenticationDisabled: true, ErrorLog: log}.ListenNetwork(minecraft.NetherNet{
		Signaling: signaling, Log: log,
		ListenConfig: nethernet.ListenConfig{API: localNetherNetAPI(), Log: log, AllowAnonymous: true, DisableTrickleICE: true},
	}, signaling.NetworkID())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = listener.Close() })
	go func() {
		accepted, err := listener.Accept()
		if err != nil {
			return
		}
		t.Cleanup(func() { _ = accepted.Close() })
		conn := accepted.(*minecraft.Conn)
		if inGame {
			_ = conn.WritePacketImmediate(&packet.StartGame{EntityRuntimeID: 9})
		}
		_ = conn.WritePacketImmediate(&packet.Transfer{Address: host, Port: port})
	}()
}

// serveWithTrust runs Serve with cfg until the test ends and returns its socket directory.
func serveWithTrust(t *testing.T, cfg Config) string {
	t.Helper()
	var output lockedBuffer
	cfg.SocketDir, cfg.Logger = t.TempDir(), slog.New(slog.NewTextHandler(&output, nil))
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	done := make(chan error, 1)
	go func() { done <- Serve(ctx, cfg) }()
	t.Cleanup(func() {
		cancel()
		if err := <-done; err != nil {
			t.Error(err)
		}
		if t.Failed() {
			t.Log(output.String())
		}
	})
	if !output.waitFor(ctx, "listener ready") {
		t.Fatal("session endpoint unavailable")
	}
	return cfg.SocketDir
}

// joinUntilTransfer joins without a target and returns the transfer that ends the session.
func joinUntilTransfer(t *testing.T, dir string) (transfer sessionTransfer) {
	t.Helper()
	_, frames := dialTestSession(t, dir, testSessionConnect(t))
	for frame := range frames {
		if frame[0] == bridgecontract.SessionKindTransfer {
			if err := json.Unmarshal(frame[1:], &transfer); err != nil {
				t.Fatal(err)
			}
		}
	}
	return transfer
}

// A transfer skips the key check only when the server that sent it and its target are both on this
// device, even when the session reached that server through others.
func TestTransferTrustFollowsTheSendingServer(t *testing.T) {
	const elsewhere = "localhost." // resolves here without naming this device, as a remote host would
	for name, test := range map[string]struct {
		login    []string // the joined server, then each login transfer's target
		next     string   // the in-game transfer's target
		asked    []string
		loopback bool
	}{
		"loopback to loopback":                {login: []string{"127.0.0.1"}, next: "localhost", loopback: true},
		"loopback login hop":                  {login: []string{"localhost", "127.0.0.1"}, next: "::1", loopback: true},
		"loopback to remote":                  {login: []string{"127.0.0.1"}, next: "play.example"},
		"loopback to remote login hop":        {login: []string{"127.0.0.1", elsewhere}, next: "play.example", asked: []string{elsewhere}},
		"remote to loopback":                  {login: []string{elsewhere}, next: "127.0.0.1", asked: []string{elsewhere}},
		"remote to loopback login hop":        {login: []string{elsewhere, "127.0.0.1"}, next: "play.example", asked: []string{elsewhere, "127.0.0.1"}},
		"loopback through remote to loopback": {login: []string{"127.0.0.1", elsewhere}, next: "localhost", asked: []string{elsewhere}},
		"login hops through remote":           {login: []string{"127.0.0.1", elsewhere, "127.0.0.1"}, next: "localhost", asked: []string{elsewhere, "127.0.0.1"}, loopback: true},
	} {
		t.Run(name, func(t *testing.T) {
			host, port := test.next, uint16(19133)
			for index, server := range slices.Backward(test.login) {
				host, port = server, transferringServer(t, host, port, index == len(test.login)-1)
			}
			trust := new(acceptingTrust)
			dir := serveWithTrust(t, Config{Upstream: net.JoinHostPort(host, strconv.Itoa(int(port))), ServerTrust: trust})
			transfer := joinUntilTransfer(t, dir)
			if transfer.Address != test.next || transfer.Loopback != test.loopback {
				t.Errorf("transfer = %+v, want %s with loopback = %t", transfer, test.next, test.loopback)
			}
			trust.mu.Lock()
			defer trust.mu.Unlock()
			if !slices.Equal(trust.asked, test.asked) {
				t.Errorf("asked about %q, want %q", trust.asked, test.asked)
			}
		})
	}
}

// A hosted world runs on this device, though its target address is a URL or a network ID.
func TestHostedWorldTransfersFollowLoopbackTrust(t *testing.T) {
	const elsewhere = "localhost." // resolves here without naming this device, as a remote host would
	for _, transport := range []localworld.Transport{localworld.TransportNetherNetHTTP, localworld.TransportNetherNetLAN} {
		for name, test := range map[string]struct {
			hop      string // the server a login transfer reaches; empty stays in the hosted world
			next     string
			asked    []string
			loopback bool
		}{
			"in game to loopback":     {next: "localhost", loopback: true},
			"in game to remote":       {next: "play.example"},
			"login hop to loopback":   {hop: "127.0.0.1", next: "::1", loopback: true},
			"through remote to local": {hop: elsewhere, next: "127.0.0.1", asked: []string{elsewhere}},
		} {
			t.Run(string(transport)+" "+name, func(t *testing.T) {
				host, port := test.next, uint16(19133)
				if test.hop != "" {
					host, port = test.hop, transferringServer(t, host, port, true)
				}
				world := localworld.ConnectionTarget{Transport: transport, LevelName: "selected"}
				if transport == localworld.TransportNetherNetLAN {
					world.LANAddress = transferringLANWorld(t, world.LevelName, host, port, test.hop == "")
				} else {
					world.Address = net.JoinHostPort("127.0.0.1", strconv.Itoa(int(transferringServer(t, host, port, test.hop == ""))))
				}
				trust := new(acceptingTrust)
				transfer := joinUntilTransfer(t, serveWithTrust(t, Config{
					ServerTrust: trust,
					LocalTarget: func(context.Context) (localworld.ConnectionTarget, bool, error) { return world, true, nil },
				}))
				if transfer.Address != test.next || transfer.Loopback != test.loopback {
					t.Errorf("transfer = %+v, want %s with loopback = %t", transfer, test.next, test.loopback)
				}
				trust.mu.Lock()
				defer trust.mu.Unlock()
				if !slices.Equal(trust.asked, test.asked) {
					t.Errorf("asked about %q, want %q", trust.asked, test.asked)
				}
			})
		}
	}
}

// A targetless Connect follows the recorded transfer under the same rule as a targeted one.
func TestTargetlessReconnectTrustFollowsTheSendingServer(t *testing.T) {
	const elsewhere = "localhost." // resolves here without naming this device, as a remote host would
	for name, test := range map[string]struct {
		from, to string
		asked    []string
	}{
		"loopback to loopback": {from: "127.0.0.1", to: "localhost"},
		"remote to loopback":   {from: elsewhere, to: "127.0.0.1", asked: []string{elsewhere, "127.0.0.1"}},
		"loopback to remote":   {from: "127.0.0.1", to: elsewhere, asked: []string{elsewhere}},
	} {
		t.Run(name, func(t *testing.T) {
			first := transferringServer(t, test.to, transferringServer(t, "play.example", 19133, true), true)
			trust := new(acceptingTrust)
			dir := serveWithTrust(t, Config{Upstream: net.JoinHostPort(test.from, strconv.Itoa(int(first))), ServerTrust: trust})
			for _, want := range []string{test.to, "play.example"} {
				if transfer := joinUntilTransfer(t, dir); transfer.Address != want {
					t.Fatalf("transfer = %+v, want %s", transfer, want)
				}
			}
			trust.mu.Lock()
			defer trust.mu.Unlock()
			if !slices.Equal(trust.asked, test.asked) {
				t.Errorf("asked about %q, want %q", trust.asked, test.asked)
			}
		})
	}
}

// Older browsers reject unknown transfer fields, and browser joins never ask about servers.
func TestBrowserTransfersOmitTheLoopbackField(t *testing.T) {
	port := transferringServer(t, "localhost", 19133, true)
	handler, err := NewSessionHandler(SessionHandlerConfig{
		Dialer: new(net.Dialer), AllowPeer: allowAnyPeer, Logger: slog.New(slog.DiscardHandler),
		SelectTarget: func(_ context.Context, _, value string) (string, error) { return value, nil },
	})
	if err != nil {
		t.Fatal(err)
	}
	defer handler.Close()
	browser, relay := net.Pipe()
	defer browser.Close()
	served := make(chan error, 1)
	go func() { served <- handler.ServeConn(t.Context(), relay) }()
	defer func() { <-served }()
	frames := readSessionFrames(browser)
	request := testSessionConnect(t)
	request.Target = &sessionTarget{Kind: "server", Value: net.JoinHostPort("127.0.0.1", strconv.Itoa(int(port)))}
	connect, err := encodeSessionJSON(bridgecontract.SessionKindConnect, request)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := streamnet.NewFramedConn(browser).Write(connect); err != nil {
		t.Fatal(err)
	}
	for frame := range frames {
		if frame[0] != bridgecontract.SessionKindTransfer {
			continue
		}
		if want := `{"address":"localhost","port":19133,"reload_world":false}`; string(frame[1:]) != want {
			t.Fatalf("transfer = %s, want %s", frame[1:], want)
		}
		return
	}
	t.Fatal("the session ended without its transfer")
}

// A checked loopback server may later send its player on unasked, so it must really be on this
// device even where localhost resolves elsewhere.
func TestCheckedLoopbackServersSignalOnlyOnThisDevice(t *testing.T) {
	const remote = "play.example:19132"
	trust := new(denyingTrust)
	for _, server := range []string{"localhost:19132", "127.0.0.1:19132", "[::1]:19132", remote} {
		target, err := resolveUpstreamTarget(t.Context(), netherNetHTTPPrefix+server, nil, slog.Default(), trust, nil)
		if err != nil {
			t.Fatal(err)
		}
		hop := networkForAddress(&resolvedUpstreamTarget{address: "entry.example:19132"}, server, trust)
		for route, network := range map[string]minecraft.Network{"explicit target": target.network, "login hop": hop} {
			addressed := network.(addressedServerNetwork)
			if addressed.ServerTrust != trust {
				t.Errorf("%s to %s skips trust", route, server)
			}
			if confined := addressed.HTTPClient == loopbackSignalingClient; confined != (server != remote) {
				t.Errorf("%s to %s confined to this device = %t", route, server, confined)
			}
		}
	}
}

// Only explicit HTTP signaling is available without a Microsoft session.
func TestSignedOutTransfersKeepAccountTargetsLocked(t *testing.T) {
	for _, address := range []string{
		NetherNetTargetPrefix + NetherNetSignalingJSONRPC + "/1234",
		friendTargetPrefix + "1234", realmTargetPrefix + "1234", realmCodePrefix + "example",
	} {
		if _, err := resolveUpstreamTarget(t.Context(), address, nil, slog.Default(), nil, nil); err == nil {
			t.Errorf("signed-out join accepted %q", address)
		}
	}
}

// Unicode case folding must not carry the direct connection's policy to a different host.
func TestLoopbackHopDoesNotReuseTrustForLookalike(t *testing.T) {
	trust := new(denyingTrust)
	target, err := resolveUpstreamTarget(t.Context(), "localhost:19132", nil, slog.Default(), trust, nil)
	if err != nil {
		t.Fatal(err)
	}
	hop := networkForAddress(target, "localho\u017ft:19132", trust).(addressedServerNetwork)
	if hop.ServerTrust != trust {
		t.Fatal("transfer reused the direct loopback exemption")
	}
}

// A transfer to a different hostname must keep the session's peer filter.
func TestTransferAddressComparison(t *testing.T) {
	target := resolvedUpstreamTarget{address: "link.example:19132"}
	for address, want := range map[string]bool{
		"LINK.example:19132":      true,
		"l\u0130nk.example:19132": false,
		"lin\u212a.example:19132": false,
	} {
		if got := target.matchesAddress(address); got != want {
			t.Errorf("matchesAddress(%q) = %v, want %v", address, got, want)
		}
	}
}

// A transfer recorded without its sender asks, even when it names the selected address.
func TestPendingLoopbackTransferRequiresServerTrust(t *testing.T) {
	address := netip.MustParseAddrPort(trustedListenerAddress(t))
	transfers := new(TransferState)
	if err := transfers.Record(TransferTarget{Host: address.Addr().String(), Port: address.Port()}); err != nil {
		t.Fatal(err)
	}
	var output lockedBuffer
	trust := new(denyingTrust)
	dir := t.TempDir()
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	done := make(chan error, 1)
	go func() {
		done <- Serve(ctx, Config{
			SocketDir: dir, Upstream: address.String(), Transfers: transfers, ServerTrust: trust,
			Logger: slog.New(slog.NewTextHandler(&output, nil)),
		})
	}()
	defer func() {
		cancel()
		if err := <-done; err != nil {
			t.Error(err)
		}
	}()
	if !output.waitFor(ctx, "listener ready") {
		t.Fatal("session endpoint unavailable")
	}
	_, frames := dialTestSession(t, dir, testSessionConnect(t))
	if frame := <-frames; len(frame) == 0 || frame[0] != bridgecontract.SessionKindDisconnect || trust.calls.Load() != 1 {
		t.Fatalf("frame = %q, trust calls = %d; want a disconnect after one denial", frame, trust.calls.Load())
	}
}

// Publications reach the client in prompt order, so an older join's prompt cannot replace a newer one.
func TestServerTrustPromptsPublishInOrder(t *testing.T) {
	var mu sync.Mutex
	var order []uint64
	prompts := NewServerTrustPrompts(func(prompt ServerTrustPrompt, pending bool) {
		if pending {
			mu.Lock()
			order = append(order, prompt.ID)
			mu.Unlock()
		}
	})
	ctx, cancel := context.WithCancel(t.Context())
	var wg sync.WaitGroup
	for range 20 {
		wg.Add(1)
		go func() { defer wg.Done(); _, _ = prompts.Confirm(ctx, "http://a:1") }()
	}
	testwait.Eventually(t, testwait.DefaultTimeout, "all 20 trust checks", func() bool {
		mu.Lock()
		defer mu.Unlock()
		return len(order) == 20
	})
	cancel()
	wg.Wait()
	if !slices.IsSorted(order) {
		t.Fatalf("prompts published out of order: %v", order)
	}
}
