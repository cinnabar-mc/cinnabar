package proxy

import (
	"context"
	"errors"
	"net"
	"time"

	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

// Vanilla gives a server 90 s from the start of a join to accept the login, then 300 s to offer its
// resource packs. The first limit starts later here, once the transport is connected, and restarts
// at every answer, so it is never stricter.
const (
	loginAnswerLimit = 90 * time.Second
	packOfferLimit   = 300 * time.Second
)

var errLoginUnanswered = errors.New("proxy: server accepted the connection but stopped answering before the login finished")

// dialLogin dials network and logs in, failing with errLoginUnanswered when the server goes silent.
// The clock starts with the first login packet, so the transport connect and the player's answer to a
// trust prompt never count, and each call gets fresh limits. Every packet the dialer accepts restarts
// it, not only the login's own, until the server has offered its packs.
func dialLogin(ctx context.Context, dialer minecraft.Dialer, network minecraft.Network, address string) (*minecraft.Conn, error) {
	ctx, cancel := context.WithCancelCause(ctx)
	defer cancel(nil)
	expire := time.AfterFunc(loginAnswerLimit, func() { cancel(errLoginUnanswered) })
	defer expire.Stop()
	expire.Stop()
	dialer = withPacketObserver(dialer, minecraft.PacketObserver{
		PacketIDs: []uint32{packet.IDRequestNetworkSettings},
		Func:      func(packet.Header, []byte, net.Addr, net.Addr) { expire.Reset(loginAnswerLimit) },
	})
	accept, limit, offered := dialer.AcceptPacketHeader, loginAnswerLimit, false
	dialer.AcceptPacketHeader = func(header packet.Header) bool {
		if accept != nil && !accept(header) {
			return false
		}
		if offered {
			return true
		}
		switch header.PacketID {
		case packet.IDResourcePacksInfo, packet.IDStartGame:
			offered = true
			expire.Stop()
			return true
		case packet.IDPlayStatus:
			limit = packOfferLimit
		}
		expire.Reset(limit)
		return true
	}
	return dialer.DialContextNetwork(ctx, network, address)
}
