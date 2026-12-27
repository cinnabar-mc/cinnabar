package catalog

import (
	"encoding/json"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"unicode"

	"github.com/df-mc/go-nethernet/endpoint"
)

const maxAvatarURL = 2048

// avatarURL resolves a plain Avatar header at the endpoint that answered the probe.
func avatarURL(base *url.URL, raw string) string {
	if raw == "" || len(raw) > maxAvatarURL || strings.ContainsAny(raw, `\<>"`) || strings.IndexFunc(raw, unicode.IsSpace) >= 0 {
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
	if u.Scheme != "https" || u.Hostname() == "" || u.User != nil {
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

// avatarTransport observes just one ping's concurrent probes.
type avatarTransport struct {
	base    http.RoundTripper
	mu      sync.Mutex
	answers map[endpoint.Status]string
}

// RoundTrip lets the probe consume its own response, observing only eligible status bodies.
func (t *avatarTransport) RoundTrip(req *http.Request) (*http.Response, error) {
	res, err := t.base.RoundTrip(req)
	if err == nil && req.Method == http.MethodGet && req.URL.Path == "/v1/join" && res.StatusCode/100 == 2 {
		if avatar := avatarURL(req.URL, res.Header.Get("Avatar")); avatar != "" {
			res.Body = &avatarBody{ReadCloser: res.Body, transport: t, avatar: avatar}
		}
	}
	return res, err
}

// forStatus excludes websites and losing probes with different status data. Status exposes
// no winning URL, so identical completed statuses use the lexicographically first avatar URL.
func (t *avatarTransport) forStatus(status endpoint.Status) string {
	t.mu.Lock()
	defer t.mu.Unlock()
	return t.answers[status]
}

type avatarBody struct {
	io.ReadCloser
	transport *avatarTransport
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
	var status endpoint.Status
	decodeErr := json.Unmarshal(b.body, &status)
	b.body = nil
	if decodeErr == nil && status != (endpoint.Status{}) {
		t := b.transport
		t.mu.Lock()
		if t.answers == nil {
			t.answers = make(map[endpoint.Status]string)
		}
		if old := t.answers[status]; old == "" || b.avatar < old {
			t.answers[status] = b.avatar
		}
		t.mu.Unlock()
	}
	return n, err
}
