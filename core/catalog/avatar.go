package catalog

import (
	"encoding/json"
	"io"
	"net/http"
	"net/netip"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"unicode"

	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

const maxAvatarURL = bridgecontract.MaxServerAvatarURLBytes

// avatarURL resolves a plain Avatar header at the endpoint that answered the probe.
func avatarURL(base *url.URL, raw string) string {
	if raw == "" || strings.ContainsAny(raw, `\<>"`) || strings.IndexFunc(raw, unicode.IsSpace) >= 0 {
		return ""
	}
	ref, err := url.Parse(raw)
	if err != nil || (ref.IsAbs() || strings.HasPrefix(raw, "//")) && ref.Host == "" {
		return ""
	}
	if _, err := url.QueryUnescape(ref.RawQuery); err != nil {
		return ""
	}
	u := base.ResolveReference(ref)
	host := u.Hostname()
	if u.Scheme != "https" || host == "" || u.User != nil {
		return ""
	}
	if strings.HasPrefix(u.Host, "[") {
		ip, err := netip.ParseAddr(host)
		if err != nil || !ip.Is6() || ip.Zone() != "" {
			return ""
		}
	} else if strings.ContainsAny(host, ":[]") {
		return ""
	}
	if port := u.Port(); port != "" {
		if _, err := strconv.ParseUint(port, 10, 16); err != nil {
			return ""
		}
	}
	if resolved := u.String(); len(resolved) <= maxAvatarURL {
		return resolved
	}
	return ""
}

type probeOrigin struct{ scheme, host string }

type probeAnswer struct {
	status endpoint.Status
	avatar string
}

type probeResponse struct {
	body   []byte
	avatar string
}

// avatarTransport keeps the response for each origin in a single uncached probe race.
type avatarTransport struct {
	base    http.RoundTripper
	mu      sync.Mutex
	answers map[probeOrigin]probeResponse
}

// RoundTrip records status and avatar from the same successful response as the probe reads it.
func (t *avatarTransport) RoundTrip(req *http.Request) (*http.Response, error) {
	res, err := t.base.RoundTrip(req)
	if err == nil && res.Body != nil && req.Method == http.MethodGet && res.StatusCode/100 == 2 {
		body := &avatarBody{ReadCloser: res.Body, transport: t, origin: probeOrigin{req.URL.Scheme, req.URL.Host}}
		if req.URL.Path == "/v1/join" {
			body.avatar = avatarURL(req.URL, res.Header.Get("Avatar"))
		}
		res.Body = body
	}
	return res, err
}

// forEndpoint returns only the response for the origin selected by NetherNet.
func (t *avatarTransport) forEndpoint(base string) probeAnswer {
	u, err := url.Parse(base)
	if err != nil {
		return probeAnswer{}
	}
	t.mu.Lock()
	response := t.answers[probeOrigin{u.Scheme, u.Host}]
	t.mu.Unlock()
	var status endpoint.Status
	if err := json.Unmarshal(response.body, &status); err != nil || status == (endpoint.Status{}) {
		return probeAnswer{}
	}
	return probeAnswer{status, response.avatar}
}

type avatarBody struct {
	io.ReadCloser
	transport *avatarTransport
	origin    probeOrigin
	avatar    string
	body      []byte
}

// Read keeps the same bounded status prefix as the NetherNet probe, only accepting it at EOF.
func (b *avatarBody) Read(p []byte) (int, error) {
	const statusLimit = 64 << 10
	n, err := b.ReadCloser.Read(p)
	b.body = append(b.body, p[:min(n, statusLimit-len(b.body))]...)
	if err != io.EOF || len(b.body) == 0 {
		return n, err
	}
	t := b.transport
	t.mu.Lock()
	if t.answers == nil {
		t.answers = make(map[probeOrigin]probeResponse)
	}
	t.answers[b.origin] = probeResponse{b.body, b.avatar}
	t.mu.Unlock()
	b.body = nil
	return n, err
}
