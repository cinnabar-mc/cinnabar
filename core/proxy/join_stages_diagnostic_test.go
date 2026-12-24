//go:build joinprofile

package proxy

import (
	"context"
	"encoding/binary"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"slices"
	"strings"
	"testing"

	"github.com/df-mc/go-nethernet"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/hashimthearab/rust-mcbe/core/internal/joinprofile"
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/sandertv/go-raknet"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
	"golang.org/x/oauth2"
)

// TestDiagnosticJoinStages distinguishes login success from spawn and logs each stage once.
func TestDiagnosticJoinStages(t *testing.T) {
	output := captureJoinProfile(t)
	d := withDiagnosticJoinStages(joinprofile.Start(t.Context(), 42), minecraft.Dialer{}, slog.Default())
	emit := func(id uint32, body []byte) { d.PacketObserver.Func(packet.Header{PacketID: id}, body, nil, nil) }
	emit(packet.IDPlayStatus, []byte{0})
	var status [4]byte
	emit(packet.IDPlayStatus, status[:])
	binary.BigEndian.PutUint32(status[:], 3)
	emit(packet.IDPlayStatus, status[:])
	emit(packet.IDPlayStatus, status[:])
	emit(packet.IDTransfer, []byte("private-target"))
	emit(packet.IDTransfer, nil)
	emit(packet.IDSetLocalPlayerAsInitialised, nil)
	emit(packet.IDLevelChunk, []byte("secret-payload"))
	for _, stage := range []string{"login_success", "player_spawn", "server_transfer", "player_initialized"} {
		if strings.Count(output.String(), "stage="+stage+" ") != 1 {
			t.Fatalf("stage %s was not logged once: %s", stage, output.String())
		}
	}
	if strings.Contains(output.String(), "first_level_chunk") || strings.Contains(output.String(), "secret-payload") || strings.Contains(output.String(), "private-target") {
		t.Fatal("observer continued past initialization or retained packet data")
	}
}

// A server transfers players long after they initialize, which is the receipt a slow transfer needs.
func TestDiagnosticJoinStagesRecordTransferAfterInitialization(t *testing.T) {
	output := captureJoinProfile(t)
	d := withDiagnosticJoinStages(joinprofile.Start(t.Context(), 42), minecraft.Dialer{}, slog.Default())
	server := &net.UDPAddr{IP: net.IPv4(203, 0, 113, 7), Port: 19132}
	emit := func(id uint32, body []byte) { d.PacketObserver.Func(packet.Header{PacketID: id}, body, server, server) }
	emit(packet.IDSetLocalPlayerAsInitialised, nil)
	emit(packet.IDLevelChunk, []byte("secret-payload"))
	emit(packet.IDTransfer, []byte("private-target"))
	emit(packet.IDTransfer, []byte("private-target"))
	requireStages(t, output.String(), "player_initialized", "server_transfer")
	if strings.Count(output.String(), "stage=server_transfer ") != 2 || strings.Contains(output.String(), "first_level_chunk") {
		t.Fatalf("after initialization every transfer and nothing else must be recorded:\n%s", output.String())
	}
	requireNoPrivateData(t, output.String(), "203.0.113.7", "secret-payload", "private-target")
}

// An addressed NetherNet join is timed from its probe to the end of its handshake, without naming
// the server, its credentials or either session description.
func TestDiagnosticDialStagesFollowAddressedNetherNetJoin(t *testing.T) {
	output := captureJoinProfile(t)
	address := trustedListenerAddress(t)
	relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) {
		return &nethernet.Credentials{ExpirationInSeconds: 60, ICEServers: []nethernet.ICEServer{
			{Username: "relay-user", Password: "relay-secret", URLs: []string{"turn:relay.example:3478"}},
		}}, nil
	})
	ctx, cancel := context.WithTimeout(joinprofile.Start(t.Context(), 42), testwait.DefaultTimeout)
	defer cancel()
	signedIn := minecraft.Dialer{TokenSource: oauth2.StaticTokenSource(&oauth2.Token{})}
	network := withDiagnosticDialStages(ctx, remoteServerNetwork(slog.Default(), nil, relay.joinRelay), signedIn)
	prepared := newPreparedTransport(ctx, network, address)
	defer prepared.finish(false)
	conn, err := prepared.DialContext(ctx, address)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	requireStages(t, output.String(), "upstream_dial_started", "transport_selection", "nethernet_selected", "transport_dial",
		"nethernet_credentials", "nethernet_gathering_started", "nethernet_gathering_done", "nethernet_answer_accepted",
		"nethernet_ice_connected", "nethernet_dtls_connected")
	requireNoPrivateData(t, output.String(), address, "relay-user", "relay-secret", "relay.example")
}

