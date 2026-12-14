package proxy

import (
	"context"
	"encoding/binary"
	"log/slog"
	"net"
	"sync"
	"testing"

	"github.com/df-mc/go-nethernet"
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/pion/webrtc/v5"
)

// Every production NetherNet configuration asks a STUN server from one socket. With an interface
// or address filter set on the API, pion asks once per local address instead, and an address that
// cannot reach the server holds the offer for the 5 s STUN timeout.
func TestNetherNetAsksEachSTUNServerFromOneSocket(t *testing.T) {
	logger := slog.New(slog.DiscardHandler)
	apis := map[string]*webrtc.API{
		"addressed server":   remoteServerNetwork(logger, nil, nil).NetherNet.Dialer.API,
		"HTTP signaling":     httpNetherNetNetwork(logger, nil, nil).NetherNet.Dialer.API,
		"JSON-RPC signaling": scopedNetherNetNetwork{logger: logger}.transport().Dialer.API,
		"friend host":        friendNetwork(nil, logger).ListenConfig.API,
		"local server":       localNetherNetAPI(),
	}
	for name, api := range apis {
		t.Run(name, func(t *testing.T) {
			if api == nil {
				// What go-nethernet builds for a dialer or listener without an API.
				api = webrtc.NewAPI(webrtc.WithSettingEngine(nethernet.NewSettingEngine()))
			}
			server, sockets := stunServer(t)
			gatherer, err := api.NewICEGatherer(webrtc.ICEGatherOptions{ICEServers: []webrtc.ICEServer{{URLs: []string{"stun:" + server}}}})
			if err != nil {
				t.Fatal(err)
			}
			defer gatherer.Close()
			done := make(chan struct{})
			gatherer.OnLocalCandidate(func(candidate *webrtc.ICECandidate) {
				if candidate == nil {
					close(done)
				}
			})
			if err := gatherer.Gather(); err != nil {
				t.Fatal(err)
			}
			ctx, cancel := context.WithTimeout(t.Context(), testwait.DefaultTimeout)
			defer cancel()
			select {
			case <-done:
			case <-ctx.Done():
				t.Fatal("gathering did not complete")
			}
			if got := sockets(); got != 1 {
				t.Fatalf("%d sockets asked the STUN server, want 1", got)
			}
		})
	}
}

// stunServer answers each Binding request on the returned loopback address with its sender's
// address, and counts the sockets that sent one.
func stunServer(t *testing.T) (address string, sockets func() int) {
	t.Helper()
	conn, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = conn.Close() })
	var mu sync.Mutex
	seen := map[string]bool{}
	go func() {
		request := make([]byte, 1500)
		for {
			n, from, err := conn.ReadFromUDP(request)
			if err != nil {
				return
			}
			if n < 20 || binary.BigEndian.Uint16(request) != 0x0001 {
				continue
			}
			mu.Lock()
			seen[from.String()] = true
			mu.Unlock()
			// Binding success with one MAPPED-ADDRESS attribute, on the request's transaction.
			reply := append([]byte{0x01, 0x01, 0, 12}, request[4:20]...)
			reply = append(reply, 0, 0x01, 0, 8, 0, 0x01, byte(from.Port>>8), byte(from.Port))
			_, _ = conn.WriteToUDP(append(reply, from.IP.To4()...), from)
		}
	}()
	return conn.LocalAddr().String(), func() int {
		mu.Lock()
		defer mu.Unlock()
		return len(seen)
	}
}
