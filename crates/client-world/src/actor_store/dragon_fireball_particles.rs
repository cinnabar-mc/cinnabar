//! Fixed-tick particle trail left by a dragon fireball.

use protocol::SpawnParticleEffectEvent;

use super::ActorStore;

const TRAIL_EFFECT: &str = assets::facts::ParticleEffect::DragonBreathTrail.identifier();
const TRAIL_HEIGHT: f32 = 0.5;

impl ActorStore {
    pub(super) fn advance_dragon_fireball_particles(&mut self) {
        let Ok(dimension) = u8::try_from(self.dimension) else {
            return;
        };
        for runtime in &self.effect_members.dragon_fireballs {
            let Some(actor) = self.actors.get(runtime) else {
                continue;
            };
            let mut position = actor.position;
            position[1] += TRAIL_HEIGHT;
            if !position.iter().all(|component| component.is_finite()) {
                continue;
            }
            super::dragon_particles::push_effect(
                &mut self.notices.particle_effects,
                self.latest_sequence,
                self.dimension,
                SpawnParticleEffectEvent {
                    dimension: dimension.into(),
                    actor_unique_id: None,
                    position,
                    effect: TRAIL_EFFECT.into(),
                    molang_variables: None,
                },
            );
        }
    }
}

#[cfg(test)]
#[path = "dragon_fireball_particles_tests.rs"]
mod tests;
