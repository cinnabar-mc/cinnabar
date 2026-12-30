//! Fixed-tick dragon death effects, independent of animation evaluation cadence.

use protocol::{ParticleEvent, SpawnParticleEffectEvent};

use super::ActorStore;

pub(super) const DRAGON_DEATH_TICKS: u16 = 200;
const FINAL_EXPLOSION_START: u16 = 180;
const DYING_EXPLOSION: &str = assets::facts::ParticleEffect::DragonDyingExplosion.identifier();
const DEATH_EXPLOSION: &str =
    assets::facts::ParticleEffect::DragonDeathExplosionEmitter.identifier();
/// Upward displacement applied by each active death-effect tick.
pub(super) const DEATH_LIFT_PER_TICK: f32 = 0.1;

impl ActorStore {
    pub(super) fn advance_dragon_particles(&mut self) {
        self.advance_cloud_particles();
        self.advance_dragon_fireball_particles();
        let dimension = u8::try_from(self.dimension).ok();
        for runtime in &self.effect_members.dragons {
            let Some(actor) = self.actors.get_mut(runtime) else {
                continue;
            };
            if !actor.status.dead || actor.status.boss_death_time >= DRAGON_DEATH_TICKS {
                continue;
            }
            actor.status.boss_death_time += 1;
            let mut seed = actor.runtime_id ^ u64::from(actor.status.age_ticks).rotate_left(32);
            if actor.status.boss_death_time >= FINAL_EXPLOSION_START
                && let Some(dimension) = dimension
            {
                let offset = death_offset(&mut seed);
                let position = std::array::from_fn(|axis| actor.position[axis] + offset[axis]);
                push_effect(
                    &mut self.notices.particle_effects,
                    self.latest_sequence,
                    self.dimension,
                    SpawnParticleEffectEvent {
                        dimension: dimension.into(),
                        actor_unique_id: None,
                        position,
                        effect: DEATH_EXPLOSION.into(),
                        molang_variables: None,
                    },
                );
            }
            actor.status.native_velocity = [0.0; 3];
            actor.translate_native_height(DEATH_LIFT_PER_TICK);
            self.effect_members.collidable.update(actor);
            let Some(dimension) = dimension else {
                continue;
            };
            let offset = death_offset(&mut seed);
            let position = std::array::from_fn(|axis| actor.position[axis] + offset[axis]);
            push_effect(
                &mut self.notices.particle_effects,
                self.latest_sequence,
                self.dimension,
                SpawnParticleEffectEvent {
                    dimension: dimension.into(),
                    actor_unique_id: None,
                    position,
                    effect: DYING_EXPLOSION.into(),
                    molang_variables: None,
                },
            );
        }
    }

    pub(crate) fn take_particle_queue(&mut self) -> crate::ParticleQueue {
        std::mem::take(&mut self.notices.particle_effects)
    }

    #[cfg(test)]
    pub(crate) fn take_particle_effects(&mut self) -> Vec<crate::CommittedParticleEvent> {
        self.notices.particle_effects.drain().collect()
    }
}

pub(super) fn push_effect(
    queue: &mut crate::ParticleQueue,
    sequence: u64,
    dimension: i32,
    effect: SpawnParticleEffectEvent,
) {
    queue.push(crate::CommittedParticleEvent {
        sequence,
        dimension,
        event: ParticleEvent::Spawn(effect),
        actor_origin: None,
    });
}

/// The JSON members of an RGBA `variable.color`, without the enclosing braces.
pub(super) fn color_members(rgba: [u8; 4]) -> String {
    let [red, green, blue, alpha] = rgba.map(|byte| f32::from(byte) / f32::from(u8::MAX));
    format!(
        "\"variable.color.r\":{red},\"variable.color.g\":{green},\"variable.color.b\":{blue},\"variable.color.a\":{alpha}"
    )
}

/// Advances a visual-only seed and returns a uniform value in `0.0..1.0`.
pub(super) fn next_unit(seed: &mut u64) -> f32 {
    *seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *seed;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^= value >> 31;
    (value >> 40) as f32 / (1u32 << 24) as f32
}

fn death_offset(seed: &mut u64) -> [f32; 3] {
    let mut next = || next_unit(seed) - 0.5;
    [next() * 8.0, next() * 4.0 + 2.0, next() * 8.0]
}

#[cfg(test)]
#[path = "dragon_particles_tests.rs"]
mod tests;
