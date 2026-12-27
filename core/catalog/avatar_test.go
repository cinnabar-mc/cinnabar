package catalog

import (
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/df-mc/go-nethernet/endpoint"
)

func TestPingAvatar(t *testing.T) {
	const avatar = "https://example.test/logo.png"
	for _, tt := range []struct{ header, want string }{
		{avatar, avatar},
		{"", ""},
		{"http://example.test/logo.png", ""},
		{"https://", ""},
		{"https://example.test/%zz", ""},
		{"https://example.test:99999", ""},
		{"not a URL", ""},
		{"/relative-over-http", ""},
		{avatar + strings.Repeat("a", maxAvatarURL), ""},
	} {
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if tt.header != "" {
				w.Header().Set("Avatar", tt.header)
			}
			serveNetherNetStatus(w, r)
		}))
		result := PingServers(t.Context(), []string{server.Listener.Addr().String()})[0]
		server.Close()
		if !result.Online || result.MOTD != "NetherNet Server" || result.AvatarURL != tt.want {
			t.Errorf("header %.60q: got %+v, want avatar %q", tt.header, result, tt.want)
		}
	}
}

func TestAvatarURL(t *testing.T) {
	base := httptest.NewRequest(http.MethodGet, "https://example.test:1234/v1/join", nil).URL
	full := "https://example.test:1234/v1/"
	limit := strings.Repeat("x", maxAvatarURL-len(full))
	for _, tt := range []struct{ header, want string }{
		{"logo.png", full + "logo.png"},
		{"/logo.png", "https://example.test:1234/logo.png"},
		{limit, full + limit},
		{limit + "x", ""},
		{" ", ""},
		{"https:broken", ""},
		{"//", ""},
		{"logo.png?v=%zz", ""},
		{"https://user@example.test", ""},
	} {
		if got := avatarURL(base, tt.header); got != tt.want {
			t.Errorf("header %.60q: got %q, want %q", tt.header, got, tt.want)
		}
	}
}

func TestAvatarFollowsMatchingSuccessfulProbe(t *testing.T) {
	server := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Avatar", r.URL.RawQuery+".png")
		switch r.URL.RawQuery {
		case "a":
			w.WriteHeader(http.StatusNotFound)
		case "b":
			_, _ = io.WriteString(w, "<html>")
			return
		case "c":
			_, _ = io.WriteString(w, `{"name":"Other"}`)
			return
		}
		_, _ = io.WriteString(w, `{"name":"Winner"}`)
	}))
	defer server.Close()
	client := server.Client()
	transport := &avatarTransport{base: client.Transport}
	client.Transport = transport
	status := endpoint.Status{ServerName: "Winner"}
	var wait sync.WaitGroup
	for _, path := range []string{"/v1/join?a", "/v1/join?b", "/v1/join?c", "/other?d", "/v1/join?e", "/v1/join?f"} {
		wait.Go(func() {
			res, err := client.Get(server.URL + path)
			if err != nil {
				t.Error(err)
				return
			}
			defer res.Body.Close()
			if _, err := io.Copy(io.Discard, res.Body); err != nil {
				t.Error(err)
			}
			_ = transport.forStatus(status)
		})
	}
	wait.Wait()
	if got := transport.forStatus(status); got != server.URL+"/v1/e.png" {
		t.Fatalf("avatar = %q", got)
	}
}
