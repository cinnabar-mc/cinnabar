package main

import (
	"archive/zip"
	"bytes"
	"embed"
	"errors"
	"io/fs"
	"log/slog"

	"github.com/df-mc/dragonfly/server"
	"github.com/df-mc/dragonfly/server/block"
	"github.com/df-mc/dragonfly/server/block/cube"
	"github.com/df-mc/dragonfly/server/entity"
	"github.com/df-mc/dragonfly/server/player"
	"github.com/df-mc/dragonfly/server/session"
	"github.com/df-mc/dragonfly/server/world"
	"github.com/df-mc/dragonfly/server/world/chunk"
	"github.com/go-gl/mathgl/mgl32"
	"github.com/go-gl/mathgl/mgl64"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
	"github.com/sandertv/gophertunnel/minecraft/resource"
)

//go:embed fixtures/fog_reset/pack
var fogPackFiles embed.FS

var fogSpawn = cube.Pos{0, 71, 0}
var fogCamera = mgl32.Vec3{0.5, 72.5, 1}

// configureFogReset offers the same required pack and geometry in both dimensions.
func configureFogReset(conf *server.Config) error {
	root, err := fs.Sub(fogPackFiles, "fixtures/fog_reset/pack")
	if err != nil {
		return err
	}
	var archive bytes.Buffer
	writer := zip.NewWriter(&archive)
	if err := writer.AddFS(root); err != nil {
		return err
	}
	if err := writer.Close(); err != nil {
		return err
	}
	pack, err := resource.ReadBytes(archive.Bytes())
	if err != nil {
		return err
	}
	conf.Resources = append([]*resource.Pack{pack}, conf.Resources...)
	conf.ResourcesRequired = true
	conf.RandomTickSpeed = -1
	blocks := conf.Blocks
	if blocks == nil {
		blocks = world.DefaultBlockRegistry
	}
	conf.Generator = func(world.Dimension) world.Generator {
		return fogResetScene{blocks: blocks}
	}
	return nil
}

type fogResetScene struct{ blocks world.BlockRegistry }

// DefaultSpawn puts the player on the pad just behind the camera.
func (fogResetScene) DefaultSpawn(world.Dimension) cube.Pos { return fogSpawn }

// GenerateChunk separates the three panels in angle so none hides another.
func (s fogResetScene) GenerateChunk(pos world.ChunkPos, c *chunk.Chunk) {
	put := func(x, y, z int, b world.Block) {
		if x>>4 == int(pos[0]) && z>>4 == int(pos[1]) {
			c.SetBlock(uint8(x&15), int16(y), uint8(z&15), 0, s.blocks.BlockRuntimeID(b))
		}
	}
	for x := -2; x <= 2; x++ {
		for z := -2; z <= 2; z++ {
			put(x, fogSpawn.Y()-1, z, block.Stone{})
		}
	}
	for _, panel := range []struct{ depth, centre, halfWidth, halfHeight int }{
		{4, -2, 0, 1}, {16, 0, 2, 4}, {32, 16, 4, 8},
	} {
		for x := panel.centre - panel.halfWidth; x <= panel.centre+panel.halfWidth; x++ {
			for y := -panel.halfHeight; y <= panel.halfHeight; y++ {
				put(x, int(fogCamera.Y())+y, int(fogCamera.Z())+panel.depth, block.Glowstone{})
			}
		}
	}
}

// HandleRespawn keeps the respawn observation independent of a second dimension change.
func (h *localPlayerHandler) HandleRespawn(p *player.Player, pos *mgl64.Vec3, w **world.World) {
	if h.fog != nil {
		*pos, *w = fogSpawn.Vec3Middle(), p.Tx().World()
	}
}

type fogResetFixture struct {
	log   *slog.Logger
	stage string
	wait  int
}

const (
	fogHoldInputs = 60
	fogRed        = "test:red"
)

// tick runs on the player's world owner after each handled input. Transitions wait for the client.
func (f *fogResetFixture) tick(p *player.Player, conn session.Conn, ack int32) error {
	if p.Dead() || f.stage == "reapplied" {
		return nil
	}
	if f.wait > 0 {
		f.wait--
	}
	if f.wait > 0 {
		return nil
	}
	var err error
	switch f.stage {
	case "":
		p.SetImmobile()
		p.Teleport(fogSpawn.Vec3Middle())
		p.EnableInstantRespawn()
		err = setFogCamera(conn)
		f.stage = "baseline"
	case "baseline":
		err = conn.WritePacket(&packet.PlayerFog{Stack: []string{fogRed}})
		f.stage = "red"
	case "red":
		tx := p.Tx()
		moveToNether(tx, p, tx.World().PortalDestination(world.Nether))
		f.stage = "changing"
		return nil
	case "changing":
		if ack != protocol.PlayerActionDimensionChangeDone || p.Tx().Dimension() != world.Nether {
			return nil
		}
		err = setFogCamera(conn)
		f.stage = "nether"
	case "nether":
		p.Hurt(1000, entity.VoidDamageSource{})
		if !p.Dead() {
			return errors.New("fog_reset: player survived fixture damage")
		}
		f.stage = "dead"
		return nil
	case "dead":
		if ack != protocol.PlayerActionRespawn {
			return nil
		}
		err = setFogCamera(conn)
		f.stage = "respawned"
	case "respawned":
		err = conn.WritePacket(&packet.PlayerFog{})
		f.stage = "cleared"
	case "cleared":
		err = conn.WritePacket(&packet.PlayerFog{Stack: []string{fogRed}})
		f.stage = "reapplied"
	}
	if err != nil {
		return err
	}
	f.log.Info("fog_reset", "checkpoint", f.stage)
	f.wait = fogHoldInputs
	return nil
}

// setFogCamera restores the fixed pose without touching the fog stack.
func setFogCamera(conn session.Conn) error {
	return conn.WritePacketImmediate(
		&packet.CameraPresets{Presets: []protocol.CameraPreset{{Name: "test:fixed", Parent: "minecraft:free"}}},
		&packet.CameraInstruction{Set: protocol.Option(protocol.CameraInstructionSet{
			Position: protocol.Option(fogCamera), Rotation: protocol.Option(mgl32.Vec2{}),
		})},
	)
}
