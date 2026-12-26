package main

import (
	"github.com/df-mc/dragonfly/server/cmd"
	"github.com/df-mc/dragonfly/server/entity"
	"github.com/df-mc/dragonfly/server/player"
	"github.com/df-mc/dragonfly/server/world"
	"github.com/go-gl/mathgl/mgl64"
)

// init registers fixtures that change the player's dimension or kill them, for lifecycle tests.
func init() {
	cmd.Register(cmd.New("fixture_nether", "Moves you to the Nether without a portal", nil, netherFixture{}))
	cmd.Register(cmd.New("fixture_kill", "Kills you with server damage", nil, killFixture{}))
}

type netherFixture struct{}

// Run moves the player onto the Nether's ground once the command has finished with them.
func (netherFixture) Run(src cmd.Source, o *cmd.Output, tx *world.Tx) {
	p, ok := src.(*player.Player)
	if !ok {
		o.Error("only players can change dimension")
		return
	}
	nether := tx.World().PortalDestination(world.Nether)
	if tx.World().Dimension() == world.Nether || nether.Dimension() != world.Nether {
		o.Error("the Nether is not reachable from here")
		return
	}
	moveToNether(tx, p, nether)
}

// moveToNether waits until the current transaction releases the player.
func moveToNether(tx *world.Tx, p *player.Player, nether *world.World) {
	handle := p.H()
	tx.Defer(func(tx *world.Tx) {
		e, ok := handle.Entity(tx)
		if !ok {
			return
		}
		tx.RemoveEntity(e)
		nether.Do(func(tx *world.Tx) {
			pos := mgl64.Vec3{0.5, float64(tx.HighestBlock(0, 0) + 1), 0.5}
			// The teleport makes the session drop movement the client sent from the old dimension,
			// which would otherwise count as a deadly fall through the Nether's floor.
			tx.AddEntityAt(handle, pos).(*player.Player).Teleport(pos)
		})
	})
}

type killFixture struct{}

// Run deals more damage than any player can survive.
func (killFixture) Run(src cmd.Source, o *cmd.Output, _ *world.Tx) {
	p, ok := src.(*player.Player)
	if !ok || p.Dead() || !p.GameMode().AllowsTakingDamage() {
		o.Error("only a living player in a damageable game mode can be killed")
		return
	}
	p.Hurt(1000, entity.VoidDamageSource{})
}