// A signed-out Dialer selects and dials its own transport, which must be timed like a prepared one.
func TestDiagnosticDialStagesFollowSignedOutJoin(t *testing.T) {
	address := trustedListenerAddress(t)
	output := signedOutJoinProfile(t, address, remoteServerNetwork(slog.Default(), nil, nil))
	requireStages(t, output, "upstream_dial_started", "transport_selection", "nethernet_selected", "transport_dial",
		"nethernet_gathering_started", "nethernet_gathering_done", "nethernet_answer_accepted", "nethernet_ice_connected",
		"nethernet_dtls_connected", "network_settings_request")
	requireNoPrivateData(t, output, address)
}

// RakNet joins are timed whether a probe chose RakNet or the target asked for it.
func TestDiagnosticDialStagesFollowSignedOutRakNetJoin(t *testing.T) {
	listener, err := raknet.ListenConfig{ErrorLog: slog.New(slog.DiscardHandler)}.Listen("127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	go func() {
		for {
			if _, err := listener.Accept(); err != nil {
				return
			}
		}
	}()
	probed := remoteServerNetwork(slog.Default(), nil, nil)
	probed.HTTPClient = &http.Client{Transport: authTransport(func(*http.Request) (*http.Response, error) {
		return nil, errors.New("no HTTP signaling")
	})}
	for _, test := range []struct {
		name     string
		network  minecraft.Network
		selected []string
	}{
		{"probed", probed, []string{"transport_selection", "raknet_selected"}},
		{"requested", remoteRakNet(), nil},
	} {
		t.Run(test.name, func(t *testing.T) {
			output := signedOutJoinProfile(t, listener.Addr().String(), test.network)
			requireStages(t, output, slices.Concat([]string{"upstream_dial_started"}, test.selected,
				[]string{"transport_dial", "network_settings_request"})...)
			requireNoPrivateData(t, output, listener.Addr().String())
		})
	}
	captureJoinProfile(t)
	staged := withDiagnosticDialStages(joinprofile.Start(t.Context(), 42), probed, minecraft.Dialer{})
	selected, err := staged.(diagnosticSelection).Select(t.Context(), listener.Addr().String())
	if err != nil || !minecraft.IsRakNet(selected) {
		t.Fatalf("selection = %T, %v; want one still recognized as RakNet", selected, err)
	}
}

// signedOutJoinProfile returns what a signed-out join to address over network records until its login.
func signedOutJoinProfile(t *testing.T, address string, network minecraft.Network) string {
	t.Helper()
	output := captureJoinProfile(t)
	ctx, cancel := context.WithTimeout(joinprofile.Start(t.Context(), 42), testwait.DefaultTimeout)
	target := &resolvedUpstreamTarget{address: address, network: network}
	dialed := make(chan error, 1)
	go func() {
		// The fixture never answers the login, so the dial ends when the test cancels it.
		_, err := newPreparedConnections("", nil, slog.Default()).dialTarget(ctx, target, minecraft.Dialer{})
		dialed <- err
	}()
	recorded := output.waitFor(ctx, "stage=network_settings_request ")
	cancel()
	if err := <-dialed; !recorded {
		t.Fatalf("join never reached login: %v\n%s", err, output.String())
	}
	if !strings.Contains(output.String(), "stage=transport_dial duration_ms=") {
		t.Fatalf("the dial's duration was not recorded:\n%s", output.String())
	}
	return output.String()
}

// A LAN world's network keeps its signaling, so only the steps after its offer are visible.
func TestDiagnosticDialStagesFollowLANJoin(t *testing.T) {
	output := captureJoinProfile(t)
	ctx, cancel := context.WithTimeout(joinprofile.Start(t.Context(), 42), testwait.DefaultTimeout)
	signaling := serveDiagnosticJoin(t, ctx, cancel)
	conn, err := withDiagnosticDialStages(ctx, minecraft.NetherNet{Signaling: signaling, Dialer: nethernet.Dialer{
		Log: slog.Default(), AllowIdentitylessServer: true,
	}}, minecraft.Dialer{}).DialContext(ctx, oneServerNetworkID)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if !output.waitFor(ctx, "stage=nethernet_gathering_done ") {
		t.Fatalf("gathering end was not recorded:\n%s", output.String())
	}
	requireStages(t, output.String(), "upstream_dial_started", "nethernet_answer_accepted", "nethernet_ice_connected", "nethernet_dtls_connected")
	requireNoPrivateData(t, output.String())
}

// Signaled joins trickle candidates, so their gathering starts after the offer.
func TestDiagnosticDialStagesFollowSignaledNetherNetJoin(t *testing.T) {
	output := captureJoinProfile(t)
	ctx, cancel := context.WithTimeout(joinprofile.Start(t.Context(), 42), testwait.DefaultTimeout)
	signaling := serveDiagnosticJoin(t, ctx, cancel)
	conn, err := withDiagnosticDialStages(ctx, scopedNetherNetNetwork{
		logger: slog.Default(),
		signal: func(context.Context, string) (minecraft.SignalingConn, error) {
			return stunOnlySignaling{closableSignaling{signaling}}, nil
		},
	}, minecraft.Dialer{}).DialContext(ctx, oneServerNetworkID)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	for _, stage := range []string{"nethernet_first_candidate", "nethernet_gathering_done"} {
		if !output.waitFor(ctx, "stage="+stage+" ") {
			t.Fatalf("stage %s missing:\n%s", stage, output.String())
		}
	}
	requireStages(t, output.String(), "transport_dial", "nethernet_signaling", "nethernet_offer_sent", "nethernet_gathering_started",
		"nethernet_answer_accepted", "nethernet_ice_connected", "nethernet_dtls_connected")
	requireNoPrivateData(t, output.String())
}

