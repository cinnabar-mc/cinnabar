use std::collections::VecDeque;

use assets::facts::ParticleEffect;
use protocol::{ParticleEvent, SpawnParticleEffectEvent};

use super::{ActorStore, dragon_particles::next_unit};
use crate::particle_queue::MAX_PENDING_ACTOR_EFFECTS;

const SWIRL_DIRECTION: &str =
    r#"{"variable.direction.x":0.7,"variable.direction.y":0.7,"variable.direction.z":0.5}"#;

impl ActorStore {
    /// Emits world-space particles from the pose at this simulation tick.
    pub(super) fn advance_wither_particles(&mut self) {
        let mut effects = VecDeque::new();
        for runtime in &self.effect_members.withers {
            let Some(actor) = self.actors.get(runtime) else {
                continue;
            };
            let yaw = self.animation.tick_body_yaw(*runtime).unwrap_or(actor.yaw);
            if !actor.body_yaw.is_finite()
                || !yaw.is_finite()
                || !actor.position.iter().all(|v| v.is_finite())
            {
                continue;
            }
            let shield = actor_animation::wither_shield_powered(actor);
            let invulnerable = actor_animation::wither_invulnerable_ticks(actor) != 0.0;
            let mut seed = actor.runtime_id ^ u64::from(actor.status.age_ticks).rotate_left(32);
            let lifetime = self.lifetime_for(actor);
            let mut emit = |exact: [f64; 3], effect: ParticleEffect| {
                let position = exact.map(|value| value as f32);
                if position.iter().all(|value| value.is_finite()) {
                    if effects.len() == MAX_PENDING_ACTOR_EFFECTS {
                        effects.pop_front();
                    }
                    effects.push_back(crate::CommittedParticleEvent {
                        sequence: self.latest_sequence,
                        dimension: self.dimension,
                        actor_origin: Some(crate::ActorParticleOrigin {
                            actor: lifetime,
                            position_remainder: std::array::from_fn(|axis| {
                                (exact[axis] - f64::from(position[axis])) as f32
                            }),
                        }),
                        event: ParticleEvent::Spawn(SpawnParticleEffectEvent {
                            dimension: self.dimension,
                            actor_unique_id: None,
                            position,
                            effect: effect.identifier().into(),
                            molang_variables: (effect == ParticleEffect::WitherBossInvulnerable)
                                .then(|| SWIRL_DIRECTION.into()),
                        }),
                    });
                }
            };
            for head in heads(actor.position, yaw, actor.render_scale()) {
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
                        head.map(|v| v + f64::from(offset)),
                        ParticleEffect::WitherBossInvulnerable,
                    );
                }
            }
        }
        self.notices
            .particle_effects
            .push_actor_tick(effects.into());
    }
}

/// The central head is higher than the two heads that turn with the body.
fn heads(position: [f32; 3], yaw: f32, scale: f32) -> [[f64; 3]; 3] {
    let [x, y, z] = position.map(f64::from);
    let (sin, cos) = yaw.to_radians().sin_cos();
    let dx = f64::from(cos * 1.3 * scale);
    let dz = f64::from(sin * 1.3 * scale);
    let side_y = y + f64::from(2.2 * scale);
    [
        [x, y + f64::from(3.0 * scale), z],
        [x + dx, side_y, z + dz],
        [x - dx, side_y, z - dz],
    ]
}

/// Applies independent scatter along the three world axes.
fn jitter(head: [f64; 3], seed: &mut u64) -> [f64; 3] {
    let offset = gaussian(seed);
    std::array::from_fn(|i| head[i] + f64::from(0.3 * offset[i]))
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
