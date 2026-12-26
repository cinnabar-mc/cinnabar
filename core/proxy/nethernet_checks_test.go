package proxy

import (
	"context"
	"log/slog"
	"net"
	"testing"
	"testing/synctest"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/pion/ice/v5"
	"github.com/pion/logging"
	"github.com/pion/transport/v5/vnet"
	"github.com/pion/webrtc/v5"
)

// A join opens its connection as soon as the server answers: one round trip to find a working pair,
// at most one check round to pick it and one round trip to select it. The network and the clock are
// virtual, so the time is exact.
func TestNetherNetDialConnectsWithoutWaitingOutACheckRound(t *testing.T) {
	const oneWay = 15 * time.Millisecond
	synctest.Test(t, func(t *testing.T) {
		router, err := vnet.NewRouter(&vnet.RouterConfig{
			CIDR: "10.0.0.0/24", MinDelay: oneWay, LoggerFactory: logging.NewDefaultLoggerFactory(),
		})
		if err != nil {
			t.Fatal(err)
		}
		client := newVirtualPeer(t, router, "10.0.0.1", dialSettings())
		// A server that only answers checks, so none of its own can hurry the dialer's choice.
		answering := nethernet.NewSettingEngine()
		answering.SetLite(true)
		server := newVirtualPeer(t, router, "10.0.0.2", answering)
		if err := router.Start(); err != nil {
			t.Fatal(err)
		}
		defer func() { _ = router.Stop() }()
		client.gather(t)
		server.gather(t)
		client.learn(t, server)
		server.learn(t, client)

		started := time.Now()
		served := make(chan error, 1)
		go func() { served <- server.start(client, webrtc.ICERoleControlled) }()
		if err := client.start(server, webrtc.ICERoleControlling); err != nil {
			t.Fatalf("connect: %v", err)
		}
		took := time.Since(started)
		if err := <-served; err != nil {
			t.Fatalf("serve: %v", err)
		}
		_ = client.transport.Stop()
		_ = server.transport.Stop()
		if limit := 4*oneWay + iceCheckInterval; took > limit {
			t.Fatalf("connected after %v, want at most %v", took, limit)
		}
	})
}

// virtualPeer is one end of an ICE connection on a virtual network.
type virtualPeer struct {
	gatherer  *webrtc.ICEGatherer
	transport *webrtc.ICETransport
}

// newVirtualPeer attaches a peer with settings to router at address.
func newVirtualPeer(t *testing.T, router *vnet.Router, address string, settings webrtc.SettingEngine) *virtualPeer {
	t.Helper()
	network, err := vnet.NewNet(&vnet.NetConfig{StaticIPs: []string{address}})
	if err != nil {
		t.Fatal(err)
	}
	if err := router.AddNet(network); err != nil {
		t.Fatal(err)
	}
	settings.SetNet(network)
	settings.SetICEMulticastDNSMode(ice.MulticastDNSModeDisabled)
	api := webrtc.NewAPI(webrtc.WithSettingEngine(settings))
	gatherer, err := api.NewICEGatherer(webrtc.ICEGatherOptions{})
	if err != nil {
		t.Fatal(err)
	}
	return &virtualPeer{gatherer: gatherer, transport: api.NewICETransport(gatherer)}
}

// gather blocks until every local candidate is known.
func (p *virtualPeer) gather(t *testing.T) {
	t.Helper()
	done := make(chan struct{})
	p.gatherer.OnLocalCandidate(func(candidate *webrtc.ICECandidate) {
		if candidate == nil {
			close(done)
		}
	})
	if err := p.gatherer.Gather(); err != nil {
		t.Fatal(err)
	}
	<-done
}

// learn hands p the candidates of remote.
func (p *virtualPeer) learn(t *testing.T, remote *virtualPeer) {
	t.Helper()
	candidates, err := remote.gatherer.GetLocalCandidates()
	if err != nil {
		t.Fatal(err)
	}
	if err := p.transport.SetRemoteCandidates(candidates); err != nil {
		t.Fatal(err)
	}
}

