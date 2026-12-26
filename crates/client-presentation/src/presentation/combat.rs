//! Combat overlays sampled before authored material and controller overrides.

use assets::facts::VanillaEntity;
use client_world::ActorSnapshot;
use protocol::ActorKind;
use render_api::{BEDROCK_112, CombatVisuals};
use render_model::pack_overlay_rgba8;

/// Returns the inherited overlay while the actor's accepted damage or death gate is active.
pub(crate) fn overlay(actor: &ActorSnapshot, profile: CombatVisuals) -> u32 {
    if !actor.hurt_overlay_active() {
        return 0;
    }
    if actor.status.dead
        && matches!(&actor.kind, ActorKind::Entity { identifier } if identifier.as_ref() == VanillaEntity::Wither.identifier())
    {
        let alpha = actor_animation::wither_death_overlay_alpha(actor.status.death_ticks());
        return if alpha > 0.0 {
            pack_overlay_rgba8([1.0, 1.0, 1.0, alpha])
        } else {
            0
        };
    }
    let color = match profile {
        CombatVisuals::Legacy112 => BEDROCK_112.hurt_overlay,
        CombatVisuals::Modern => [1.0, 0.0, 0.0, client_world::HURT_OVERLAY_ALPHA],
    };
    pack_overlay_rgba8(color)
}

#[cfg(test)]
pub(crate) mod tests;
