package proxy

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"log/slog"
	"net"
	"testing"
	"testing/synctest"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/hashimthearab/rust-mcbe/core/internal/streamnet"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

// scriptedAnswer is a packet a scripted server sends after staying silent for wait.
// Every answer needs a wait, so it never overtakes the client packet it answers.
type scriptedAnswer struct {
	wait      time.Duration
	pk        packet.Packet
	subClient byte
}

func (a scriptedAnswer) encode() []byte {
	buf := new(bytes.Buffer)
	_ = (&packet.Header{PacketID: a.pk.ID(), TargetSubClient: a.subClient}).Write(buf)
	a.pk.Marshal(minecraft.DefaultProtocol.NewWriter(buf, 0))
	return buf.Bytes()
}

// scriptedNetwork connects after connect, as a trust prompt holds a connect open, to a server that
// keeps the connection open, sends its answers and then stays silent.
type scriptedNetwork struct {
	minecraft.Network
	connect time.Duration
	answers []scriptedAnswer
}

func (n scriptedNetwork) DialContext(ctx context.Context, _ string) (net.Conn, error) {
	select {
	case <-time.After(n.connect):
	case <-ctx.Done():
		return nil, ctx.Err()
	}
	client, server := net.Pipe()
	drained := make(chan struct{})
	go func() {
		defer close(drained)
		_, _ = io.Copy(io.Discard, server)
	}()
	go func() {
		encoder := packet.NewEncoder(streamnet.NewFramedConn(server))
		for _, answer := range n.answers {
			select {
			case <-time.After(answer.wait):
			case <-drained:
				return
			}
			_ = encoder.Encode([][]byte{answer.encode()})
			if settings, ok := answer.pk.(*packet.NetworkSettings); ok {
				algorithm, _ := packet.CompressionByID(settings.CompressionAlgorithm)
				encoder.EnableCompression(algorithm, int(settings.CompressionThreshold))
			}
		}
	}()
	return streamnet.NewFramedConn(client), nil
}

// joinScriptedServer runs a session against network and returns its client's end, the frames it
// receives and the result of the session.
func joinScriptedServer(t *testing.T, network minecraft.Network) (net.Conn, <-chan []byte, <-chan error) {
	t.Helper()
	logger := slog.New(slog.DiscardHandler)
	prepared := newPreparedConnections("", nil, logger)
	prepared.resolveTarget = func(context.Context) (*resolvedUpstreamTarget, error) {
		return &resolvedUpstreamTarget{network: network, offline: true}, nil
	}
	server := &sessionServer{prepared: prepared, transfers: new(TransferState), logger: logger}
	client, core := net.Pipe()
	done := make(chan error, 1)
	go func() {
		err := server.serveConn(context.Background(), core)
		_ = core.Close()
		done <- err
	}()
	frame, err := encodeSessionJSON(bridgecontract.SessionKindConnect, testSessionConnect(t))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := streamnet.NewFramedConn(client).Write(frame); err != nil {
		t.Fatal(err)
	}
	return client, readSessionFrames(client), done
}

var (
	scriptedSettings = &packet.NetworkSettings{CompressionThreshold: 1, CompressionAlgorithm: packet.FlateCompression.EncodeCompression()}
	scriptedSuccess  = &packet.PlayStatus{Status: packet.PlayStatusLoginSuccess}
	scriptedOffer    = &packet.ResourcePacksInfo{}
	scriptedProbe    = &packet.NetworkStackLatency{Timestamp: 1, NeedsResponse: true}
)

