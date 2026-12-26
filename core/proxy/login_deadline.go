package proxy

import (
	"context"
	"errors"
	"net"
	"sync"
	"time"

	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

// Vanilla gives a server 90 s from the start of a join to accept the login, then 300 s to offer its
// resource packs. Here the first limit starts once the transport is connected, and answers restart both.
// No vanilla limit was found after the offer; 300 s of silence ends the join there too, so it cannot hang.
const (
	loginAnswerLimit = 90 * time.Second
	joinAnswerLimit  = 300 * time.Second
)

var errLoginUnanswered = errors.New("proxy: server accepted the connection but stopped answering before the login finished")

// loginDeadline expires a login once the server has been silent for limit.
type loginDeadline struct {
	mu     sync.Mutex // pack progress arrives on other goroutines than packets
	expire *time.Timer
	limit  time.Duration
	done   bool // StartGame arrived or the dial returned
}

// answered restarts the silence, which may last at least limit from now on. A limit never shrinks.
func (deadline *loginDeadline) answered(limit time.Duration) {
	deadline.mu.Lock()
	defer deadline.mu.Unlock()
	if !deadline.done {
		deadline.limit = max(deadline.limit, limit)
		deadline.expire.Reset(deadline.limit)
	}
}

// finish stops the deadline for good.
func (deadline *loginDeadline) finish() {
	deadline.mu.Lock()
	defer deadline.mu.Unlock()
	deadline.done = true
	deadline.expire.Stop()
}

// dialLogin dials network and logs in, failing with errLoginUnanswered when the server goes silent.
// The clock starts with the first login packet, so the transport connect and the player's answer to a
// trust prompt never count, and each call gets fresh limits. Until StartGame, every packet the dialer
// accepts and every step of a pack download restarts it, including bytes of a download by URL.
func dialLogin(ctx context.Context, dialer minecraft.Dialer, network minecraft.Network, address string) (*minecraft.Conn, error) {
	ctx, cancel := context.WithCancelCause(ctx)
	defer cancel(nil)
	deadline := &loginDeadline{expire: time.AfterFunc(loginAnswerLimit, func() { cancel(errLoginUnanswered) })}
	deadline.expire.Stop()
	defer deadline.finish()
	dialer = withPacketObserver(dialer, minecraft.PacketObserver{
		PacketIDs: []uint32{packet.IDRequestNetworkSettings},
		Func:      func(packet.Header, []byte, net.Addr, net.Addr) { deadline.answered(loginAnswerLimit) },
	})
	accept, progress := dialer.AcceptPacketHeader, dialer.ResourcePackProgress
	dialer.AcceptPacketHeader = func(header packet.Header) bool {
		if accept != nil && !accept(header) {
			return false
		}
		switch header.PacketID {
		case packet.IDStartGame:
			deadline.finish()
		case packet.IDPlayStatus, packet.IDResourcePacksInfo:
			deadline.answered(joinAnswerLimit)
		default:
			deadline.answered(loginAnswerLimit)
		}
		return true
	}
	dialer.ResourcePackProgress = func(event minecraft.ResourcePackEvent) {
		deadline.answered(joinAnswerLimit)
		if progress != nil {
			progress(event)
		}
	}
	return dialer.DialContextNetwork(ctx, network, address)
}
