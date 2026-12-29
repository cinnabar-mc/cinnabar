//! Explicit emission from native cached manual emitters.

use super::{Emitter, MAX_MANUAL_PARTICLES, Outputs, Rate};

impl Emitter {
    /// Adds particles at this independent origin without moving earlier world-space particles.
    /// Vanilla biome-tinted particles keep one emitter per colour and calls its manual emission method for every origin.
    pub(crate) fn emit_cached_manual(
        &mut self,
        position: [f32; 3],
        output: &mut Outputs,
        live_budget: usize,
    ) {
        let def = std::sync::Arc::clone(&self.def);
        let Rate::Manual { max } = &def.emitter.rate else {
            return;
        };
        let capacity = self.eval(max).clamp(0.0, MAX_MANUAL_PARTICLES) as usize;
        let room = capacity.saturating_sub(self.particles.len());
        self.pos = position;
        self.manual_pending = 0;
        if room > 0 && output.thinning.keep(1) > 0 && live_budget > 0 {
            self.spawn_particle(output);
        }
    }
}
