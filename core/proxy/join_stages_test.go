package proxy

import (
	"bytes"
	"context"
	"log"
	"log/slog"
	"strings"
	"testing"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/internal/joinprofile"
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

// A local encrypted login exercises the production packet observer without remote accounts.
func TestJoinStageLogsFollowLocalEncryptedLogin(t *testing.T) {
	network := newMemoryNetwork()
	listener, err := (minecraft.ListenConfig{AuthenticationDisabled: true}).ListenNetwork(network, "")
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	done := make(chan error, 1)
	go func() {
		accepted, err := listener.Accept()
		if err != nil {
			done <- err
			return
		}
		defer accepted.Close()
		conn := accepted.(*minecraft.Conn)
		err = conn.WritePacketImmediate(relayFixtureStartup()...)
		done <- err
		<-conn.Context().Done()
	}()
	var logs bytes.Buffer
	logger := slog.New(slog.NewTextHandler(&logs, nil))
	dialer := withJoinStages(t.Context(), newUpstreamDialer(dialerTestDownstream{protocol: minecraft.DefaultProtocol}, nil), logger)
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	upstream, err := connectUpstream(ctx, "", "offline", logger, func(ctx context.Context, address string) (upstreamSession, error) {
		return dialer.DialContextNetwork(ctx, network, address)
	})
	if err != nil {
		t.Fatal(err)
	}
	defer upstream.Close()
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	previous := -1
	for _, stage := range []string{"upstream transport connected", "upstream network settings", "upstream login sent", "upstream server-to-client handshake", "upstream encryption enabled", "upstream resource packs info", "upstream resource packs stack", "upstream resource packs done", "upstream StartGame received", "upstream connected"} {
		position := strings.Index(logs.String(), `msg="`+stage+`"`)
		if position <= previous {
			t.Fatalf("stage %q missing or out of order:\n%s", stage, logs.String())
		}
		previous = position
	}
	for _, line := range strings.Split(strings.TrimSpace(logs.String()), "\n") {
		if !strings.Contains(line, "elapsed_ms=") && !strings.Contains(line, "connection starting") {
			t.Fatalf("missing duration: %s", line)
		}
	}
}

// go-nethernet rewording a message would silently drop its milestone.
func TestNetherNetStagesNameNegotiationMessages(t *testing.T) {
	var logs lockedBuffer
	logger := slog.New(slog.NewTextHandler(&logs, &slog.HandlerOptions{Level: slog.LevelDebug}))
	ctx, cancel := context.WithTimeout(t.Context(), testwait.DefaultTimeout)
	defer cancel()
	conn, err := remoteServerNetwork(logger, nil, nil).DialContext(ctx, trustedListenerAddress(t))
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	for message := range netherNetStages {
		if !strings.Contains(logs.String(), `msg="`+message+`"`) {
			t.Errorf("a NetherNet dial never logged %q", message)
		}
	}
}

// Shipping builds, and developer joins without a correlation ID, dial the network they were given and
// record no packets: debug logs alone must not enable the hooks.
func TestDiagnosticStagesOffCostNothing(t *testing.T) {
	output := captureJoinProfile(t)
	ctx, logger := joinprofile.Start(t.Context(), 0), slog.Default()
	var network minecraft.Network = remoteServerNetwork(logger, nil, nil)
	var staged minecraft.Network
	var dialer, plain minecraft.Dialer
	if allocs := testing.AllocsPerRun(100, func() {
		staged = withDiagnosticDialStages(ctx, network, plain)
		dialer = withDiagnosticJoinStages(ctx, plain, logger)
	}); allocs != 0 {
		t.Errorf("disabled diagnostics allocated %v times per dial", allocs)
	}
	if staged.(addressedServerNetwork).NetherNet.Dialer.Log != logger || dialer.PacketObserver.Func != nil {
		t.Error("disabled diagnostics changed the dial")
	}
	dialer = withJoinStages(ctx, plain, logger)
	for _, id := range []uint32{packet.IDRequestNetworkSettings, packet.IDPlayStatus, packet.IDLevelChunk, packet.IDTransfer, packet.IDSetLocalPlayerAsInitialised} {
		dialer.PacketObserver.Func(packet.Header{PacketID: id}, make([]byte, 4), nil, nil)
	}
	if len(dialer.PacketObserver.PacketIDs) != len(joinPacketStages) || strings.Contains(output.String(), "milestone") {
		t.Errorf("a join without an ID observed packets %v and recorded:\n%s", dialer.PacketObserver.PacketIDs, output)
	}
}

// captureJoinProfile collects the default logger's debug output until the test ends. SetDefault also
// redirects package log, where dials left over from other tests still write.
func captureJoinProfile(t *testing.T) *lockedBuffer {
	t.Helper()
	output, previous := new(lockedBuffer), slog.Default()
	writer, flags := log.Writer(), log.Flags()
	slog.SetDefault(slog.New(slog.NewTextHandler(output, &slog.HandlerOptions{Level: slog.LevelDebug})))
	log.SetOutput(writer)
	log.SetFlags(flags)
	t.Cleanup(func() { slog.SetDefault(previous) })
	return output
}
