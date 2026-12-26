package proxy

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"log/slog"
	"net"
	"net/http"
	"slices"
	"testing"
	"testing/synctest"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/hashimthearab/rust-mcbe/core/internal/streamnet"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
	"github.com/sandertv/gophertunnel/minecraft/resource"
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
// keeps the connection open, sends its answers and then stays silent. cdn answers URL pack downloads.
type scriptedNetwork struct {
	minecraft.Network
	connect time.Duration
	answers []scriptedAnswer
	cdn     http.RoundTripper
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
func joinScriptedServer(t *testing.T, network scriptedNetwork) (net.Conn, <-chan []byte, <-chan error) {
	t.Helper()
	logger := slog.New(slog.DiscardHandler)
	prepared := newPreparedConnections("", nil, logger)
	prepared.httpClient = &http.Client{Transport: network.cdn}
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
	scriptedStart    = &packet.StartGame{EntityRuntimeID: 9}
)

// scriptedPack is one pack as a server offers it, sends it in chunks and stacks it.
type scriptedPack struct {
	offer, urlOffer *packet.ResourcePacksInfo
	info            *packet.ResourcePackDataInfo
	chunks          []packet.Packet
	stack           *packet.ResourcePackStack
	pieces          [][]byte // the archive, split as chunks is
}

func newScriptedPack(t *testing.T) scriptedPack {
	t.Helper()
	const chunkSize = 64
	archive := testAdmissionPackArchive(t)
	pack, err := resource.ReadBytes(archive)
	if err != nil {
		t.Fatal(err)
	}
	size, name := uint64(len(archive)), packIdentity(pack)
	offer := func(url string) *packet.ResourcePacksInfo {
		return &packet.ResourcePacksInfo{TexturePackRequired: true, TexturePacks: []protocol.TexturePackInfo{
			{UUID: pack.UUID(), Version: pack.Version(), Size: size, DownloadURL: url},
		}}
	}
	scripted := scriptedPack{
		offer:    offer(""),
		urlOffer: offer("https://packs.test/pack.zip"),
		info:     &packet.ResourcePackDataInfo{UUID: name, DataChunkSize: chunkSize, Size: size, PackType: packet.ResourcePackTypeResources},
		stack: &packet.ResourcePackStack{TexturePackRequired: true, TexturePacks: []protocol.StackResourcePack{
			{UUID: pack.UUID().String(), Version: pack.Version()},
		}},
		pieces: slices.Collect(slices.Chunk(archive, chunkSize)),
	}
	for index, data := range scripted.pieces {
		scripted.chunks = append(scripted.chunks, &packet.ResourcePackChunkData{
			UUID: name, ChunkIndex: uint32(index), DataOffset: uint64(index) * chunkSize, Data: data,
		})
	}
	return scripted
}

// answersEvery scripts packets that each follow wait of silence.
func answersEvery(wait time.Duration, packets ...packet.Packet) []scriptedAnswer {
	answers := make([]scriptedAnswer, 0, len(packets))
	for _, pk := range packets {
		answers = append(answers, scriptedAnswer{wait: wait, pk: pk})
	}
	return answers
}

// scriptedCDN sends each piece after wait, then ends the body, or stays silent if stalled.
type scriptedCDN struct {
	wait    time.Duration
	pieces  [][]byte
	stalled bool
}

func (cdn scriptedCDN) RoundTrip(request *http.Request) (*http.Response, error) {
	body, server := io.Pipe()
	context.AfterFunc(request.Context(), func() { _ = server.CloseWithError(context.Cause(request.Context())) })
	go func() {
		for _, piece := range cdn.pieces {
			select {
			case <-time.After(cdn.wait):
			case <-request.Context().Done():
				return
			}
			_, _ = server.Write(piece)
		}
		if !cdn.stalled {
			_ = server.Close()
		}
	}()
	return &http.Response{StatusCode: http.StatusOK, ContentLength: -1, Body: body, Request: request}, nil
}

// A server that goes silent during the login ends the join with a message saying so, counted from
// its last answer.
func TestSilentServerEndsTheLogin(t *testing.T) {
	const slow = loginAnswerLimit - time.Second
	pack := newScriptedPack(t)
	accepted := answersEvery(time.Second, scriptedSettings, scriptedSuccess)
	for _, test := range []struct {
		name    string
		connect time.Duration
		answers []scriptedAnswer
		cdn     scriptedCDN
		want    time.Duration
	}{
		{name: "never answers", want: loginAnswerLimit},
		{name: "never answers after a long trust prompt", connect: time.Hour, want: time.Hour + loginAnswerLimit},
		{name: "silent after network settings", answers: []scriptedAnswer{{wait: slow, pk: scriptedSettings}}, want: slow + loginAnswerLimit},
		{name: "silent after login success", answers: []scriptedAnswer{{wait: slow, pk: scriptedSettings}, {wait: slow, pk: scriptedSuccess}}, want: 2*slow + joinAnswerLimit},
		{name: "silent after latency probes before login success", answers: []scriptedAnswer{{wait: slow, pk: scriptedSettings}, {wait: slow, pk: scriptedProbe}, {wait: slow, pk: scriptedProbe}}, want: 3*slow + loginAnswerLimit},
		{name: "silent after latency probes before the pack offer", answers: []scriptedAnswer{{wait: slow, pk: scriptedSettings}, {wait: slow, pk: scriptedSuccess}, {wait: joinAnswerLimit - time.Second, pk: scriptedProbe}, {wait: joinAnswerLimit - time.Second, pk: scriptedProbe}}, want: 2*slow + 2*(joinAnswerLimit-time.Second) + joinAnswerLimit},
		{name: "offers packs only to a subclient", answers: []scriptedAnswer{{wait: slow, pk: scriptedSettings}, {wait: slow, pk: scriptedSuccess}, {wait: time.Second, pk: scriptedOffer, subClient: 1}}, want: 2*slow + joinAnswerLimit},
		{name: "silent after offering packs", answers: append(accepted, answersEvery(time.Second, pack.offer)...), want: 3*time.Second + joinAnswerLimit},
		{name: "silent after offering packs before login success", answers: answersEvery(time.Second, scriptedSettings, pack.offer), want: 2*time.Second + joinAnswerLimit},
		{name: "silent before the first pack chunk", answers: append(accepted, answersEvery(time.Second, pack.offer, pack.info)...), want: 4*time.Second + joinAnswerLimit},
		{name: "silent between pack chunks", answers: append(accepted, answersEvery(time.Second, pack.offer, pack.info, pack.chunks[0])...), want: 5*time.Second + joinAnswerLimit},
		{name: "silent during a URL pack download", answers: append(accepted, answersEvery(time.Second, pack.urlOffer)...), cdn: scriptedCDN{wait: time.Second, pieces: pack.pieces[:2], stalled: true}, want: 5*time.Second + joinAnswerLimit},
		{name: "silent after offering no packs", answers: append(accepted, answersEvery(time.Second, scriptedOffer)...), want: 3*time.Second + joinAnswerLimit},
		{name: "silent after the pack stack", answers: append(accepted, answersEvery(time.Second, scriptedOffer, &packet.ResourcePackStack{})...), want: 4*time.Second + joinAnswerLimit},
	} {
		t.Run(test.name, func(t *testing.T) {
			synctest.Test(t, func(t *testing.T) {
				start := time.Now()
				client, frames, done := joinScriptedServer(t, scriptedNetwork{connect: test.connect, answers: test.answers, cdn: test.cdn})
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

// A join the server keeps answering reaches the game however long it takes in total.
func TestAnsweringServerNeverHitsTheLoginDeadline(t *testing.T) {
	const quick, slow = time.Second, 299 * time.Second // slow is just inside the silence vanilla allows for the pack offer
	pack := newScriptedPack(t)
	accepted := answersEvery(quick, scriptedSettings, scriptedSuccess)
	download := append([]packet.Packet{pack.offer, pack.info}, append(pack.chunks, pack.stack, scriptedStart)...)
	for _, test := range []struct {
		name    string
		answers []scriptedAnswer
		cdn     scriptedCDN
		want    time.Duration
	}{
		{name: "no packs", answers: append(accepted, answersEvery(quick, scriptedOffer, &packet.ResourcePackStack{}, scriptedStart)...), want: 5 * quick},
		{name: "quick pack download", answers: append(accepted, answersEvery(quick, download...)...), want: time.Duration(2+len(download)) * quick},
		{name: "slow pack download", answers: append(accepted, answersEvery(slow, download...)...), want: 2*quick + time.Duration(len(download))*slow},
		{
			name:    "slow URL pack download",
			answers: append(accepted, answersEvery(quick, pack.urlOffer, pack.stack, scriptedStart)...),
			cdn:     scriptedCDN{wait: slow, pieces: pack.pieces},
			want:    3*quick + time.Duration(len(pack.pieces))*slow + quick,
		},
		{name: "slow to start the game", answers: append(accepted, append(answersEvery(quick, scriptedOffer, &packet.ResourcePackStack{}), answersEvery(slow, scriptedProbe, scriptedProbe, scriptedStart)...)...), want: 4*quick + 3*slow},
	} {
		t.Run(test.name, func(t *testing.T) {
			synctest.Test(t, func(t *testing.T) {
				start := time.Now()
				client, frames, done := joinScriptedServer(t, scriptedNetwork{answers: test.answers, cdn: test.cdn})
				select {
				case frame := <-frames:
					if len(frame) == 0 || frame[0] != bridgecontract.SessionKindHandoff {
						t.Fatalf("after %s: frame = %q, want the handoff", time.Since(start), frame)
					}
				case <-time.After(24 * time.Hour):
					t.Fatal("the join was still waiting after a day")
				}
				if elapsed := time.Since(start); elapsed != test.want {
					t.Fatalf("join finished after %s, want %s", elapsed, test.want)
				}
				_ = client.Close()
				<-done
			})
		})
	}
}

// Leaving during a pack download ends the join at once, without a message.
func TestLeavingAPackDownloadEndsTheLoginAtOnce(t *testing.T) {
	pack := newScriptedPack(t)
	synctest.Test(t, func(t *testing.T) {
		client, frames, done := joinScriptedServer(t, scriptedNetwork{
			answers: answersEvery(time.Second, scriptedSettings, scriptedSuccess, pack.offer, pack.info, pack.chunks[0]),
		})
		select {
		case frame := <-frames:
			t.Fatalf("the join ended during the pack download with %q", frame)
		case err := <-done:
			t.Fatalf("the join ended during the pack download: %v", err)
		case <-time.After(joinAnswerLimit / 2):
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
