//! Combat overlays sampled before authored material and controller overrides.

use client_world::ActorSnapshot;
use render_api::{BEDROCK_112, CombatVisuals};
use render_model::pack_overlay_rgba8;

/// Returns the actor's inherited combat overlay before controller and material styling.
pub(crate) fn overlay(actor: &ActorSnapshot, profile: CombatVisuals) -> u32 {
    if actor.entity_fact.is_wither() {
        let alpha = if actor.status.dead {
            actor_animation::wither_death_overlay_alpha(actor.status.death_ticks())
        } else {
            actor_animation::wither_spawn_overlay_alpha(actor, u64::from(actor.status.age_ticks))
        };
        if alpha > 0.0 {
            return pack_overlay_rgba8([1.0, 1.0, 1.0, alpha]);
        }
        if actor.status.dead {
            return 0;
        }
    }
    if !actor.hurt_overlay_active() {
        return 0;
    }
    let color = match profile {
        CombatVisuals::Legacy112 => BEDROCK_112.hurt_overlay,
        CombatVisuals::Modern => [1.0, 0.0, 0.0, client_world::HURT_OVERLAY_ALPHA],
    };
    pack_overlay_rgba8(color)
}

#[cfg(test)]
pub(crate) mod tests;
