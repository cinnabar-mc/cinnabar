package main

import (
	"bytes"
	"encoding/binary"
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

// The wire witness includes the raw body after the varint, even for undecodable packets.
func TestParityTapV3(t *testing.T) {
	start := time.UnixMilli(1777777777777)
	now := start
	path := filepath.Join(t.TempDir(), "session.cnbrcap")
	tap, err := openParityTap(path, func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	server := &nethernet.Addr{NetworkID: "local", ConnectionID: 42}
	client := &nethernet.Addr{NetworkID: "remote", ConnectionID: 42}
	tap.observe(packet.Header{PacketID: packet.IDNetworkSettings}, nil, server, client)
	tap.peer = client
	tap.observe(packet.Header{PacketID: packet.IDLogin}, []byte("excluded"), client, server)
	tap.observe(packet.Header{PacketID: packet.IDText}, nil, &nethernet.Addr{NetworkID: "remote", ConnectionID: 43}, server)
	body := []byte{0x80, 0x00, 0xff}
	now = start.Add(2150 * time.Microsecond)
	tap.observe(packet.Header{PacketID: 321}, body, server, client)
	body[0] = 0
	now = start.Add(2190 * time.Microsecond)
	tap.observe(packet.Header{PacketID: 87}, body, client, server)
	tap.observe(packet.Header{PacketID: 88}, nil, client, server)
	if err := tap.close(); err != nil {
		t.Fatal(err)
	}
	if _, err := openParityTap(path, time.Now); !errors.Is(err, os.ErrExist) {
		t.Fatalf("reopening capture: %v", err)
	}
	got, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var want bytes.Buffer
	want.WriteString("CNBRCAP2")
	for _, value := range []any{
		uint16(3), int32(protocol.CurrentProtocol), uint64(start.UnixMilli()),
		byte(0), uint32(321), uint64(2150), uint32(11), uint64(1), []byte{0x80, 0x00, 0xff},
		byte(1), uint32(87), uint64(2190), uint32(11), uint64(2), []byte{0, 0, 0xff},
		byte(1), uint32(88), uint64(2190), uint32(8), uint64(3),
	} {
		if err := binary.Write(&want, binary.LittleEndian, value); err != nil {
			t.Fatal(err)
		}
	}
	if !bytes.Equal(got, want.Bytes()) {
		t.Fatalf("capture = %x, want %x", got, want.Bytes())
	}
}

// With the writer stalled, a gap keeps its place and the size marker always fits.
func TestParityTapBackpressure(t *testing.T) {
	server := &nethernet.Addr{NetworkID: "server"}
	client := &nethernet.Addr{NetworkID: "client"}
	tap := parityTap{
		now: func() time.Time { return time.Time{} }, peer: client,
		remaining: 3*25 + 17, queue: make(chan []byte, 3),
	}
	send := func() { tap.observe(packet.Header{PacketID: 20}, nil, server, client) }
	send()
	send()
	send()
	send()
	<-tap.queue
	<-tap.queue
	send()
	send()
	if len(tap.queue) != 2 {
		t.Fatalf("want gap and terminal marker, have %d records", len(tap.queue))
	}
	gap, end := <-tap.queue, <-tap.queue
	if gap[0] != 2 || binary.LittleEndian.Uint64(gap[17:]) != 2 || len(end) != 17 || end[0] != 3 {
		t.Fatalf("gap = %x, end = %x", gap, end)
	}
}
