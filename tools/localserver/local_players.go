package main

import (
	"sync"

	"github.com/df-mc/dragonfly/server"
	"github.com/df-mc/dragonfly/server/entity"
	"github.com/df-mc/dragonfly/server/player"
	"github.com/df-mc/dragonfly/server/world"
	"github.com/go-gl/mathgl/mgl64"
	"github.com/google/uuid"

	"github.com/cinnabar-mc/cinnabar/tools/localserver/experience"
)

// localExperienceHost receives session changes and entity observations from the local player.
type localExperienceHost interface {
	TeleportPlayer(*player.Player, experience.Position) bool
	PlayerDisconnected(*player.Player)
	EntityInteraction(*player.Player, world.Entity, bool)
}

// localPlayerHandler owns temporary flight controls and clears Experience focus on quit.
// Its movement handler accepts client positions, including large flight deltas.
type localPlayerHandler struct {
	player.NopHandler
	host   localExperienceHost
	flight flySpeedState
	fog    *fogResetFixture
}

// HandleItemUseOnEntity forwards accepted entity interactions to the installed runtime.
func (h *localPlayerHandler) HandleItemUseOnEntity(ctx *player.Context, e world.Entity) {
	if h.host != nil {
		h.host.EntityInteraction(ctx.Player(), e, false)
	}
}

// HandleTeleport applies authoritative teleports through the host's session fence.
func (h *localPlayerHandler) HandleTeleport(ctx *player.Context, pos mgl64.Vec3) {
	if h.host != nil && h.host.TeleportPlayer(ctx.Player(), experience.Position{X: pos.X(), Y: pos.Y(), Z: pos.Z()}) {
		ctx.Cancel()
	}
}

// HandleAttackEntity observes attacks while keeping their sound local to other viewers
// and preventing target dummy knockback.
func (h *localPlayerHandler) HandleAttackEntity(ctx *player.Context, e world.Entity, force, height *float64, _ *bool) {
	if h.host != nil {
		h.host.EntityInteraction(ctx.Player(), e, true)
	}
	markAttacker(ctx.Tx, ctx.Player().Addr())
	if isTargetDummy(e) {
		*force, *height = 0, 0
	}
}

// HandlePunchAir keeps the attacker's own missed-swing sound from being sent back to it.
func (h *localPlayerHandler) HandlePunchAir(ctx *player.Context) {
	markAttacker(ctx.Tx, ctx.Player().Addr())
}

// HandleHeal cancels natural health regeneration from a full food bar while
// leaving healing effects and other sources intact.
func (h *localPlayerHandler) HandleHeal(ctx *player.Context, _ *float64, src world.HealingSource) {
	if _, ok := src.(entity.FoodHealingSource); ok {
		ctx.Cancel()
	}
}

// HandleQuit forgets this player's focus when the server hosts Experiences.
func (h *localPlayerHandler) HandleQuit(p *player.Player) {
	if h.host != nil {
		h.host.PlayerDisconnected(p)
	}
}

// localPlayerProvider keeps saved modes unchanged and records players joining
// without saved data so the server can apply the entry-mode rules.
// This loopback server only hosts the local player and overlapping reconnects.
type localPlayerProvider struct {
	player.Provider
	mode  world.GameMode
	mu    sync.Mutex
	fresh map[uuid.UUID]struct{}
}

// Load preserves the saved game mode and records whether player data was missing.
func (p *localPlayerProvider) Load(id uuid.UUID, lookup func(world.Dimension) *world.World) (player.Config, *world.World, error) {
	data, w, err := p.Provider.Load(id, lookup)
	p.mu.Lock()
	if err != nil {
		p.fresh[id] = struct{}{}
	} else {
		delete(p.fresh, id)
	}
	p.mu.Unlock()
	return data, w, err
}

// applyEntryMode gives operators the launcher's mode, non-operators survival on
// their first join, and keeps returning non-operators' saved mode.
func (p *localPlayerProvider) applyEntryMode(pl *player.Player) {
	first := p.takeFresh(pl.UUID())
	switch {
	case serverOps.Has(pl.Name()):
		if pl.GameMode() != p.mode {
			pl.SetGameMode(p.mode)
		}
	case first && pl.GameMode() != world.GameModeSurvival:
		pl.SetGameMode(world.GameModeSurvival)
	}
}

// takeFresh reports whether id had no saved data and clears the record.
func (p *localPlayerProvider) takeFresh(id uuid.UUID) bool {
	p.mu.Lock()
	defer p.mu.Unlock()
	_, ok := p.fresh[id]
	delete(p.fresh, id)
	return ok
}

// configureLocalPlayers applies the entry-mode rules to accepted players.
// Nil storage stays unset so Dragonfly can install its no-op provider.
func (s settings) configureLocalPlayers(conf *server.Config) *localPlayerProvider {
	if conf.PlayerProvider == nil {
		return nil
	}
	mode, _ := s.worldGameMode()
	provider := &localPlayerProvider{
		Provider: conf.PlayerProvider,
		mode:     mode,
		fresh:    make(map[uuid.UUID]struct{}),
	}
	conf.PlayerProvider = provider
	return provider
}
