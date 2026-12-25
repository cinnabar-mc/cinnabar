package catalog

import (
	"context"
	"errors"
	"net"
	"net/http"
	"net/http/httptrace"
	"strings"
	"sync"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/sandertv/go-raknet"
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

// pingFunc returns a server's status as RakNet pong data and the round trip it took.
type pingFunc func(ctx context.Context, address string) ([]byte, time.Duration, error)

// pingTransports returns the host:port in address and how to ping it: over the transport an explicit
// target names, as joining does, or over both.
func pingTransports(address string) (string, []pingFunc) {
	for _, target := range []struct {
		prefix string
		ping   pingFunc
	}{
		{bridgecontract.NetherNetTargetPrefix + bridgecontract.NetherNetSignalingHTTP + "/", pingNetherNet},
		{bridgecontract.RakNetTargetPrefix, pingRakNet},
	} {
		if n := len(target.prefix); len(address) > n && strings.EqualFold(address[:n], target.prefix) {
			return address[n:], []pingFunc{target.ping}
		}
	}
	return address, []pingFunc{pingNetherNet, pingRakNet}
}

// pingServer asks for the status over every transport at once and returns the first valid pong.
func pingServer(ctx context.Context, address string) ([]byte, time.Duration, error) {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	type answer struct {
		pong      []byte
		roundTrip time.Duration
		err       error
	}
	address, transports := pingTransports(address)
	answers := make(chan answer, len(transports))
	for _, ping := range transports {
		go func() {
			pong, roundTrip, err := ping(ctx, address)
			if err == nil {
				_, err = minecraft.ParsePong(pong)
			}
			answers <- answer{pong, roundTrip, err}
		}()
	}
	var errs []error
	for range transports {
		a := <-answers
		if a.err == nil {
			return a.pong, a.roundTrip, nil
		}
		errs = append(errs, a.err)
	}
	return nil, 0, errors.Join(errs...)
}

func pingRakNet(ctx context.Context, address string) ([]byte, time.Duration, error) {
	started := time.Now()
	pong, err := raknet.PingContext(ctx, address)
	return pong, time.Since(started), err
}

// pingTransport connects afresh for every ping, so each one times a connection, and gives up on a
// stalled one early enough for the probe to go on from HTTPS to HTTP.
var pingTransport = newPingTransport()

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

func pingNetherNet(ctx context.Context, address string) ([]byte, time.Duration, error) {
	var connects connectTimer
	ctx = httptrace.WithClientTrace(ctx, &httptrace.ClientTrace{
		ConnectStart: func(_, address string) { connects.start(address, time.Now()) },
		ConnectDone:  func(_, address string, err error) { connects.done(address, err, time.Now()) },
	})
	status, err := minecraft.AddressNetwork{HTTPClient: &http.Client{Transport: pingTransport}}.Status(ctx, address)
	if err != nil {
		return nil, 0, err
	}
	return status.RakNet(), connects.roundTrip(), nil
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
	data, roundTrip, err := ping(pingContext, target)
	if err != nil {
		return result
	}
	result.PingMillis = roundTrip.Milliseconds()
	status, err := minecraft.ParsePong(data)
	if err != nil {
		return PingResult{Address: address}
	}
	result.MOTD, result.Online = strings.TrimSpace(status.ServerName), true
	result.Players, result.MaxPlayers = max(status.PlayerCount, 0), max(status.MaxPlayers, 0)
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
