package main

import (
	"encoding/binary"
	"errors"
	"net"
	"os"
	"sync"
	"time"

	"github.com/df-mc/dragonfly/server"
	"github.com/df-mc/dragonfly/server/session"
	"github.com/df-mc/go-nethernet"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

// CNBRCAP2 v3 reserves space for a final size-limit marker, as in protocol::capture.
const (
	parityCaptureLimit = 512 << 20
	parityRecordHeader = 1 + 4 + 8 + 4
)

// parityTap serialises both directions of the first accepted session. Only the writer touches disk.
type parityTap struct {
	mu                sync.Mutex
	peer              *nethernet.Addr
	now               func() time.Time
	start             time.Time
	sequence, dropped uint64
	remaining         int
	queue             chan []byte
	done              chan error
}

// openParityTap creates a private file without clobbering a previous run.
func openParityTap(path string, now func() time.Time) (*parityTap, error) {
	f, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0600)
	if err != nil {
		return nil, err
	}
	start := now()
	header := binary.LittleEndian.AppendUint16([]byte("CNBRCAP2"), 3)
	header = binary.LittleEndian.AppendUint32(header, protocol.CurrentProtocol)
	header = binary.LittleEndian.AppendUint64(header, uint64(start.UnixMilli()))
	if _, err := f.Write(header); err != nil {
		return nil, errors.Join(err, f.Close())
	}
	t := &parityTap{
		now: now, start: start, remaining: parityCaptureLimit - len(header),
		queue: make(chan []byte, 1024), done: make(chan error, 1),
	}
	go func() {
		var writeErr error
		for record := range t.queue {
			if writeErr == nil {
				_, writeErr = f.Write(record)
			}
		}
		t.done <- errors.Join(writeErr, f.Close())
	}()
	return t, nil
}

// close drains admitted packets and records any trailing gap.
func (t *parityTap) close() error {
	t.mu.Lock()
	t.peer = nil
	if t.dropped > 0 {
		t.queue <- t.gap(uint64(t.now().Sub(t.start).Microseconds()))
	}
	close(t.queue)
	t.mu.Unlock()
	return <-t.done
}

// parityHeader starts a record whose length includes any sequence prefix.
func parityHeader(kind byte, id uint32, elapsed uint64, size int) []byte {
	data := make([]byte, 0, parityRecordHeader+size)
	data = append(data, kind)
	data = binary.LittleEndian.AppendUint32(data, id)
	data = binary.LittleEndian.AppendUint64(data, elapsed)
	return binary.LittleEndian.AppendUint32(data, uint32(size))
}

// gap accounts for a full writer queue before the next retained packet.
func (t *parityTap) gap(elapsed uint64) []byte {
	return binary.LittleEndian.AppendUint64(parityHeader(2, 0, elapsed, 8), t.dropped)
}

// observe copies the temporary payload before PacketFunc returns. Either direction can arrive first.
func (t *parityTap) observe(header packet.Header, payload []byte, src, dst net.Addr) {
	switch header.PacketID {
	case packet.IDLogin, packet.IDSubClientLogin, packet.IDServerToClientHandshake, packet.IDResourcePacksInfo:
		return
	}
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.peer == nil {
		return
	}
	from, to := src.(*nethernet.Addr), dst.(*nethernet.Addr)
	kind := byte(0)
	if from.ConnectionID != t.peer.ConnectionID {
		return
	}
	if from.NetworkID == t.peer.NetworkID {
		kind = 1
	} else if to.NetworkID != t.peer.NetworkID {
		return
	}
	t.sequence++
	elapsed := uint64(t.now().Sub(t.start).Microseconds())
	// Reserve one queue slot for a terminal marker even if the disk stalls.
	if t.dropped > 0 {
		if len(t.queue) >= cap(t.queue)-1 {
			t.dropped++
			return
		}
		gap := t.gap(elapsed)
		t.queue <- gap
		t.remaining -= len(gap)
		t.dropped = 0
	}
	size := parityRecordHeader + 8 + len(payload)
	if t.remaining < size+parityRecordHeader {
		t.queue <- parityHeader(3, 0, elapsed, 0)
		t.peer = nil
		t.dropped = 0
		return
	}
	if len(t.queue) >= cap(t.queue)-1 {
		t.dropped++
		return
	}
	record := parityHeader(kind, header.PacketID, elapsed, 8+len(payload))
	record = binary.LittleEndian.AppendUint64(record, t.sequence)
	t.queue <- append(record, payload...)
	t.remaining -= size
}

// listener keeps the local NetherNet identity and pack stack while installing the pre-decode hook.
func (t *parityTap) listener(uc server.UserConfig) func(server.Config) (server.Listener, error) {
	return func(conf server.Config) (server.Listener, error) {
		identity, err := minecraft.NetherNetServerIdentity(uc.Network.NetherNet.KeyFile)
		if err != nil {
			return nil, err
		}
		network := minecraft.NetherNet{Log: conf.Log, ListenConfig: nethernet.ListenConfig{
			AllowAnonymous: conf.AuthDisabled, IssueServerIdentity: identity,
		}}
		listener, err := (minecraft.ListenConfig{
			MaximumPlayers: conf.MaxPlayers, StatusProvider: conf.StatusProvider,
			AuthenticationDisabled: conf.AuthDisabled, Allow: conf.Allower.Allow,
			ResourcePacks: conf.Resources, TexturePacksRequired: conf.ResourcesRequired,
			Compression: conf.Compression, PacketFunc: t.observe,
		}).ListenNetwork(network, uc.Network.Address)
		if err != nil {
			return nil, err
		}
		return &parityListener{Listener: listener, tap: t}, nil
	}
}

type parityListener struct {
	*minecraft.Listener
	tap *parityTap
}

// Accept starts observation after login and pack negotiation, before Dragonfly sends startup.
func (l *parityListener) Accept() (session.Conn, error) {
	c, err := l.Listener.Accept()
	if err != nil {
		return nil, err
	}
	l.tap.mu.Lock()
	if l.tap.peer == nil && l.tap.sequence == 0 {
		l.tap.peer = c.RemoteAddr().(*nethernet.Addr)
	}
	l.tap.mu.Unlock()
	return parityConn{c.(*minecraft.Conn)}, nil
}

// Disconnect passes Gophertunnel its original connection.
func (l *parityListener) Disconnect(c session.Conn, reason string) error {
	return l.Listener.Disconnect(c.(parityConn).Conn, reason)
}

type parityConn struct{ *minecraft.Conn }

// ClientCacheEnabled keeps terrain self-contained for offline replay.
func (parityConn) ClientCacheEnabled() bool { return false }
