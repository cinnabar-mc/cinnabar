//! Incremental totals for retained entries and the shorter lifetime of atlas owners.

use std::{collections::HashMap, sync::Arc};

use crate::{atlas::ParticleAtlas, def::EffectDef, emitter::Emitter};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct EffectCounts {
    pub(super) emitters: usize,
    pub(super) particles: usize,
}

#[derive(Default)]
pub(super) struct Bookkeeping {
    effects: HashMap<Box<str>, EffectCounts>,
    live_particles: usize,
    tick_emitters: usize,
    bound: usize,
    attached: usize,
    /// Each indexed emitter keeps its definition alive until removal, even across reloads.
    tinted: HashMap<(usize, [u8; 4]), u64>,
}

impl Bookkeeping {
    /// A replacement definition with the same name needs its own emitter.
    pub(super) fn tinted(&self, def: &Arc<EffectDef>, color: [u8; 4]) -> Option<u64> {
        self.tinted.get(&(Arc::as_ptr(def).addr(), color)).copied()
    }

    /// A stopped emitter may still drain after another starts with the same color.
    pub(super) fn bind_tinted(&mut self, emitter: &mut Emitter, color: [u8; 4]) {
        emitter.biome_tinted_key = Some(color);
        self.tinted
            .insert((Arc::as_ptr(&emitter.def).addr(), color), emitter.id);
    }

    /// Returns retained table entries and live particles, keyed by identifier across replacements.
    pub(super) fn effect(&self, identifier: &str) -> EffectCounts {
        self.effects.get(identifier).copied().unwrap_or_default()
    }

    /// Returns the total without walking the emitter table.
    pub(super) fn live_particles(&self) -> usize {
        self.live_particles
    }

    /// Returns the number of retained client actor-tick emitters.
    pub(super) fn tick_emitters(&self) -> usize {
        self.tick_emitters
    }

    /// Bindings stay fixed for an emitter's lifetime, including stopped local-space trails.
    pub(super) fn has_bound(&self) -> bool {
        self.bound != 0
    }

    /// Whether any retained controller attachment may need a fresh actor pose.
    pub(super) fn has_attachments(&self) -> bool {
        self.attached != 0
    }

    /// Admits one table entry and its current atlas ownership.
    pub(super) fn insert(&mut self, emitter: &Emitter, atlas: &mut ParticleAtlas) {
        let particles = emitter.particles.len();
        if let Some(counts) = self.effects.get_mut(emitter.def.identifier.as_ref()) {
            counts.emitters += 1;
            counts.particles += particles;
        } else {
            self.effects.insert(
                emitter.def.identifier.clone(),
                EffectCounts {
                    emitters: 1,
                    particles,
                },
            );
        }
        self.live_particles += particles;
        self.tick_emitters += usize::from(emitter.tick_source.is_some());
        self.bound += usize::from(emitter.bound.is_some());
        self.attached += usize::from(emitter.actor_attachment.is_some());
        if protects_placement(emitter) {
            atlas.retain_placement(emitter.texture);
        }
    }

    /// Removes one table entry, releasing a pin only if it still owns one.
    pub(super) fn remove(&mut self, emitter: &Emitter, atlas: &mut ParticleAtlas) {
        if let Some(color) = emitter.biome_tinted_key {
            let key = (Arc::as_ptr(&emitter.def).addr(), color);
            if self.tinted.get(&key) == Some(&emitter.id) {
                self.tinted.remove(&key);
            }
        }
        let identifier = emitter.def.identifier.as_ref();
        let counts = self
            .effects
            .get_mut(identifier)
            .expect("emitter is counted");
        counts.emitters -= 1;
        counts.particles -= emitter.particles.len();
        self.live_particles -= emitter.particles.len();
        self.tick_emitters -= usize::from(emitter.tick_source.is_some());
        self.bound -= usize::from(emitter.bound.is_some());
        self.attached -= usize::from(emitter.actor_attachment.is_some());
        if counts.emitters == 0 {
            self.effects.remove(identifier);
        }
        if protects_placement(emitter) {
            atlas.release_placement(emitter.texture);
        }
    }

    /// Mutates one entry's lifetime or particles and applies its count and pin transition once.
    /// The operation must preserve the entry's definition and texture placement.
    pub(super) fn edit(
        &mut self,
        emitter: &mut Emitter,
        atlas: &mut ParticleAtlas,
        operation: impl FnOnce(&mut Emitter),
    ) {
        let before = emitter.particles.len();
        let protected = protects_placement(emitter);
        operation(emitter);
        let after = emitter.particles.len();
        if before != after {
            let counts = self
                .effects
                .get_mut(emitter.def.identifier.as_ref())
                .expect("emitter is counted");
            counts.particles = counts.particles - before + after;
            self.live_particles = self.live_particles - before + after;
        }
        match (protected, protects_placement(emitter)) {
            (true, false) => atlas.release_placement(emitter.texture),
            (false, true) => atlas.retain_placement(emitter.texture),
            _ => {}
        }
    }

    /// Clears the accounting and pins while leaving reusable atlas pixels intact.
    pub(super) fn clear(&mut self, atlas: &mut ParticleAtlas) {
        self.effects.clear();
        self.tinted.clear();
        self.live_particles = 0;
        self.tick_emitters = 0;
        self.bound = 0;
        self.attached = 0;
        atlas.clear_placements();
    }
}

/// A stopped emitter keeps its pixels until its final particle leaves.
fn protects_placement(emitter: &Emitter) -> bool {
    !emitter.done || !emitter.particles.is_empty()
}

#[cfg(test)]
mod tests;