// start connects to remote and returns once a pair is selected.
func (p *virtualPeer) start(remote *virtualPeer, role webrtc.ICERole) error {
	parameters, err := remote.gatherer.GetLocalParameters()
	if err != nil {
		return err
	}
	return p.transport.Start(nil, parameters, &role)
}

// Every production NetherNet dialer keeps checking a silent candidate past the 8 rounds pion allows by
// default, which at the shorter interval would leave a server 160 ms to start answering.
func TestNetherNetDialersKeepCheckingASilentServer(t *testing.T) {
	logger := slog.New(slog.DiscardHandler)
	apis := map[string]*webrtc.API{
		"addressed server":   remoteServerNetwork(logger, nil, nil).NetherNet.Dialer.API,
		"web relay":          peerFilteredAPI(allowAnyPeer),
		"JSON-RPC signaling": scopedNetherNetNetwork{logger: logger}.transport().Dialer.API,
		"local server":       localNetherNetAPI(),
	}
	for name, api := range apis {
		t.Run(name, func(t *testing.T) {
			if api == nil {
				// What go-nethernet builds for a dialer without an API.
				api = webrtc.NewAPI(webrtc.WithSettingEngine(nethernet.NewSettingEngine()))
			}
			ctx, cancel := context.WithTimeout(t.Context(), testwait.DefaultTimeout)
			defer cancel()
			gatherer, err := api.NewICEGatherer(webrtc.ICEGatherOptions{})
			if err != nil {
				t.Fatal(err)
			}
			peer := &virtualPeer{gatherer: gatherer, transport: api.NewICETransport(gatherer)}
			peer.gather(t)
			server, candidate := silentServer(t, gatherer)
			if err := peer.transport.SetRemoteCandidates([]webrtc.ICECandidate{candidate}); err != nil {
				t.Fatal(err)
			}
			role := webrtc.ICERoleControlling
			ended := make(chan struct{})
			go func() {
				defer close(ended)
				_ = peer.transport.Start(nil, webrtc.ICEParameters{
					UsernameFragment: "silentserver", Password: "silentserverpassword0000",
				}, &role)
			}()
			defer func() {
				_ = peer.transport.Stop()
				<-ended
			}()

			const wanted = pionMaxBindingRequests + 2
			if deadline, ok := ctx.Deadline(); ok {
				_ = server.SetReadDeadline(deadline)
			}
			checks := map[string]int{}
			buf := make([]byte, 1500)
			for {
				_, from, err := server.ReadFrom(buf)
				if err != nil {
					t.Fatalf("a silent server got %v checks for each pair, want %d: %v", checks, wanted, err)
				}
				checks[from.String()]++
				if checks[from.String()] == wanted {
					return
				}
			}
		})
	}
}

// silentServer listens where the gatherer's first IPv4 host candidate can reach it, and never answers.
func silentServer(t *testing.T, gatherer *webrtc.ICEGatherer) (net.PacketConn, webrtc.ICECandidate) {
	t.Helper()
	candidates, err := gatherer.GetLocalCandidates()
	if err != nil {
		t.Fatal(err)
	}
	for _, local := range candidates {
		ip := net.ParseIP(local.Address)
		if local.Typ != webrtc.ICECandidateTypeHost || ip.To4() == nil {
			continue
		}
		conn, err := net.ListenUDP("udp4", &net.UDPAddr{IP: ip})
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = conn.Close() })
		return conn, webrtc.ICECandidate{
			Foundation: "1", Priority: 1, Address: local.Address, Protocol: webrtc.ICEProtocolUDP,
			Port: uint16(conn.LocalAddr().(*net.UDPAddr).Port), Typ: webrtc.ICECandidateTypeHost, Component: 1,
		}
	}
	t.Skip("no IPv4 host candidate: this machine has no network interface")
	return nil, webrtc.ICECandidate{}
}
