package proxy

import (
	"context"
	"log/slog"
	"slices"
	"testing"
	"testing/synctest"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/pion/ice/v5"
	"github.com/pion/logging"
	"github.com/pion/stun/v5"
	"github.com/pion/transport/v5/vnet"
	"github.com/pion/webrtc/v5"
)

// An answer-only peer should be nominated on the first success without speeding up retries.
func TestNetherNetICELiteDial(t *testing.T) {
	const (
		rtt   = 2 * time.Millisecond
		retry = 200 * time.Millisecond
	)
	for _, tc := range []struct {
		name      string
		dropFirst bool
		probes    []time.Duration
	}{
		{"no loss", false, []time.Duration{0}},
		{"lost check", true, []time.Duration{0, retry}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			synctest.Test(t, func(t *testing.T) {
				var first time.Time
				var probes, nominations []time.Duration
				elapsed := dialICELite(t, rtt, func(chunk vnet.Chunk) bool {
					msg := stun.Message{Raw: chunk.UserData()}
					if msg.Decode() != nil || msg.Type != stun.BindingRequest {
						return true
					}
					if first.IsZero() {
						first = time.Now()
					}
					if msg.Contains(stun.AttrUseCandidate) {
						nominations = append(nominations, time.Since(first))
						return true
					}
					probes = append(probes, time.Since(first))
					return !tc.dropFirst || len(probes) > 1
				})
				synctest.Wait()
				t.Logf("dial took %v, probes %v, nominations %v", elapsed, probes, nominations)
				if !tc.dropFirst && elapsed >= 50*time.Millisecond {
					t.Errorf("ICE-lite dial took %v, want under 50 ms", elapsed)
				}
				if !slices.Equal(probes, tc.probes) {
					t.Errorf("STUN probes at %v, want %v", probes, tc.probes)
				}
				if want := tc.probes[len(tc.probes)-1] + rtt; len(nominations) != 1 || nominations[0] != want {
					t.Errorf("STUN nominations at %v, want one at %v", nominations, want)
				}
			})
		})
	}
}

// dialICELite times the addressed-server dial through data channel setup on a virtual LAN.
func dialICELite(t *testing.T, rtt time.Duration, filter vnet.ChunkFilter) time.Duration {
	t.Helper()
	router, err := vnet.NewRouter(&vnet.RouterConfig{
		CIDR: "192.0.2.0/24", MinDelay: rtt / 2, LoggerFactory: logging.NewDefaultLoggerFactory(),
	})
	if err != nil {
		t.Fatal(err)
	}
	router.AddChunkFilter(filter)
	api := func(lite bool) *webrtc.API {
		t.Helper()
		network, err := vnet.NewNet(&vnet.NetConfig{})
		if err != nil {
			t.Fatal(err)
		}
		if err := router.AddNet(network); err != nil {
			t.Fatal(err)
		}
		settings := nethernet.NewSettingEngine()
		settings.SetNet(network)
		settings.SetICEMulticastDNSMode(ice.MulticastDNSModeDisabled)
		settings.SetLite(lite)
		return webrtc.NewAPI(webrtc.WithSettingEngine(settings))
	}
	log := slog.New(slog.DiscardHandler)
	dialer := remoteServerNetwork(log, nil, nil).NetherNet.Dialer
	dialer.API = api(false)
	server := nethernet.ListenConfig{API: api(true), Log: log, AllowAnonymous: true}
	if err := router.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = router.Stop() })

	hub := memorySignalHub{peers: map[string]*memorySignaling{}}
	listener, err := server.Listen(iceLiteSignaling{hub.peer("server")})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = listener.Close() })
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	defer cancel()
	stop := context.AfterFunc(ctx, func() { _ = listener.Close() })
	defer stop()

	start := time.Now()
	conn, err := dialer.DialContext(ctx, "server", hub.peer("client"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = conn.Close() })
	elapsed := time.Since(start)
	peer, err := listener.Accept()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = peer.Close() })
	return elapsed
}

type iceLiteSignaling struct{ *memorySignaling }

// Signal lets the dialer process the answer before the lone candidate triggers its first check.
func (s iceLiteSignaling) Signal(ctx context.Context, signal *nethernet.Signal) error {
	if signal.Type == nethernet.SignalTypeCandidate {
		synctest.Wait()
	}
	return s.memorySignaling.Signal(ctx, signal)
}
