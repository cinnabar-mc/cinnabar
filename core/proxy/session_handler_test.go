package proxy

import (
	"context"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"sync/atomic"
	"testing"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/resource"
)

func allowAnyPeer(netip.Addr) bool { return true }

// The target and every pre-login transfer hop signal through the handler's dialer, so a server cannot
// transfer a session past the caller's policy.
func TestSessionHandlerSignalsThroughItsDialer(t *testing.T) {
	var reached atomic.Bool
	refused := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { reached.Store(true) }))
	defer refused.Close()
	handler, err := NewSessionHandler(SessionHandlerConfig{
		Dialer: policyDialer{}, AllowPeer: allowAnyPeer, Logger: slog.New(slog.DiscardHandler),
	})
	if err != nil {
		t.Fatal(err)
	}
	defer handler.Close()
	address := refused.Listener.Addr().String()
	for name, entry := range map[string]string{"target": address, "transfer hop": "entry.example:19132"} {
		target, err := handler.server.dialTarget(t.Context(), entry)
		if err != nil {
			t.Fatal(err)
		}
		conn, err := handler.server.prepared.hopNetwork(target, address).DialContext(t.Context(), address)
		if conn != nil || !errors.Is(err, errPolicyRefused) {
			t.Fatalf("%s: dial = %T, %v; want the dialer's refusal", name, conn, err)
		}
	}
	if reached.Load() {
		t.Fatal("a join reached a host the dialer refuses")
	}
}

// A server names its own game addresses, so one the dialer admits must still not lead the handler to
// a peer the policy refuses, neither by its answer nor by checking connectivity from there.
func TestSessionHandlerPlaysOnlyWithAllowedPeers(t *testing.T) {
	address := trustedListenerAddress(t)
	for _, allowed := range []bool{true, false} {
		t.Run(map[bool]string{true: "allowed", false: "refused"}[allowed], func(t *testing.T) {
			var asked atomic.Int32
			handler, err := NewSessionHandler(SessionHandlerConfig{
				Dialer:    new(net.Dialer),
				AllowPeer: func(netip.Addr) bool { asked.Add(1); return allowed },
				Logger:    slog.New(slog.DiscardHandler),
			})
			if err != nil {
				t.Fatal(err)
			}
			defer handler.Close()
			target, err := handler.server.dialTarget(t.Context(), address)
			if err != nil {
				t.Fatal(err)
			}
			timeout := testwait.DefaultTimeout
			if !allowed {
				timeout = 2 * time.Second // well past the allowed join, which shares this server
			}
			ctx, cancel := context.WithTimeout(t.Context(), timeout)
			defer cancel()
			conn, err := handler.server.prepared.hopNetwork(target, address).DialContext(ctx, address)
			if conn != nil {
				_ = conn.Close()
			}
			if (err == nil) != allowed || asked.Load() == 0 {
				t.Fatalf("dial = %v after %d policy checks, want joined = %v", err, asked.Load(), allowed)
			}
		})
	}
}

func TestSessionHandlerRequiresAnEgressPolicy(t *testing.T) {
	for name, cfg := range map[string]SessionHandlerConfig{
		"no dialer":      {AllowPeer: allowAnyPeer},
		"no peer policy": {Dialer: new(net.Dialer)},
	} {
		if _, err := NewSessionHandler(cfg); err == nil {
			t.Fatalf("%s: a handler was created", name)
		}
	}
}

var errPolicyRefused = errors.New("refused by policy")

// policyDialer opens connections to allowed only.
type policyDialer struct{ allowed string }

// DialContext enforces the test destination policy after each redirect.
func (d policyDialer) DialContext(ctx context.Context, network, address string) (net.Conn, error) {
	if address != d.allowed {
		return nil, errPolicyRefused
	}
	return new(net.Dialer).DialContext(ctx, network, address)
}

// A server's pack URL and every redirect it answers with dial through the handler's dialer, so a
// download cannot reach a host the dialer refuses.
func TestSessionHandlerDownloadsPacksThroughItsDialer(t *testing.T) {
	var reached atomic.Bool
	internal := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { reached.Store(true) }))
	defer internal.Close()
	public := httptest.NewServer(http.RedirectHandler(internal.URL+"/pack.zip", http.StatusFound))
	defer public.Close()
	handler, err := NewSessionHandler(SessionHandlerConfig{
		Dialer:    policyDialer{allowed: public.Listener.Addr().String()},
		AllowPeer: allowAnyPeer,
		Logger:    slog.New(slog.DiscardHandler),
	})
	if err != nil {
		t.Fatal(err)
	}
	defer handler.Close()
	prepared := handler.server.prepared
	prepared.resolveTarget = func(context.Context) (*resolvedUpstreamTarget, error) {
		return &resolvedUpstreamTarget{address: "entry.example:19132", network: minecraft.NetherNetHTTP{}}, nil
	}
	var client *http.Client
	prepared.dialTarget = func(_ context.Context, _ *resolvedUpstreamTarget, dialer minecraft.Dialer) (upstreamSession, error) {
		client = dialer.HTTPClient
		return nil, errors.New("stop")
	}
	if _, err := prepared.connect(t.Context(), dialerTestDownstream{protocol: minecraft.DefaultProtocol}); err == nil {
		t.Fatal("connect succeeded without an upstream")
	}
	if client == nil {
		t.Fatal("the upstream Dialer downloads packs with http.DefaultClient")
	}
	if _, err := resource.ReadURLWithProgress(t.Context(), client, public.URL+"/pack.zip", 1<<20, nil); !errors.Is(err, errPolicyRefused) {
		t.Fatalf("download redirected to a refused host: %v, want the dialer's refusal", err)
	}
	if reached.Load() {
		t.Fatal("a redirect reached a host the dialer refuses")
	}
}
