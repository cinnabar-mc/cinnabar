package main

import (
	"log/slog"
	"net"
	"testing"

	"github.com/df-mc/dragonfly/server/entity"
	"github.com/df-mc/dragonfly/server/player"
	"github.com/df-mc/dragonfly/server/player/skin"
	"github.com/df-mc/dragonfly/server/session"
	"github.com/df-mc/dragonfly/server/world"
	"github.com/go-gl/mathgl/mgl32"
	"github.com/go-gl/mathgl/mgl64"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

func TestKillFixtureOnlyKillsDamageablePlayers(t *testing.T) {
	for mode, dies := range map[world.GameMode]bool{world.GameModeSurvival: true, world.GameModeCreative: false} {
		withPlayer(t, mode, func(tx *world.Tx, p *player.Player) {
			runCommand(t, tx, p, "fixture_kill", "")
			if p.Dead() != dies {
				t.Fatalf("dead = %t in %T, want %t", p.Dead(), mode, dies)
			}
		})
	}
}

// TestNetherFixtureMovesThePlayer checks that the player leaves one world and enters the other.
func TestNetherFixtureMovesThePlayer(t *testing.T) {
	overworld, nether, handle := enterNether(t, nil)
	for w, want := range map[*world.World]bool{overworld: false, nether: true} {
		task := w.Do(func(tx *world.Tx) {
			if _, present := handle.Entity(tx); present != want {
				t.Errorf("present in dimension %v = %t, want %t", w.Dimension(), present, want)
			}
		})
		if err := task.Err(); err != nil {
			t.Fatal(err)
		}
	}
}

// TestNetherFixtureIgnoresOverworldMovement delivers an input the client sent before it heard of
// the move.
func TestNetherFixtureIgnoresOverworldMovement(t *testing.T) {
	world.DefaultBlockRegistry.Finalize() // a new session encodes items by block ID
	s := session.Config{
		Log:        slog.New(slog.DiscardHandler),
		HandleStop: func(*world.Tx, session.Controllable) {},
	}.New(discardConn{})
	_, nether, handle := enterNether(t, s)
	task := nether.Do(func(tx *world.Tx) {
		e, ok := handle.Entity(tx)
		if !ok {
			t.Error("the player did not reach the Nether")
			return
		}
		p := e.(*player.Player)
		// The session never spawned, so it must close without a world.
		defer s.Close(nil, p)
		arrival := p.Position()
		input := flightInput(mgl32.Vec2{}, 0)
		input.Position = mgl32.Vec3{3, -58, 3}
		if err := (session.PlayerAuthInputHandler{}).Handle(input, s, tx, p); err != nil {
			t.Error(err)
		}
		if p.Position() != arrival || p.Dead() {
			t.Errorf("position = %v, dead = %t after an overworld input; want %v, alive", p.Position(), p.Dead(), arrival)
		}
	})
	if err := task.Err(); err != nil {
		t.Fatal(err)
	}
}

// enterNether runs the fixture on a survival player, attached to s unless it is nil, and returns
// both worlds and the player.
func enterNether(t *testing.T, s *session.Session) (overworld, nether *world.World, handle *world.EntityHandle) {
	t.Helper()
	nether = world.Config{Synchronous: true, Dim: world.Nether, Entities: entity.DefaultRegistry}.New()
	overworld = world.Config{
		Synchronous:       true,
		Entities:          entity.DefaultRegistry,
		PortalDestination: func(world.Dimension) *world.World { return nether },
	}.New()
	t.Cleanup(func() { _, _ = overworld.Close(), nether.Close() })
	handle = world.EntitySpawnOpts{Position: mgl64.Vec3{0, 10, 0}}.New(player.Type, player.Config{Name: "tester", GameMode: world.GameModeSurvival, Session: s})
	if s != nil {
		s.SetHandle(handle, skin.Skin{})
	}
	task := overworld.Do(func(tx *world.Tx) {
		runCommand(t, tx, tx.AddEntity(handle).(*player.Player), "fixture_nether", "")
	})
	if err := task.Err(); err != nil {
		t.Fatal(err)
	}
	return overworld, nether, handle
}

// discardConn is a client that never sends and drops what it receives.
type discardConn struct{ session.Conn }

func (discardConn) IdentityData() login.IdentityData            { return login.IdentityData{} }
func (discardConn) RemoteAddr() net.Addr                        { return &net.TCPAddr{} }
func (discardConn) ChunkRadius() int                            { return 1 }
func (discardConn) WritePacket(packet.Packet) error             { return nil }
func (discardConn) WritePacketImmediate(...packet.Packet) error { return nil }
func (discardConn) Close() error                                { return nil }
