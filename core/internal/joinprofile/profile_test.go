//go:build joinprofile

package joinprofile

import (
	"bytes"
	"context"
	"errors"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptrace"
	"strings"
	"testing"
)

// profileRoundTripper lets tests inspect trace attachment without making requests.
type profileRoundTripper func(*http.Request) (*http.Response, error)

// RoundTrip invokes the test transport.
func (f profileRoundTripper) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

// TestHTTPProfileExcludesRequestData protects the diagnostic privacy boundary.
func TestHTTPProfileExcludesRequestData(t *testing.T) {
	var output bytes.Buffer
	old := slog.Default()
	slog.SetDefault(slog.New(slog.NewTextHandler(&output, &slog.HandlerOptions{Level: slog.LevelDebug})))
	t.Cleanup(func() { slog.SetDefault(old) })
	ctx := Start(context.Background(), 42)
	request, _ := http.NewRequestWithContext(ctx, "POST", "https://private.example/sensitive-user?secret=credential", strings.NewReader("body-secret"))
	request.Header.Set("Authorization", "header-secret")
	transport := joinProfileTransport{base: profileRoundTripper(func(r *http.Request) (*http.Response, error) {
		trace := httptrace.ContextClientTrace(r.Context())
		if trace == nil {
			t.Fatal("missing timing hooks")
		}
		trace.GotConn(httptrace.GotConnInfo{Reused: true})
		trace.GotFirstResponseByte()
		return &http.Response{StatusCode: 200, Body: io.NopCloser(strings.NewReader("response-secret"))}, nil
	})}
	response, err := transport.RoundTrip(request)
	if err != nil {
		t.Fatal(err)
	}
	defer response.Body.Close()
	for _, secret := range []string{"private.example", "sensitive-user", "credential", "body-secret", "header-secret", "response-secret"} {
		if strings.Contains(output.String(), secret) {
			t.Fatalf("request data leaked: %s", secret)
		}
	}
	for _, field := range []string{"join_profile_id=42", "connection_reused", "first_response_byte", "response_headers", "elapsed_ms="} {
		if !strings.Contains(output.String(), field) {
			t.Fatalf("missing timing field %s", field)
		}
	}
}

// TestHTTPProfileDisabledAtInfo avoids installing per-request trace hooks when debug logs are off.
func TestHTTPProfileDisabledAtInfo(t *testing.T) {
	old := slog.Default()
	slog.SetDefault(slog.New(slog.NewTextHandler(io.Discard, nil)))
	t.Cleanup(func() { slog.SetDefault(old) })
	transport := joinProfileTransport{base: profileRoundTripper(func(r *http.Request) (*http.Response, error) {
		if httptrace.ContextClientTrace(r.Context()) != nil {
			t.Fatal("debug-disabled request acquired timing hooks")
		}
		return &http.Response{StatusCode: 200, Body: http.NoBody}, nil
	})}
	request, _ := http.NewRequest("GET", "https://example.invalid", nil)
	response, err := transport.RoundTrip(request)
	if err != nil {
		t.Fatal(err)
	}
	response.Body.Close()
}

// A transport names its peer by endpoint URL and logs whole signals when one is unusable. Only the
// milestone tags may reach the log, whichever part of a record holds the private data.
func TestStageLoggerWritesOnlyMilestones(t *testing.T) {
	output := recordDebugLogs(t)
	const (
		endpoint    = "https://play.example.net:19132"
		token       = "eyJhbGciOiJFUzM4NCJ9.eyJjcGsiOiJrZXkifQ.c2lnbmF0dXJl"
		description = "v=0 c=IN IP4 203.0.113.7 a=ice-ufrag:frag a=ice-pwd:ice-secret a=candidate:1 1 udp 1 203.0.113.7 50000 typ host a=identity:" + token
	)
	logger := StageLogger(Start(t.Context(), 42), slog.Default(), map[string]string{
		"starting DTLS transport": "ice_connected",
		"error handling signal":   "signal_failed",
	})
	conn := logger.With("src", "dialer").With(slog.Group("connection", slog.Uint64("id", 7), slog.String("networkID", endpoint)))
	conn.Debug("starting DTLS transport", "remoteRole", "server")
	conn.Error("error handling signal", "error", errors.New("parse answer: "+description))
	conn.WithGroup("signal").Warn("dropping signal", slog.Any("signal", "CONNECTRESPONSE 7 "+description))
	logger.Error("POST "+endpoint+"/v1/join: "+description, "username", "relay-user", "password", "relay-secret")

	for _, private := range []string{
		"https://", "play.example.net", "19132", "203.0.113.7", "relay-user", "relay-secret", token, "eyJ",
		"v=0", "ice-ufrag", "ice-secret", "a=candidate", "a=identity", "CONNECTRESPONSE",
	} {
		if strings.Contains(output.String(), private) {
			t.Errorf("log contains %q", private)
		}
	}
	lines := strings.Split(strings.TrimSpace(output.String()), "\n")
	want := []string{"core_connect_received", "ice_connected", "signal_failed"}
	if len(lines) != len(want) {
		t.Fatalf("recorded %d lines, want only the milestones %v:\n%s", len(lines), want, output)
	}
	for i, stage := range want {
		if !strings.Contains(lines[i], `msg="join milestone" join_profile_id=42 stage=`+stage+" ") {
			t.Errorf("line %d = %s, want milestone %s", i, lines[i], stage)
		}
	}
}
