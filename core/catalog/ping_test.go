package catalog

import (
	"bytes"
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"slices"
	"testing"
	"time"

	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

const netherNetStatus = `{"name":"NetherNet Server","protocol":900,"version":"1.26.70","level":"World","players":7,"maxPlayers":50,"gameType":0}`

func serveNetherNetStatus(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet || r.URL.Path != "/v1/join" {
		http.NotFound(w, r)
		return
	}
	w.Header().Set("Content-Type", "application/json")
	_, _ = io.WriteString(w, netherNetStatus)
}

func requireNetherNetServerOnline(t *testing.T, address string) {
	t.Helper()
	result := PingServers(t.Context(), []string{address})[0]
	if !result.Online || result.Address != address || result.MOTD != "NetherNet Server" || result.Players != 7 || result.MaxPlayers != 50 {
		t.Fatalf("result = %+v", result)
	}
}

func TestNetherNetServersReadOnline(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(serveNetherNetStatus))
	defer server.Close()
	address := server.Listener.Addr().String()
	requireNetherNetServerOnline(t, address)
	requireNetherNetServerOnline(t, bridgecontract.NetherNetTargetPrefix+bridgecontract.NetherNetSignalingHTTP+"/"+address)
}

// tlsStallListener never answers TLS clients, like a firewall that drops HTTPS.
type tlsStallListener struct {
	net.Listener
	stalled chan net.Conn
}

type peekedConn struct {
	net.Conn
	reader io.Reader
}

func (c peekedConn) Read(b []byte) (int, error) { return c.reader.Read(b) }

func (l tlsStallListener) Accept() (net.Conn, error) {
	const tlsHandshakeRecord = 0x16
	for {
		conn, err := l.Listener.Accept()
		if err != nil {
			return nil, err
		}
		first := make([]byte, 1)
		if _, err := io.ReadFull(conn, first); err != nil {
			_ = conn.Close()
			continue
		}
		if first[0] == tlsHandshakeRecord {
			l.stalled <- conn
			continue
		}
		return peekedConn{conn, io.MultiReader(bytes.NewReader(first), conn)}, nil
	}
}

func TestStalledHTTPSLeavesTimeForHTTP(t *testing.T) {
	server := httptest.NewUnstartedServer(http.HandlerFunc(serveNetherNetStatus))
	stalled := make(chan net.Conn, 1)
	server.Listener = tlsStallListener{server.Listener, stalled}
	server.Start()
	defer server.Close()
	requireNetherNetServerOnline(t, server.Listener.Addr().String())
	_ = (<-stalled).Close()
}

func TestRoundTripIsTheFastestSuccessfulConnect(t *testing.T) {
	var connects connectTimer
	if got := connects.roundTrip(); got != 0 {
		t.Fatalf("round trip before connecting = %v", got)
	}
	now := time.Unix(0, 0)
	for _, address := range []string{"game", "website", "refused"} {
		connects.start(address, now)
	}
	connects.done("refused", errors.New("refused"), now.Add(time.Millisecond))
	connects.done("game", nil, now.Add(40*time.Millisecond))
	connects.done("website", nil, now.Add(90*time.Millisecond))
	if got := connects.roundTrip(); got != 40*time.Millisecond {
		t.Fatalf("round trip = %v", got)
	}
}

// A failed ping reads offline, and counts below zero read as none.
func TestStatusesFillRowsAndFailuresReadOffline(t *testing.T) {
	ping := func(_ context.Context, address string) (endpoint.Status, time.Duration, string, error) {
		switch address {
		case "a.test:19132":
			return endpoint.Status{ServerName: " A; Server ", PlayerCount: 12, MaxPlayerCount: 100}, 40 * time.Millisecond, "", nil
		case "b.test:19133":
			return endpoint.Status{ServerName: "B", PlayerCount: -1, MaxPlayerCount: -1}, 0, "", nil
		}
		return endpoint.Status{ServerName: "unreachable"}, time.Second, "", errors.New("timeout")
	}
	got := pingWith(context.Background(), []string{"a.test", "b.test:19133", "c.test:1"}, ping)
	want := []PingResult{
		{Address: "a.test", Online: true, Players: 12, MaxPlayers: 100, PingMillis: 40, MOTD: "A; Server"},
		{Address: "b.test:19133", Online: true, MOTD: "B"},
		{Address: "c.test:1"},
	}
	if !slices.Equal(got, want) {
		t.Fatalf("results = %+v, want %+v", got, want)
	}
}

func TestDefaultPortsBracketIPv6(t *testing.T) {
	if got := withDefaultPort("::1"); got != "[::1]:19132" {
		t.Fatalf("got %q", got)
	}
	if got := withDefaultPort("[::1]:5"); got != "[::1]:5" {
		t.Fatalf("got %q", got)
	}
}

type wrappedRoundTripper struct{ base http.RoundTripper }

func (w wrappedRoundTripper) RoundTrip(r *http.Request) (*http.Response, error) {
	return w.base.RoundTrip(r)
}

func TestPingTransportWorksWhenDefaultTransportIsWrapped(t *testing.T) {
	previous := http.DefaultTransport
	http.DefaultTransport = wrappedRoundTripper{base: previous}
	defer func() { http.DefaultTransport = previous }()

	transport := newPingTransport()
	if !transport.DisableKeepAlives || transport.TLSHandshakeTimeout != pingConnectTimeout || transport.ResponseHeaderTimeout != pingConnectTimeout {
		t.Fatalf("unexpected transport settings: %+v", transport)
	}
}