// A server that goes silent during the login ends the join with a message saying so, counted from
// its last answer.
func TestSilentServerEndsTheLogin(t *testing.T) {
	const slow = loginAnswerLimit - time.Second
	for _, test := range []struct {
		name    string
		connect time.Duration
		answers []scriptedAnswer
		want    time.Duration
	}{
		{name: "never answers", want: loginAnswerLimit},
		{name: "never answers after a long trust prompt", connect: time.Hour, want: time.Hour + loginAnswerLimit},
		{name: "silent after network settings", answers: []scriptedAnswer{{wait: slow, pk: scriptedSettings}}, want: slow + loginAnswerLimit},
		{name: "silent after login success", answers: []scriptedAnswer{{wait: slow, pk: scriptedSettings}, {wait: slow, pk: scriptedSuccess}}, want: 2*slow + packOfferLimit},
		{name: "silent after latency probes before login success", answers: []scriptedAnswer{{wait: slow, pk: scriptedSettings}, {wait: slow, pk: scriptedProbe}, {wait: slow, pk: scriptedProbe}}, want: 3*slow + loginAnswerLimit},
		{name: "silent after latency probes before the pack offer", answers: []scriptedAnswer{{wait: slow, pk: scriptedSettings}, {wait: slow, pk: scriptedSuccess}, {wait: packOfferLimit - time.Second, pk: scriptedProbe}, {wait: packOfferLimit - time.Second, pk: scriptedProbe}}, want: 2*slow + 2*(packOfferLimit-time.Second) + packOfferLimit},
		{name: "offers packs only to a subclient", answers: []scriptedAnswer{{wait: slow, pk: scriptedSettings}, {wait: slow, pk: scriptedSuccess}, {wait: time.Second, pk: scriptedOffer, subClient: 1}}, want: 2*slow + packOfferLimit},
	} {
		t.Run(test.name, func(t *testing.T) {
			synctest.Test(t, func(t *testing.T) {
				start := time.Now()
				client, frames, done := joinScriptedServer(t, scriptedNetwork{connect: test.connect, answers: test.answers})
				defer client.Close()
				select {
				case frame := <-frames:
					var disconnect sessionDisconnect
					if len(frame) == 0 || frame[0] != bridgecontract.SessionKindDisconnect || json.Unmarshal(frame[1:], &disconnect) != nil ||
						disconnect.Message != "cinnabar.disconnect.loginUnanswered" {
						t.Fatalf("frame = %q", frame)
					}
				case <-time.After(24 * time.Hour):
					t.Fatal("the join was still waiting after a day")
				}
				if elapsed := time.Since(start); elapsed != test.want {
					t.Fatalf("join ended after %s, want %s", elapsed, test.want)
				}
				if err := <-done; !errors.Is(err, errLoginUnanswered) {
					t.Fatalf("session error = %v", err)
				}
			})
		})
	}
}

// Once the server has offered its packs, a download may take any time, and leaving still ends the
// join at once without a message.
func TestPackOfferEndsTheLoginDeadline(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		client, frames, done := joinScriptedServer(t, scriptedNetwork{answers: []scriptedAnswer{
			{wait: time.Second, pk: scriptedSettings},
			{wait: time.Second, pk: scriptedSuccess},
			{wait: packOfferLimit - time.Second, pk: scriptedOffer},
			{wait: time.Second, pk: scriptedSuccess},
		}})
		select {
		case frame := <-frames:
			t.Fatalf("the join ended during the pack download with %q", frame)
		case err := <-done:
			t.Fatalf("the join ended during the pack download: %v", err)
		case <-time.After(24 * time.Hour):
		}
		left := time.Now()
		_ = client.Close()
		if err := <-done; errors.Is(err, errLoginUnanswered) {
			t.Fatalf("leaving was reported as a silent server: %v", err)
		}
		if elapsed := time.Since(left); elapsed != 0 {
			t.Fatalf("leaving took %s", elapsed)
		}
		if frame, ok := <-frames; ok {
			t.Fatalf("a player who left was sent %q", frame)
		}
	})
}

// A player who leaves while the server is silent ends the join at once, not as a timeout.
func TestLeavingASilentServerEndsTheLoginAtOnce(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		client, _, done := joinScriptedServer(t, scriptedNetwork{})
		<-time.After(loginAnswerLimit / 2)
		left := time.Now()
		_ = client.Close()
		if err := <-done; err == nil || errors.Is(err, errLoginUnanswered) {
			t.Fatalf("session error = %v, want a cancellation", err)
		}
		if elapsed := time.Since(left); elapsed != 0 {
			t.Fatalf("leaving took %s", elapsed)
		}
	})
}
