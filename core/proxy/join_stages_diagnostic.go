//go:build joinprofile

package proxy

import (
	"context"
	"crypto/ecdsa"
	"encoding/binary"
	"log/slog"
	"net"
	"sync"
	"sync/atomic"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/hashimthearab/rust-mcbe/core/internal/joinprofile"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

// withDiagnosticJoinStages observes each additional milestone once, for a join with a correlation ID,
// without retaining packet bodies. Once the player is initialized it records only server transfers, and
// each one: an unusable transfer may precede the one that reaches the client.
func withDiagnosticJoinStages(ctx context.Context, d minecraft.Dialer, logger *slog.Logger) minecraft.Dialer {
	if !joinprofile.Active(ctx) || !logger.Enabled(ctx, slog.LevelDebug) {
		return d
	}
	stages := map[uint32]string{
		packet.IDRequestNetworkSettings:      "network_settings_request",
		packet.IDPlayStatus:                  "play_status",
		packet.IDResourcePackDataInfo:        "pack_data_info",
		packet.IDResourcePackChunkData:       "first_pack_chunk",
		packet.IDItemRegistry:                "item_registry",
		packet.IDTransfer:                    "server_transfer",
		packet.IDRequestChunkRadius:          "chunk_radius_request",
		packet.IDChunkRadiusUpdated:          "chunk_radius_reply",
		packet.IDNetworkChunkPublisherUpdate: "first_publisher_update",
		packet.IDLevelChunk:                  "first_level_chunk",
		packet.IDSubChunkRequest:             "first_subchunk_request",
		packet.IDSubChunk:                    "first_subchunk",
		packet.IDSetLocalPlayerAsInitialised: "player_initialized",
	}
	ids := make([]uint32, 0, len(stages))
	for id := range stages {
		ids = append(ids, id)
	}
	started := time.Now()
	var mu sync.Mutex
	seen := make(map[string]bool)
	var done atomic.Bool
	return withPacketObserver(d, minecraft.PacketObserver{PacketIDs: ids, Func: func(h packet.Header, body []byte, _, _ net.Addr) {
		if done.Load() && h.PacketID != packet.IDTransfer {
			return
		}
		stage := stages[h.PacketID]
		if h.PacketID == packet.IDPlayStatus {
			if len(body) < 4 {
				return
			}
			switch int32(binary.BigEndian.Uint32(body[:4])) {
			case packet.PlayStatusLoginSuccess:
				stage = "login_success"
			case packet.PlayStatusPlayerSpawn:
				stage = "player_spawn"
			default:
				return
			}
		}
		mu.Lock()
		defer mu.Unlock()
		if done.Load() && h.PacketID != packet.IDTransfer {
			return
		}
		if !seen[stage] || done.Load() {
			seen[stage] = true
			if h.PacketID == packet.IDSetLocalPlayerAsInitialised {
				done.Store(true)
			}
			logger.Debug("join packet milestone", "stage", stage, "dial_elapsed_ms", float64(time.Since(started).Microseconds())/1000)
		}
	}})
}

// withDiagnosticDialStages marks the start of dialer's attempt on network and the steps of any
// NetherNet negotiation it runs. It observes through the network's logger, credentials and signaling
// only: replacing the WebRTC API could change what a join gathers.
func withDiagnosticDialStages(ctx context.Context, network minecraft.Network, dialer minecraft.Dialer) minecraft.Network {
	if !joinprofile.Active(ctx) {
		return network
	}
	joinprofile.Mark(ctx, "upstream_dial_started")
	switch network := network.(type) {
	case addressedServerNetwork:
		network.NetherNet.Dialer = withDiagnosticNegotiation(ctx, network.NetherNet.Dialer)
		if dialer.TokenSource == nil {
			return diagnosticSelection{withLoginClient(network, dialer)}
		}
		return network
	case minecraft.RakNet:
		if dialer.TokenSource == nil { // a signed-in dial is timed by its prepared transport
			return diagnosticRakNet{RakNet: network, selected: network}
		}
		return network
	case minecraft.NetherNetHTTP:
		network.NetherNet.Dialer = withDiagnosticNegotiation(ctx, network.NetherNet.Dialer)
		return network
	case localNetherNetNetwork:
		network.Dialer = withDiagnosticNegotiation(ctx, network.Dialer)
		return network
	case minecraft.NetherNet: // LAN discovery, which offers no way to see its offer or gathering start
		network.Dialer.Log = joinprofile.StageLogger(ctx, network.Dialer.Log, netherNetStages)
		return network
	case scopedNetherNetNetwork:
		network.logger = joinprofile.StageLogger(ctx, network.logger, netherNetStages)
		signal := network.signal
		network.signal = func(dialCtx context.Context, address string) (minecraft.SignalingConn, error) {
			signalingDone := joinprofile.Stage(ctx, "nethernet_signaling")
			conn, err := signal(dialCtx, address)
			signalingDone()
			if filtered, ok := conn.(stunOnlySignaling); ok {
				return &diagnosticSignaling{stunOnlySignaling: filtered, join: ctx}, err
			}
			return conn, err
		}
		return network
	}
	return network
}

// diagnosticSelection makes a signed-out Dialer select through addressedServerNetwork.Select, which
// marks the probe, and times the dial that follows. The Dialer otherwise finds the embedded network's
// own selection first.
type diagnosticSelection struct{ minecraft.Network }

func (s diagnosticSelection) Select(ctx context.Context, address string) (minecraft.Network, error) {
	addressed := s.Network.(addressedServerNetwork)
	selected, err := addressed.Select(ctx, address)
	if err != nil {
		return nil, err
	}
	if netherNet, ok := selected.(minecraft.NetherNetHTTP); ok {
		return diagnosticNetherNet{netherNet}, nil
	}
	return diagnosticRakNet{RakNet: addressed.RakNet, selected: selected}, nil
}

// diagnosticNetherNet times a signed-out Dialer's NetherNet dial. It embeds the concrete network, whose
// unexported methods tell the Dialer which server address to log in with.
type diagnosticNetherNet struct{ minecraft.NetherNetHTTP }

func (n diagnosticNetherNet) DialContextIdentity(ctx context.Context, address, token string, key *ecdsa.PrivateKey) (net.Conn, error) {
	defer joinprofile.Stage(ctx, "transport_dial")()
	return n.NetherNetHTTP.DialContextIdentity(ctx, address, token, key)
}

// diagnosticRakNet times a signed-out Dialer's dial on selected. The embedded RakNet keeps it
// recognizable to minecraft.IsRakNet.
type diagnosticRakNet struct {
	minecraft.RakNet
	selected minecraft.Network
}

func (n diagnosticRakNet) DialContext(ctx context.Context, address string) (net.Conn, error) {
	defer joinprofile.Stage(ctx, "transport_dial")()
	return n.selected.DialContext(ctx, address)
}

// withDiagnosticNegotiation marks the negotiation steps of an HTTP-signaled dialer, which bundles its
// candidates in the offer, so gathering starts once credentials arrive.
func withDiagnosticNegotiation(ctx context.Context, dialer nethernet.Dialer) nethernet.Dialer {
	dialer.Log = joinprofile.StageLogger(ctx, dialer.Log, netherNetStages)
	credentials := dialer.Credentials
	dialer.Credentials = func(ctx context.Context) (servers *nethernet.Credentials, err error) {
		if credentials != nil { // HTTP signaling has none of its own
			credentialsDone := joinprofile.Stage(ctx, "nethernet_credentials")
			servers, err = credentials(ctx)
			credentialsDone()
		}
		if err == nil {
			joinprofile.Mark(ctx, "nethernet_gathering_started")
		}
		return servers, err
	}
	return dialer
}

// diagnosticSignaling marks the offer and first candidate of one trickled negotiation.
type diagnosticSignaling struct {
	stunOnlySignaling
	join      context.Context // carries the join's correlation ID; candidate signals have their own context
	candidate sync.Once
}

// Signal sends signal unchanged; gathering starts once the offer is sent.
func (s *diagnosticSignaling) Signal(ctx context.Context, signal *nethernet.Signal) error {
	if signal.Type == nethernet.SignalTypeCandidate {
		s.candidate.Do(func() { joinprofile.Mark(s.join, "nethernet_first_candidate") })
	}
	err := s.stunOnlySignaling.Signal(ctx, signal)
	if err == nil && signal.Type == nethernet.SignalTypeOffer {
		joinprofile.Mark(s.join, "nethernet_offer_sent")
		joinprofile.Mark(s.join, "nethernet_gathering_started")
	}
	return err
}
