package catalog

import (
	"context"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"net/http/httptrace"
	"strings"
	"testing"
	"testing/synctest"
	"time"
)

// A server without RakNet answers with the status of its NetherNet signaling endpoint.
func TestNetherNetServersReadOnline(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet || r.URL.Path != "/v1/join" {
			http.NotFound(w, r)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		_, _ = io.WriteString(w, `{"name":"NetherNet Server","protocol":900,"version":"1.26.70","level":"World","players":7,"maxPlayers":50,"gameType":0}`)
	}))
	defer server.Close()
	address := strings.TrimPrefix(server.URL, "http://")

	result := PingServers(t.Context(), []string{address})[0]
	if !result.Online || result.Address != address || result.MOTD != "NetherNet Server" || result.Players != 7 || result.MaxPlayers != 50 {
		t.Fatalf("result = %+v", result)
	}
}

type roundTripperFunc func(*http.Request) (*http.Response, error)

func (f roundTripperFunc) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

// Connecting takes several round trips, so counting it would overstate the ping.
func TestHTTPPingLeavesOutConnecting(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		status := http.StatusNotFound
		timed := &timedTransport{base: roundTripperFunc(func(r *http.Request) (*http.Response, error) {
			trace := httptrace.ContextClientTrace(r.Context())
			time.Sleep(120 * time.Millisecond)
			trace.WroteRequest(httptrace.WroteRequestInfo{})
			time.Sleep(40 * time.Millisecond)
			trace.GotFirstResponseByte()
			return &http.Response{StatusCode: status, Body: http.NoBody}, nil
		})}
		send := func() {
			request, err := http.NewRequestWithContext(t.Context(), http.MethodGet, "https://play.example.invalid/v1/join", nil)
			if err != nil {
				t.Fatal(err)
			}
			response, err := timed.RoundTrip(request)
			if err != nil {
				t.Fatal(err)
			}
			_ = response.Body.Close()
		}
		send()
		if got := timed.roundTrip.Load(); got != 0 {
			t.Fatalf("refused request timed as %v", time.Duration(got))
		}
		status = http.StatusOK
		send()
		if got := time.Duration(timed.roundTrip.Load()); got != 40*time.Millisecond {
			t.Fatalf("round trip = %v", got)
		}
	})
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
