package catalog

import (
	"bytes"
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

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

// A server without RakNet answers with the status of its NetherNet signaling endpoint.
func TestNetherNetServersReadOnline(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(serveNetherNetStatus))
	defer server.Close()
	address := server.Listener.Addr().String()
	requireNetherNetServerOnline(t, address)
	requireNetherNetServerOnline(t, bridgecontract.NetherNetTargetPrefix+bridgecontract.NetherNetSignalingHTTP+"/"+address)
	if result := PingServers(t.Context(), []string{bridgecontract.RakNetTargetPrefix + address})[0]; result.Online {
		t.Fatalf("explicit RakNet target answered over NetherNet: %+v", result)
	}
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

// A malformed pong reads offline instead of as a zero-player server.
func TestPongsParseThroughTheLibraryAndFailuresReadOffline(t *testing.T) {
	ping := func(_ context.Context, address string) ([]byte, time.Duration, error) {
		switch address {
		case "a.test:19132":
			return []byte("MCPE;A Server;900;1.26.30;12;100;123;sub;Survival;1;19132;19133;"), 0, nil
		case "b.test:19133":
			return []byte("MCPE;short"), 0, nil
		case "d.test:19132":
			return []byte("MCPE;D;900;1.26.30;many;100;123;sub;Survival;"), 0, nil
		}
		return nil, 0, errors.New("timeout")
	}
	results := pingWith(context.Background(), []string{"a.test", "b.test:19133", "c.test:1", "d.test"}, ping)
	if !results[0].Online || results[0].Players != 12 || results[0].MaxPlayers != 100 || results[0].MOTD != "A Server" {
		t.Fatalf("a = %+v", results[0])
	}
	if results[1].Online || results[2].Online || results[2].Address != "c.test:1" || results[3].Online || results[3].PingMillis != 0 {
		t.Fatalf("b/c/d = %+v %+v %+v", results[1], results[2], results[3])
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
