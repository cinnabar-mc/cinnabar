use assets::facts::ParticleEffect;
use protocol::{ActorMetadataValue, SpawnParticleEffectEvent};
use protocol_ids::ActorDataKey;

use super::{
    ActorStore,
    dragon_particles::{next_unit, push_effect},
};

const SWIRL_DIRECTION: &str =
    r#"{"variable.direction.x":0.7,"variable.direction.y":0.7,"variable.direction.z":0.5}"#;

impl ActorStore {
    /// Emits world-space particles from the pose at this simulation tick.
    pub(super) fn advance_wither_particles(&mut self) {
        let Ok(dimension) = u8::try_from(self.dimension) else {
            return;
        };
        for runtime in &self.effect_members.withers {
            let Some(actor) = self.actors.get(runtime) else {
                continue;
            };
            if !actor.body_yaw.is_finite() || !actor.position.iter().all(|v| v.is_finite()) {
                continue;
            }
            let shield = actor_animation::wither_shield_powered(actor);
            let invulnerable = matches!(
                actor.metadata.get(&ActorDataKey::InvulnerableTicks.wire_value()),
                Some(ActorMetadataValue::Int(ticks)) if *ticks != 0
            );
            let mut seed = actor.runtime_id ^ u64::from(actor.status.age_ticks).rotate_left(32);
            let mut emit = |position, effect: ParticleEffect| {
                push_effect(
                    &mut self.notices.particle_effects,
                    self.latest_sequence,
                    self.dimension,
                    SpawnParticleEffectEvent {
                        dimension,
                        actor_unique_id: None,
                        position,
                        effect: effect.identifier().into(),
                        molang_variables: (effect == ParticleEffect::WitherBossInvulnerable)
                            .then(|| SWIRL_DIRECTION.into()),
                    },
                );
            };
            for head in heads(actor.position, actor.body_yaw) {
                emit(jitter(head, &mut seed), ParticleEffect::BasicSmokeParticle);
                if shield {
                    emit(
                        jitter(head, &mut seed),
                        ParticleEffect::WitherBossInvulnerable,
                    );
                }
                if invulnerable {
                    let [x, y, z] = gaussian(&mut seed);
                    let offset = x + y * 3.3 + z;
                    emit(
                        head.map(|v| v + offset),
                        ParticleEffect::WitherBossInvulnerable,
                    );
                }
            }
        }
    }
}

/// The central head is higher than the two heads that turn with the body.
fn heads([x, y, z]: [f32; 3], yaw: f32) -> [[f32; 3]; 3] {
    let (sin, cos) = yaw.to_radians().sin_cos();
    [
        [x, y + 3.0, z],
        [x + cos * 1.3, y + 2.2, z + sin * 1.3],
        [x - cos * 1.3, y + 2.2, z - sin * 1.3],
    ]
}

/// Applies independent scatter along the three world axes.
fn jitter(head: [f32; 3], seed: &mut u64) -> [f32; 3] {
    let offset = gaussian(seed);
    std::array::from_fn(|i| head[i] + 0.3 * offset[i])
}

/// Samples standard normals in pairs using the Box–Muller transform.
fn gaussian(seed: &mut u64) -> [f32; 3] {
    let mut pair = || {
        let radius = (-2.0 * (1.0 - next_unit(seed)).ln()).sqrt();
        let (sin, cos) = (std::f32::consts::TAU * next_unit(seed)).sin_cos();
        [radius * cos, radius * sin]
    };
    let [x, y] = pair();
    [x, y, pair()[0]]
}

#[cfg(test)]
#[path = "wither_particles_tests.rs"]
mod tests;
