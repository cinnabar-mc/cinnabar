package proxy

import (
	"context"
	"log/slog"
	"net"
	"net/http/httptest"
	"slices"
	"testing"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/hashimthearab/rust-mcbe/core/localworld"
	"github.com/pion/webrtc/v5"
)

// localNetherNetAPI allows loopback for test listeners without fixing their ICE credentials.
func localNetherNetAPI() *webrtc.API {
	settings := nethernet.NewSettingEngine()
	settings.SetIncludeLoopbackCandidate(true)
	return webrtc.NewAPI(webrtc.WithSettingEngine(settings))
}

// resolveLocalHTTP routes a local world at address as the launcher's report would.
func resolveLocalHTTP(t *testing.T, address string, loopbackOnly bool) *resolvedUpstreamTarget {
	t.Helper()
	target, err := withLocalTarget(func(context.Context) (localworld.ConnectionTarget, bool, error) {
		return localworld.ConnectionTarget{
			Address: address, Transport: localworld.TransportNetherNetHTTP, LoopbackOnly: loopbackOnly,
		}, true, nil
	}, onlineStub("unused"))(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	return target
}

// gatheredAddresses returns the host addresses a connection of api offers.
func gatheredAddresses(t *testing.T, api *webrtc.API) []net.IP {
	t.Helper()
	gatherer, err := api.NewICEGatherer(webrtc.ICEGatherOptions{})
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
		t.Fatal("local ICE gathering did not complete")
	}
	candidates, err := gatherer.GetLocalCandidates()
	if err != nil {
		t.Fatal(err)
	}
	var addresses []net.IP
	for _, candidate := range candidates {
		addresses = append(addresses, net.ParseIP(candidate.Address))
	}
	return addresses
}

// Every local world offers loopback, even with Wi-Fi and mobile data disabled. A BDS world keeps the
// other routes, which its container may need; a loopback-only server is offered no others.
func TestLocalWorldRoutesGatherTheCandidatesTheirServerNeeds(t *testing.T) {
	external := gatheredAddresses(t, webrtc.NewAPI(webrtc.WithSettingEngine(nethernet.NewSettingEngine())))
	for _, loopbackOnly := range []bool{false, true} {
		network := resolveLocalHTTP(t, "127.0.0.1:5000", loopbackOnly).network.(localNetherNetNetwork)
		got := gatheredAddresses(t, network.forDial().Dialer.API)
		if !slices.ContainsFunc(got, net.IPv4(127, 0, 0, 1).Equal) {
			t.Errorf("loopbackOnly=%v: no IPv4 loopback host candidate in %v", loopbackOnly, got)
		}
		for _, address := range external {
			if offered := slices.ContainsFunc(got, address.Equal); offered == loopbackOnly {
				t.Errorf("loopbackOnly=%v: external address offered = %v", loopbackOnly, offered)
			}
		}
	}
}

// Unastar's answer names its LAN addresses beside loopback; skipping them must not fail the dial.
func TestLoopbackOnlyDialConnectsToServerThatAlsoOffersExternalAddresses(t *testing.T) {
	log := slog.New(slog.DiscardHandler)
	handler := endpoint.HandlerConfig{Logger: log}.New()
	listener, err := nethernet.ListenConfig{API: localNetherNetAPI(), Log: log, DisableTrickleICE: true}.Listen(handler)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = listener.Close() })
	server := httptest.NewServer(handler)
	t.Cleanup(server.Close)
	target := resolveLocalHTTP(t, server.Listener.Addr().String(), true)
	ctx, cancel := context.WithTimeout(t.Context(), testwait.DefaultTimeout)
	defer cancel()
	conn, err := target.network.DialContext(ctx, target.address)
	if err != nil {
		t.Fatal(err)
	}
	_ = conn.Close()
}
