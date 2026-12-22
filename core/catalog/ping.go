package catalog

import (
	"context"
	"errors"
	"net"
	"net/http"
	"net/http/httptrace"
	"strings"
	"sync"
	"sync/atomic"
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
	pingWorkers    = 8
	defaultPort    = bridgecontract.DefaultBedrockPortText
)

// PingServers pings each address concurrently; unreachable servers come back offline.
func PingServers(ctx context.Context, addresses []string) []PingResult {
	return pingWith(ctx, addresses, pingServer)
}

// pingFunc returns a server's status as RakNet pong data and the round trip it took.
type pingFunc func(ctx context.Context, address string) ([]byte, time.Duration, error)

// pingServer asks for the status over NetherNet HTTP signaling and RakNet at once and returns the
// first answer.
func pingServer(ctx context.Context, address string) ([]byte, time.Duration, error) {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	type answer struct {
		pong      []byte
		roundTrip time.Duration
		err       error
	}
	transports := [...]pingFunc{pingNetherNet, pingRakNet}
	answers := make(chan answer, len(transports))
	for _, ping := range transports {
		go func() {
			pong, roundTrip, err := ping(ctx, address)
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

func pingNetherNet(ctx context.Context, address string) ([]byte, time.Duration, error) {
	timed := &timedTransport{base: http.DefaultTransport}
	status, err := minecraft.AddressNetwork{HTTPClient: &http.Client{Transport: timed}}.Status(ctx, address)
	if err != nil {
		return nil, 0, err
	}
	return status.RakNet(), time.Duration(timed.roundTrip.Load()), nil
}

// timedTransport records the round trip of the last request that succeeded, from the request
// being sent to its first response byte. Connecting takes several round trips of its own.
type timedTransport struct {
	base      http.RoundTripper
	roundTrip atomic.Int64 // nanoseconds; zero until a request succeeds
}

// RoundTrip implements http.RoundTripper.
func (t *timedTransport) RoundTrip(request *http.Request) (*http.Response, error) {
	var sent, answered atomic.Int64
	started := time.Now()
	response, err := t.base.RoundTrip(request.WithContext(httptrace.WithClientTrace(request.Context(), &httptrace.ClientTrace{
		WroteRequest:         func(httptrace.WroteRequestInfo) { sent.Store(int64(time.Since(started))) },
		GotFirstResponseByte: func() { answered.Store(int64(time.Since(started))) },
	})))
	if err == nil && response.StatusCode >= 200 && response.StatusCode <= 299 {
		t.roundTrip.Store(max(answered.Load()-sent.Load(), 0))
	}
	return response, err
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