// A transfer is timed from its receipt to the message that hands it to the client, under the join's ID.
func TestDiagnosticStagesFollowSessionTransfer(t *testing.T) {
	output := captureJoinProfile(t)
	listener, network := newAdmissionTestListener(t, nil)
	dir := t.TempDir()
	newTestSessionServer(t, dir, func(server *sessionServer) {
		server.prepared.dialTarget = newPreparedConnections("", nil, slog.Default()).dialTarget
		server.prepared.resolveTarget = func(context.Context) (*resolvedUpstreamTarget, error) {
			return &resolvedUpstreamTarget{network: network, offline: true}, nil
		}
	})
	accepted := make(chan *minecraft.Conn, 1)
	go func() {
		defer close(accepted)
		if conn, err := listener.Accept(); err == nil {
			_ = conn.(*minecraft.Conn).WritePacketImmediate(&packet.StartGame{EntityRuntimeID: 9})
			accepted <- conn.(*minecraft.Conn)
		}
	}()
	request := testSessionConnect(t)
	request.JoinProfileID = 42
	client, frames := dialTestSession(t, dir, request)
	if frame := <-frames; len(frame) == 0 || frame[0] != bridgecontract.SessionKindHandoff {
		t.Fatalf("first frame = %.8x", frame)
	}
	upstream := <-accepted
	if upstream == nil {
		t.Fatal("upstream accept failed")
	}
	defer upstream.Close()
	ctx, cancel := context.WithTimeout(t.Context(), testwait.DefaultTimeout)
	defer cancel()
	defer context.AfterFunc(ctx, func() { _ = upstream.Close() })()
	initialized := encodeTestPacket(&packet.SetLocalPlayerAsInitialised{EntityRuntimeID: 9})
	if _, err := client.Write(append([]byte{bridgecontract.SessionKindBatch}, appendSessionBatchPacket(nil, initialized)...)); err != nil {
		t.Fatal(err)
	}
	if _, err := upstream.ReadBatch(); err != nil {
		t.Fatal(err)
	}
	if err := upstream.WritePacketImmediate(&packet.Transfer{Address: "play.example.net", Port: 19132}); err != nil {
		t.Fatal(err)
	}
	if frame := <-frames; len(frame) == 0 || frame[0] != bridgecontract.SessionKindTransfer {
		t.Fatalf("transfer frame = %.8x", frame)
	}
	if !output.waitFor(ctx, "stage=transfer_written ") {
		t.Fatalf("transfer write was not recorded:\n%s", output.String())
	}
	requireStages(t, output.String(), "upstream_dial_started", "network_settings_request", "player_initialized", "server_transfer", "transfer_written")
	requireNoPrivateData(t, output.String(), "play.example.net", "Steve")
}

// serveDiagnosticJoin answers one dial over the returned signaling until the test ends, then cancels.
func serveDiagnosticJoin(t *testing.T, ctx context.Context, cancel context.CancelFunc) *oneServerSignaling {
	t.Helper()
	signaling, served := newOneServerSignaling(ctx), make(chan error, 1)
	// The message's size also caps the server's channel acknowledgements, so it must not be empty.
	go func() { served <- serveOneMessage(ctx, signaling, []byte("welcome")) }()
	t.Cleanup(func() {
		cancel()
		if err := <-served; t.Failed() {
			t.Logf("server: %v", err)
		}
	})
	return signaling
}

// closableSignaling gives test signaling the lifetime a dial owns.
type closableSignaling struct{ nethernet.Signaling }

func (closableSignaling) Close() error { return nil }

// requireStages fails unless output records every stage in order.
func requireStages(t *testing.T, output string, stages ...string) {
	t.Helper()
	previous := -1
	for _, stage := range stages {
		position := strings.Index(output, "stage="+stage+" ")
		if position <= previous {
			t.Fatalf("stage %q missing or out of order:\n%s", stage, output)
		}
		previous = position
	}
}

// requireNoPrivateData fails if output holds private, a local address or part of a session description
// or identity token.
func requireNoPrivateData(t *testing.T, output string, private ...string) {
	t.Helper()
	private = append(private, "127.0.0.1", "a=candidate", "a=fingerprint", "a=identity", "ice-ufrag", "ice-pwd", "eyJ")
	addresses, err := net.InterfaceAddrs()
	if err != nil {
		t.Fatal(err)
	}
	for _, address := range addresses {
		if network, ok := address.(*net.IPNet); ok {
			private = append(private, network.IP.String())
		}
	}
	for _, value := range private {
		if strings.Contains(output, value) {
			t.Fatalf("diagnostics contain %q:\n%s", value, output)
		}
	}
}
