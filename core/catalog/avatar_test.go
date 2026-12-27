package catalog

import (
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

type dualAvatarProbe struct {
	loserRead chan struct{}
	avatar    string
}

func (p dualAvatarProbe) RoundTrip(req *http.Request) (*http.Response, error) {
	if req.URL.Scheme != "https" {
		return nil, errors.New("fixture only serves HTTPS")
	}
	body := io.NopCloser(strings.NewReader(netherNetStatus))
	avatar := p.avatar
	if req.URL.Port() == defaultPort {
		body = losingAvatarBody{body, func() {
			close(p.loserRead)
			<-req.Context().Done()
		}}
		avatar = "https://a.example.test/loser.png"
	} else {
		select {
		case <-p.loserRead:
		case <-req.Context().Done():
			return nil, req.Context().Err()
		}
	}
	return &http.Response{StatusCode: http.StatusOK, Body: body, Header: http.Header{"Avatar": {avatar}}}, nil
}

type losingAvatarBody struct {
	io.ReadCloser
	closeBody func()
}

func (b losingAvatarBody) Close() error {
	b.closeBody()
	return b.ReadCloser.Close()
}

func TestPingAvatarComesFromWinningPortWithIdenticalStatus(t *testing.T) {
	previous := pingTransport
	t.Cleanup(func() { pingTransport = previous })
	for _, header := range []string{"/winner.png", ""} {
		pingTransport = dualAvatarProbe{make(chan struct{}), header}
		result := PingServers(t.Context(), []string{"dual.example.test"})[0]
		want := ""
		if header != "" {
			want = "https://dual.example.test" + header
		}
		if !result.Online || result.MOTD != "NetherNet Server" || result.AvatarURL != want {
			t.Errorf("winning header %q: result %+v, want avatar %q", header, result, want)
		}
	}
}

func TestPingAvatar(t *testing.T) {
	const avatar = "https://example.test/logo.png"
	for _, tt := range []struct{ header, want string }{
		{avatar, avatar},
		{"", ""},
		{"http://example.test/logo.png", ""},
		{"https://", ""},
		{"https://example.test/%zz", ""},
		{"https://example.test:99999", ""},
		{"https://example.test" + strings.Repeat("/.", maxAvatarURL) + "/logo.png", avatar},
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
		{"//cdn.example.com:8443:443/logo.png", ""},
		{"//cdn.example.com:443/logo.png", "https://cdn.example.com:443/logo.png"},
		{"https://[2001:db8::1]:443/logo.png", "https://[2001:db8::1]:443/logo.png"},
		{"https://[example.test]:443/logo.png", ""},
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
	for _, tt := range []struct{ path, name, avatar string }{
		{"/v1/join?a", "", ""},
		{"/v1/join?b", "", ""},
		{"/v1/join?c", "Other", server.URL + "/v1/c.png"},
		{"/other?d", "Winner", ""},
		{"/v1/join?e", "Winner", server.URL + "/v1/e.png"},
	} {
		client := server.Client()
		transport := &avatarTransport{base: client.Transport}
		wrapped := &http.Client{Transport: transport}
		res, err := wrapped.Get(server.URL + tt.path)
		if err != nil {
			t.Fatal(err)
		}
		_, err = io.Copy(io.Discard, res.Body)
		res.Body.Close()
		if err != nil {
			t.Fatal(err)
		}
		answer := transport.forEndpoint(server.URL)
		if answer.status.ServerName != tt.name || answer.avatar != tt.avatar {
			t.Errorf("%s: got %+v, want name %q and avatar %q", tt.path, answer, tt.name, tt.avatar)
		}
	}
}
