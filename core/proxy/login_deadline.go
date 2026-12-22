package proxy

import (
	"context"
	"errors"
	"maps"
	"net"
	"slices"
	"sync"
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

// loginStepLimits is how long the server may stay silent after each login packet; zero means the
// server has offered its packs, after which a join has no limit.
var loginStepLimits = map[uint32]time.Duration{
	packet.IDRequestNetworkSettings:  loginAnswerLimit,
	packet.IDNetworkSettings:         loginAnswerLimit,
	packet.IDServerToClientHandshake: loginAnswerLimit,
	packet.IDPlayStatus:              packOfferLimit,
	packet.IDResourcePacksInfo:       0,
	packet.IDStartGame:               0,
}

// dialLogin dials network and logs in, failing with errLoginUnanswered when the server goes silent.
// The clock starts with the first login packet, so the transport connect and the player's answer to a
// trust prompt never count, and each call gets fresh limits.
func dialLogin(ctx context.Context, dialer minecraft.Dialer, network minecraft.Network, address string) (*minecraft.Conn, error) {
	ctx, cancel := context.WithCancelCause(ctx)
	defer cancel(nil)
	expire := time.AfterFunc(loginAnswerLimit, func() { cancel(errLoginUnanswered) })
	defer expire.Stop()
	expire.Stop()
	var mu sync.Mutex
	offered := false
	dialer = withPacketObserver(dialer, minecraft.PacketObserver{
		PacketIDs: slices.Collect(maps.Keys(loginStepLimits)),
		Func: func(header packet.Header, _ []byte, _, _ net.Addr) {
			if header.SenderSubClient != 0 || header.TargetSubClient != 0 {
				return
			}
			mu.Lock()
			defer mu.Unlock()
			limit := loginStepLimits[header.PacketID]
			offered = offered || limit == 0
			if offered {
				expire.Stop()
			} else {
				expire.Reset(limit)
			}
		},
	})
	return dialer.DialContextNetwork(ctx, network, address)
}
