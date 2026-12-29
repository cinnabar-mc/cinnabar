//! Native effect/colour cached manual emission for falling foliage.

use super::{MAX_LIVE_PARTICLES, ParticleSystem};
use crate::{
    def::Rate,
    emitter::{Outputs, SpawnRequest},
};

impl ParticleSystem {
    /// Emits one biome-tinted particle at a block center. Vanilla 26.50 caches
    /// the emitter by effect name and colour compared as RGBA8, then requests
    /// one particle at each origin. The pack, not this route, controls its motion.
    pub fn spawn_biome_tinted(
        &mut self,
        effect: &str,
        block: [i32; 3],
        color: [f32; 4],
    ) -> Option<u64> {
        if color.iter().any(|component| !component.is_finite()) {
            self.dropped_spawns += 1;
            return None;
        }
        // Final manual emission adds .5 to each BlockPos component before the pack's shape.
        let position = block.map(|component| component as f32 + 0.5);
        let color = color.map(|component| component.clamp(0.0, 1.0));
        let key = color.map(|component| (component * 255.0) as u8);
        let request = |count| SpawnRequest {
            effect: effect.to_owned(),
            position,
            variables: ["color.r", "color.g", "color.b", "color.a"]
                .into_iter()
                .zip(color)
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
            manual_count: Some(count),
            ..SpawnRequest::default()
        };
        let Some(def) = self.resolve(effect).cloned() else {
            return self.spawn(&request(0));
        };
        // Existing parametric/kill-plane evaluation is emitter-relative even
        // for world-space particles. Keep unsupported custom overrides separate
        // so later block origins cannot move or retest earlier particles.
        if !matches!(def.emitter.rate, Rate::Manual { .. })
            || def.emitter.local_position
            || def.particle.parametric.is_some()
            || def.particle.kill_plane.is_some()
        {
            return self.spawn(&request(1));
        }
        let distance_sq: f32 = (0..3)
            .map(|axis| (position[axis] - self.camera[axis]).powi(2))
            .sum();
        if distance_sq > super::MAX_SPAWN_DISTANCE.powi(2) {
            self.dropped_spawns += 1;
            return None;
        }
        let cached = self
            .bookkeeping
            .tinted(&def, key)
            .and_then(|id| self.emitter_index(id))
            .filter(|&index| !self.emitters[index].done);
        let index = if let Some(index) = cached {
            index
        } else {
            self.spawn(&request(0))?;
            let index = self.emitters.len() - 1;
            self.bookkeeping.bind_tinted(&mut self.emitters[index], key);
            index
        };
        let live_budget = MAX_LIVE_PARTICLES.saturating_sub(self.live_particles());
        let emitter = &mut self.emitters[index];
        let id = emitter.id;
        let mut output = Outputs {
            thinning: self.thinning,
            ..Outputs::default()
        };
        self.bookkeeping.edit(emitter, &mut self.atlas, |emitter| {
            emitter.emit_cached_manual(position, &mut output, live_budget);
        });
        self.thinning = output.thinning;
        self.accept_outputs(output);
        Some(id)
    }
}

#[cfg(test)]
mod tests;
