package main

import (
	"testing"

	"github.com/df-mc/dragonfly/server/entity"
	"github.com/df-mc/dragonfly/server/player"
	"github.com/df-mc/dragonfly/server/world"
	"github.com/go-gl/mathgl/mgl64"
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
	nether := world.Config{Synchronous: true, Dim: world.Nether, Entities: entity.DefaultRegistry}.New()
	overworld := world.Config{
		Synchronous:       true,
		Entities:          entity.DefaultRegistry,
		PortalDestination: func(world.Dimension) *world.World { return nether },
	}.New()
	t.Cleanup(func() { _, _ = overworld.Close(), nether.Close() })
	handle := world.EntitySpawnOpts{Position: mgl64.Vec3{0, 10, 0}}.New(player.Type, player.Config{Name: "tester", GameMode: world.GameModeSurvival})
	task := overworld.Do(func(tx *world.Tx) {
		runCommand(t, tx, tx.AddEntity(handle).(*player.Player), "fixture_nether", "")
	})
	if err := task.Err(); err != nil {
		t.Fatal(err)
	}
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
