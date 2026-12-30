package proxy

import (
	"bytes"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"net"
	"testing"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/hashimthearab/rust-mcbe/core/internal/streamnet"
)

// Simulate append growing past the reuse limit independently of Go's slice growth factor.
func TestSessionBatchReusesFittingFramesAfterCapacityOvershoot(t *testing.T) {
	const limit = bridgecontract.SessionPackChunkBytes
	local, peer := newMemoryConnPair()
	defer local.Close()
	client := streamnet.NewFramedConn(peer)
	oversized := make([]byte, limit+1)
	session := &sessionConn{conn: streamnet.NewFramedConn(local), pending: oversized[:0]}
	write := func(data []byte) {
		t.Helper()
		if err := session.WritePacketRaw(data); err != nil {
			t.Fatal(err)
		}
		if err := session.Flush(); err != nil {
			t.Fatal(err)
		}
		frame, err := client.ReadPacket()
		if err != nil {
			t.Fatal(err)
		}
		prefix := binary.AppendUvarint([]byte{bridgecontract.SessionKindBatch}, uint64(len(data)))
		if !bytes.HasPrefix(frame, prefix) || !bytes.Equal(frame[len(prefix):], data) {
			t.Fatalf("wrong batch for %d packet bytes", len(data))
		}
	}

	data := bytes.Repeat([]byte{0x09}, limit)
	size := limit - 1 - len(binary.AppendUvarint(nil, uint64(limit)))
	write(data[:size])
	if len(session.pending) != 0 || cap(session.pending) != limit {
		t.Fatalf("after a fitting frame, retained len=%d cap=%d", len(session.pending), cap(session.pending))
	}
	reused := &session.pending[:1][0]
	if reused == &oversized[0] {
		t.Fatal("kept the oversized backing array")
	}
	data[size-1]++
	write(data[:size])
	if cap(session.pending) != limit || &session.pending[:1][0] != reused {
		t.Fatal("reallocated the next fitting batch")
	}
	write(data[:size+1])
	if cap(session.pending) != 0 {
		t.Fatal("retained storage for an over-limit frame")
	}
}

func TestSessionFailedBatchDropsOversizedStorage(t *testing.T) {
	session := &sessionConn{
		conn:    streamnet.NewFramedConn(&terminalWriteConn{err: io.ErrClosedPipe}),
		pending: make([]byte, 0, bridgecontract.SessionPackChunkBytes+1),
	}
	if err := session.WritePacketRaw([]byte{0x09, 0x00}); err != nil {
		t.Fatal(err)
	}
	if err := session.Flush(); !errors.Is(err, io.ErrClosedPipe) || cap(session.pending) != 0 {
		t.Fatalf("failed flush returned %v and retained %d bytes", err, cap(session.pending))
	}
}

// sessionBatchSink isolates the writer's allocations from socket and reader costs.
type sessionBatchSink struct{ net.Conn }

func (sessionBatchSink) Write(data []byte) (int, error) { return len(data), nil }

// BenchmarkSessionBatchChunks measures repeated flushes below, near and above the reuse limit.
func BenchmarkSessionBatchChunks(b *testing.B) {
	payload := chunkPayload(16 << 10)
	for _, count := range []int{16, 224, 256} {
		b.Run(fmt.Sprintf("%d", count), func(b *testing.B) {
			chunks := make([][]byte, count)
			for i := range chunks {
				chunks[i] = chunkFrame(int32(i), payload)
			}
			session := &sessionConn{conn: streamnet.NewFramedConn(sessionBatchSink{})}
			flush := func() {
				for _, chunk := range chunks {
					if err := session.WritePacketRaw(chunk); err != nil {
						b.Fatal(err)
					}
				}
				if err := session.Flush(); err != nil {
					b.Fatal(err)
				}
			}
			flush()
			b.ReportAllocs()
			for b.Loop() {
				flush()
			}
		})
	}
}

// TestSessionBatchKeepsBoundedPrefix checks reuse across multi-packet overflow and a following small batch.
func TestSessionBatchKeepsBoundedPrefix(t *testing.T) {
	const limit = bridgecontract.SessionPackChunkBytes
	local, peer := newMemoryConnPair()
	defer local.Close()
	receiver := streamnet.NewFramedConn(peer)
	scratch := make([]byte, 0, limit)
	session := &sessionConn{conn: streamnet.NewFramedConn(local), pending: scratch}
	packet := bytes.Repeat([]byte{0x09}, limit/2)
	for _, count := range []int{3, 1} {
		want := []byte{bridgecontract.SessionKindBatch}
		for i := range count {
			packet[1] = byte(i)
			want = appendSessionBatchPacket(want, packet)
			if err := session.WritePacketRaw(packet); err != nil {
				t.Fatal(err)
			}
		}
		if err := session.Flush(); err != nil {
			t.Fatal(err)
		}
		got, err := receiver.ReadPacket()
		if err != nil || !bytes.Equal(got, want) {
			t.Fatalf("%d packets: got %d bytes, err=%v", count, len(got), err)
		}
		if cap(session.overflow) != 0 {
			t.Fatal("retained overflow storage")
		}
		if cap(session.pending) != limit || &session.pending[:1][0] != &scratch[:1][0] {
			t.Fatal("discarded bounded prefix after overflow")
		}
	}
}
