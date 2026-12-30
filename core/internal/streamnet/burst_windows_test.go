//go:build windows

package streamnet

import (
	"bytes"
	"encoding/binary"
	"errors"
	"io"
	"net"
	"testing"
	"time"
)

// sessionTCPPair connects a client to the Windows session listener with production socket tuning.
func sessionTCPPair(t testing.TB, listener net.Listener) (*FramedConn, *net.TCPConn) {
	t.Helper()
	peer, err := net.Dial("tcp", listener.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	local, err := listener.Accept()
	if err != nil {
		peer.Close()
		t.Fatal(err)
	}
	deadline := time.Now().Add(time.Minute)
	if err := local.SetDeadline(deadline); err != nil {
		t.Fatal(err)
	}
	if err := peer.SetDeadline(deadline); err != nil {
		t.Fatal(err)
	}
	return NewFramedConn(local), peer.(*net.TCPConn)
}

// runFrameBurst checks that each frame remains independently readable in send order.
func runFrameBurst(t testing.TB, sender, receiver *FramedConn, frames [][]byte) {
	t.Helper()
	done := make(chan error, 1)
	go func() {
		for _, frame := range frames {
			if _, err := sender.Write(frame); err != nil {
				done <- err
				return
			}
		}
		done <- nil
	}()
	for i, want := range frames {
		got, err := receiver.ReadPacket()
		if err != nil || !bytes.Equal(got, want) {
			t.Fatalf("frame %d: got %d bytes, err=%v", i, len(got), err)
		}
	}
	if err := <-done; err != nil {
		t.Fatal(err)
	}
}

// burstFrames supplies distinct payloads so reordering cannot pass unnoticed.
func burstFrames() [][]byte {
	frames := make([][]byte, 64)
	for i := range frames {
		frames[i] = bytes.Repeat([]byte{byte(i)}, 128)
	}
	return frames
}

func TestWindowsFrameBurst(t *testing.T) {
	listener, err := ListenSession(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	sender, peer := sessionTCPPair(t, listener)
	defer sender.Close()
	defer peer.Close()
	receiver := NewFramedConn(peer)
	if n, err := sender.WriteParts([]byte("prefix"), []byte("tail")); err != nil || n != len("prefixtail") {
		t.Fatalf("split write = %d, %v", n, err)
	}
	if got, err := receiver.ReadPacket(); err != nil || string(got) != "prefixtail" {
		t.Fatalf("split frame = %q, %v", got, err)
	}
	runFrameBurst(t, sender, receiver, burstFrames())
}

func BenchmarkWindowsFrameBurst(b *testing.B) {
	listener, err := ListenSession(b.TempDir())
	if err != nil {
		b.Fatal(err)
	}
	defer listener.Close()
	sender, peer := sessionTCPPair(b, listener)
	defer sender.Close()
	defer peer.Close()
	receiver := NewFramedConn(peer)
	frames := burstFrames()
	b.SetBytes(int64(len(frames) * len(frames[0])))
	for b.Loop() {
		runFrameBurst(b, sender, receiver, frames)
	}
}

// dropDuringFrame reads only the header before resetting a backpressured socket.
func dropDuringFrame(t testing.TB, listener net.Listener, payload []byte) {
	t.Helper()
	sender, peer := sessionTCPPair(t, listener)
	defer sender.Close()
	defer peer.Close()
	if err := peer.SetReadBuffer(4096); err != nil {
		t.Fatal(err)
	}
	if err := peer.SetLinger(0); err != nil {
		t.Fatal(err)
	}
	done := make(chan error, 1)
	go func() {
		// Winsock may accept a complete frame before reporting the reset.
		for {
			if _, err := sender.Write(payload); err != nil {
				done <- err
				return
			}
		}
	}()
	var header [4]byte
	if _, err := io.ReadFull(peer, header[:]); err != nil {
		t.Fatal(err)
	}
	if int(binary.BigEndian.Uint32(header[:])) != len(payload) {
		t.Fatal("wrong frame length")
	}
	if err := peer.Close(); err != nil {
		t.Fatal(err)
	}
	if err := <-done; !errors.Is(err, net.ErrClosed) {
		t.Fatalf("write after peer reset: %v", err)
	}
}

func TestWindowsSlowReaderDrop(t *testing.T) {
	listener, err := ListenSession(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	dropDuringFrame(t, listener, make([]byte, 2*localSocketBufferBytes))
}

// BenchmarkWindowsSlowReaderDrop includes reconnect and teardown for each peer.
func BenchmarkWindowsSlowReaderDrop(b *testing.B) {
	listener, err := ListenSession(b.TempDir())
	if err != nil {
		b.Fatal(err)
	}
	defer listener.Close()
	payload := make([]byte, 2*localSocketBufferBytes)
	for b.Loop() {
		dropDuringFrame(b, listener, payload)
	}
}

func BenchmarkWindowsLargeFrame(b *testing.B) {
	listener, err := ListenSession(b.TempDir())
	if err != nil {
		b.Fatal(err)
	}
	defer listener.Close()
	sender, peer := sessionTCPPair(b, listener)
	defer sender.Close()
	defer peer.Close()
	frames := [][]byte{make([]byte, localSocketBufferBytes)}
	receiver := NewFramedConn(peer)
	b.SetBytes(int64(len(frames[0])))
	for b.Loop() {
		runFrameBurst(b, sender, receiver, frames)
	}
}
