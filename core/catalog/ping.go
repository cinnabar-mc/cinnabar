package catalog

import (
	"context"
	"fmt"
	"net"
	"net/http"
	"net/http/httptrace"
	"strings"
	"sync"
	"time"

	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/sandertv/gophertunnel/minecraft"
)

// PingResult is one server's status as the server rows show it.
type PingResult struct {
	Address    string `json:"address"`
	Online     bool   `json:"online"`
	Players    int    `json:"players"`
	MaxPlayers int    `json:"max_players"`
	PingMillis int64  `json:"ping_ms"`
	MOTD       string `json:"motd,omitempty"`
	AvatarURL  string `json:"avatar_url,omitempty"`
}

const (
	// MaxPingTargets bounds one ping request.
	MaxPingTargets = bridgecontract.MaxPingTargets
	pingTimeout    = 2 * time.Second
	// pingConnectTimeout bounds each step of asking one signaling endpoint.
	pingConnectTimeout = pingTimeout / 2
	pingWorkers        = 8
	defaultPort        = bridgecontract.DefaultBedrockPortText
)

// PingServers pings each address concurrently; unreachable servers come back offline.
func PingServers(ctx context.Context, addresses []string) []PingResult {
	return pingWith(ctx, addresses, pingServer)
}

// pingFunc returns the status a server advertises and the round trip it took.
type pingFunc func(ctx context.Context, address string) (endpoint.Status, time.Duration, string, error)

// pingTransport connects afresh for every ping, so each one times a connection, and gives up on a
// stalled one early enough for the probe to go on from HTTPS to HTTP.
var pingTransport http.RoundTripper = newPingTransport()

// newPingTransport builds an independent transport instead of asserting on http.DefaultTransport,
// which build tags such as joinprofile wrap in a custom http.RoundTripper during package init.
func newPingTransport() *http.Transport {
	return &http.Transport{
		Proxy:                 http.ProxyFromEnvironment,
		DialContext:           (&net.Dialer{Timeout: pingConnectTimeout}).DialContext,
		ForceAttemptHTTP2:     true,
		TLSHandshakeTimeout:   pingConnectTimeout,
		ResponseHeaderTimeout: pingConnectTimeout,
		DisableKeepAlives:     true,
	}
}

// pingServer asks the server's NetherNet signaling endpoint, as joining address does.
func pingServer(ctx context.Context, address string) (endpoint.Status, time.Duration, string, error) {
	const signaled = bridgecontract.NetherNetTargetPrefix + bridgecontract.NetherNetSignalingHTTP + "/"
	if n := len(signaled); len(address) > n && strings.EqualFold(address[:n], signaled) {
		address = address[n:]
	}
	var connects connectTimer
	ctx = httptrace.WithClientTrace(ctx, &httptrace.ClientTrace{
		ConnectStart: func(_, address string) { connects.start(address, time.Now()) },
		ConnectDone:  func(_, address string, err error) { connects.done(address, err, time.Now()) },
	})
	avatars := &avatarTransport{base: pingTransport}
	network := minecraft.NetherNetHTTP{HTTPClient: &http.Client{Transport: avatars}}
	selected, err := network.Select(ctx, address)
	if err != nil {
		return endpoint.Status{}, 0, "", err
	}
	answer := avatars.forEndpoint(selected.(minecraft.NetherNetHTTP).URL)
	if answer.status == (endpoint.Status{}) {
		return endpoint.Status{}, 0, "", fmt.Errorf("%s: NetherNet endpoint returned no status", address)
	}
	return answer.status, connects.roundTrip(), answer.avatar, nil
}

// connectTimer measures a server's round trip as its fastest TCP connect. A whole HTTPS request
// takes several round trips and includes the server's own work.
type connectTimer struct {
	mu      sync.Mutex
	started map[string]time.Time
	fastest time.Duration
}

func (c *connectTimer) start(address string, now time.Time) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.started == nil {
		c.started = make(map[string]time.Time)
	}
	c.started[address] = now
}

func (c *connectTimer) done(address string, err error, now time.Time) {
	c.mu.Lock()
	defer c.mu.Unlock()
	started, ok := c.started[address]
	if err != nil || !ok {
		return
	}
	if took := now.Sub(started); c.fastest == 0 || took < c.fastest {
		c.fastest = took
	}
}

// roundTrip returns the fastest connect, or zero when none succeeded.
func (c *connectTimer) roundTrip() time.Duration {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.fastest
}

func pingWith(ctx context.Context, addresses []string, ping pingFunc) []PingResult {
	if len(addresses) > MaxPingTargets {
		addresses = addresses[:MaxPingTargets]
	}
	results := make([]PingResult, len(addresses))
	jobs := make(chan int)
	var wait sync.WaitGroup
	for range min(pingWorkers, len(addresses)) {
		wait.Add(1)
		go func() {
			defer wait.Done()
			for index := range jobs {
				results[index] = pingOne(ctx, addresses[index], ping)
			}
		}()
	}
	for index := range addresses {
		jobs <- index
	}
	close(jobs)
	wait.Wait()
	return results
}

func pingOne(ctx context.Context, address string, ping pingFunc) PingResult {
	result := PingResult{Address: address}
	target := withDefaultPort(strings.TrimSpace(address))
	if target == "" {
		return result
	}
	pingContext, cancel := context.WithTimeout(ctx, pingTimeout)
	defer cancel()
	status, roundTrip, avatar, err := ping(pingContext, target)
	if err != nil {
		return result
	}
	result.AvatarURL = avatar
	result.PingMillis = roundTrip.Milliseconds()
	result.MOTD, result.Online = strings.TrimSpace(status.ServerName), true
	result.Players, result.MaxPlayers = max(status.PlayerCount, 0), max(status.MaxPlayerCount, 0)
	return result
}

func withDefaultPort(address string) string {
	if address == "" {
		return ""
	}
	if _, _, err := net.SplitHostPort(address); err == nil {
		return address
	}
	return net.JoinHostPort(strings.Trim(address, "[]"), defaultPort)
}
