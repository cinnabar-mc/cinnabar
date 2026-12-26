package main

import (
	"bytes"
	"encoding/json"
	"image/color"
	"image/png"
	"io"
	"log/slog"
	"slices"
	"testing"

	"github.com/df-mc/dragonfly/server"
	"github.com/df-mc/dragonfly/server/block"
	"github.com/df-mc/dragonfly/server/block/cube"
	"github.com/df-mc/dragonfly/server/entity"
	"github.com/df-mc/dragonfly/server/player"
	"github.com/df-mc/dragonfly/server/player/skin"
	"github.com/df-mc/dragonfly/server/session"
	"github.com/df-mc/dragonfly/server/world"
	"github.com/go-gl/mathgl/mgl32"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

func TestFogResetPackAndSettings(t *testing.T) {
	args := []string{"-dir", "world", "-addr", "127.0.0.1:0", "-fog-reset", "-parity-capture", "first.cnbrcap"}
	cfg, err := parseSettings(args, io.Discard)
	if err != nil || !cfg.fogReset || cfg.parityCapture != "first.cnbrcap" {
		t.Fatalf("fixture options: %+v, %v", cfg, err)
	}
	if uc := cfg.userConfig(); uc.Players.SaveData || uc.World.SaveData {
		t.Fatal("persistent state leaks across runs")
	}
	for _, flag := range []string{"-terrain-fixture", "-opaque-overdraw", "-block-gallery", "-game-mode=creative"} {
		if _, err := parseSettings(append(args, flag), io.Discard); err == nil {
			t.Fatalf("accepted %s", flag)
		}
	}
	var conf server.Config
	if err := configureFogReset(&conf); err != nil {
		t.Fatal(err)
	}
	if !conf.ResourcesRequired || len(conf.Resources) != 1 {
		t.Fatal("fixture pack must be required")
	}
	pack := conf.Resources[0]
	data, err := pack.ReadFile("fogs/red.json")
	if err != nil {
		t.Fatal(err)
	}
	var fog struct {
		Settings struct {
			Description struct{ Identifier string }
			Distance    struct {
				Air map[string]any
			}
		} `json:"minecraft:fog_settings"`
	}
	if err := json.Unmarshal(data, &fog); err != nil {
		t.Fatal(err)
	}
	air := fog.Settings.Distance.Air
	if fog.Settings.Description.Identifier != "test:red" || air["fog_start"] != -2.0 || air["fog_end"] != 24.0 || air["fog_color"] != "#ff0000" || air["render_distance_type"] != "fixed" {
		t.Fatalf("unexpected air fog: %s", data)
	}
	for name, grey := range map[string]uint8{"glowstone": 192, "stone": 96} {
		data, err := pack.ReadFile("textures/blocks/" + name + ".png")
		if err != nil {
			t.Fatal(err)
		}
		img, err := png.Decode(bytes.NewReader(data))
		if err != nil {
			t.Fatal(err)
		}
		for y := range img.Bounds().Dy() {
			for x := range img.Bounds().Dx() {
				if color.NRGBAModel.Convert(img.At(x, y)) != (color.NRGBA{R: grey, G: grey, B: grey, A: 255}) {
					t.Fatalf("%s has a different colour at %d,%d", name, x, y)
				}
			}
		}
	}
}

type fogTestConn struct {
	discardConn
	sent []packet.Packet
}

// WritePacket records fixture traffic separately from the session's own packets.
func (c *fogTestConn) WritePacket(pk packet.Packet) error {
	c.sent = append(c.sent, pk)
	return nil
}

// WritePacketImmediate retains camera packets in send order.
func (c *fogTestConn) WritePacketImmediate(pks ...packet.Packet) error {
	c.sent = append(c.sent, pks...)
	return nil
}

// The Nether and respawn probes must observe the original stack without another PlayerFog.
func TestFogResetLifecycle(t *testing.T) {
	world.DefaultBlockRegistry.Finalize()
	var conf server.Config
	if err := configureFogReset(&conf); err != nil {
		t.Fatal(err)
	}
	worlds := map[world.Dimension]*world.World{}
	for _, dim := range []world.Dimension{world.Overworld, world.Nether} {
		w := world.Config{
			Synchronous: true, Dim: dim, Entities: entity.DefaultRegistry, Generator: conf.Generator(dim),
			PortalDestination: func(world.Dimension) *world.World {
				if dim == world.Nether {
					return worlds[world.Overworld]
				}
				return worlds[world.Nether]
			},
		}.New()
		worlds[dim] = w
		t.Cleanup(func() { _ = w.Close() })
		if err := w.Do(func(tx *world.Tx) {
			for _, pos := range []cube.Pos{{-2, 72, 5}, {0, 72, 17}, {16, 72, 33}} {
				if _, ok := tx.Block(pos).(block.Glowstone); !ok {
					t.Errorf("missing panel in %v at %v", dim, pos)
				}
			}
		}).Err(); err != nil {
			t.Fatal(err)
		}
	}
	s := session.Config{Log: slog.New(slog.DiscardHandler), HandleStop: func(*world.Tx, session.Controllable) {}}.New(discardConn{})
	handle := world.EntitySpawnOpts{Position: fogSpawn.Vec3Middle()}.New(player.Type, player.Config{Name: "tester", GameMode: world.GameModeSurvival, Session: s})
	s.SetHandle(handle, skin.Skin{})
	f := &fogResetFixture{log: slog.New(slog.DiscardHandler)}
	c := &fogTestConn{}
	ticks := func(p *player.Player, count int, ack int32) {
		t.Helper()
		for range count {
			if err := f.tick(p, c, ack); err != nil {
				t.Fatal(err)
			}
			ack = 0
		}
	}
	if err := worlds[world.Overworld].Do(func(tx *world.Tx) {
		p := tx.AddEntity(handle).(*player.Player)
		p.Handle(&localPlayerHandler{fog: f})
		ticks(p, 1+2*fogHoldInputs, 0)
	}).Err(); err != nil {
		t.Fatal(err)
	}
	withPlayer := func(run func(*player.Player)) {
		t.Helper()
		if err := worlds[world.Nether].Do(func(tx *world.Tx) {
			e, ok := handle.Entity(tx)
			if !ok {
				t.Fatal("player missing from Nether")
			}
			run(e.(*player.Player))
		}).Err(); err != nil {
			t.Fatal(err)
		}
	}
	withPlayer(func(p *player.Player) {
		ticks(p, 2*fogHoldInputs, 0)
		if p.Dead() || len(c.sent) != 3 {
			t.Fatal("advanced before dimension acknowledgement")
		}
		ticks(p, 1+fogHoldInputs, protocol.PlayerActionDimensionChangeDone)
		if !p.Dead() {
			t.Fatal("fixture did not kill the player")
		}
		ticks(p, 2*fogHoldInputs, 0)
		if len(c.sent) != 5 {
			t.Fatal("advanced before respawn")
		}
		p.Respawn()
	})
	withPlayer(func(p *player.Player) {
		defer s.Close(nil, p)
		if p.Dead() || p.Position() != fogSpawn.Vec3Middle() {
			t.Fatalf("respawn at %v, dead %v", p.Position(), p.Dead())
		}
		ticks(p, 2*fogHoldInputs, 0)
		if len(c.sent) != 5 {
			t.Fatal("advanced before respawn acknowledgement")
		}
		ticks(p, 1+3*fogHoldInputs, protocol.PlayerActionRespawn)
	})
	var events []string
	for _, pk := range c.sent {
		switch v := pk.(type) {
		case *packet.CameraInstruction:
			set, ok := v.Set.Value()
			pos, hasPos := set.Position.Value()
			rot, hasRot := set.Rotation.Value()
			if !ok || !hasPos || !hasRot || pos != (mgl32.Vec3{0.5, 72.5, 1}) || rot != (mgl32.Vec2{}) {
				t.Fatal("camera moved")
			}
			events = append(events, "camera")
		case *packet.PlayerFog:
			if len(v.Stack) == 0 {
				events = append(events, "clear")
			} else {
				events = append(events, v.Stack...)
			}
		}
	}
	if !slices.Equal(events, []string{"camera", "test:red", "camera", "camera", "clear", "test:red"}) {
		t.Fatalf("events = %v", events)
	}
}
