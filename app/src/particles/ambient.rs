//! Fixed-tick ambient block animation triggers.
//! Other blocks' ambient animation and unclassified native materials remain unsupported.

use std::{
    collections::HashMap,
    sync::{Arc, Weak},
    time::Duration,
};
use web_time::Instant;

use assets::{
    BLOCK_VISUAL_VARIANT_SEASONAL_LEAF,
    facts::{ParticleEffect, presentation::AmbientBlock},
};
use chunk_pipeline::WorldStream;
use particles::{
    ParticleSystem, ParticleView,
    ambient::{
        AmbientRandom, CANDLE_FLAME_EFFECT, CANDLE_SMOKE_EFFECT, ENDER_CHEST_EFFECT,
        FIRE_SMOKE_EFFECT, LEAF_CHANCE_DENOMINATOR, LEAF_EFFECT, Sampler, material_allows_leaf,
    },
};

use super::world_adapter::StreamParticleWorld;
use {
    client_interaction::movement::PhysicsCollisionRegistries,
    gameplay::movement::MAX_LOCAL_PHYSICS_TICKS_PER_FRAME,
};

mod candle;
mod color;
mod diagnostics;
mod ender_chest;
mod fire;
mod portal;

#[derive(Clone, Copy)]
struct AmbientKind {
    block: AmbientBlock,
    leaf: Option<ParticleEffect>,
    seasonal_leaf: bool,
}

impl AmbientKind {
    /// Unknown visuals cannot emit even when the registry names a species-specific effect.
    fn new(block: AmbientBlock, leaf: Option<ParticleEffect>, variant: Option<u32>) -> Self {
        Self {
            block,
            leaf: variant.and(leaf),
            seasonal_leaf: variant.is_some_and(|v| v & BLOCK_VISUAL_VARIANT_SEASONAL_LEAF != 0),
        }
    }

    /// Species-specific effects take precedence over the shared seasonal effect.
    fn leaf_effect(self) -> Option<&'static str> {
        self.leaf
            .map(|effect| effect.identifier())
            .or(self.seasonal_leaf.then_some(LEAF_EFFECT))
    }
}

#[derive(Default)]
pub(super) struct AmbientParticles {
    sampler: Sampler,
    random: AmbientRandom,
    accumulated_nanos: u128,
    diagnostics: diagnostics::Diagnostics,
    /// What each sampled runtime id is to the ambient callbacks, in `kinds_mode`'s ids;
    /// the session's palette is fixed, so it is looked up once instead of on every sample.
    kinds: HashMap<u32, AmbientKind>,
    kinds_mode: Option<assets::NetworkIdMode>,
    kinds_assets: Weak<assets::RuntimeAssets>,
}

impl AmbientParticles {
    pub(super) fn reset(&mut self) {
        self.sampler = Sampler::default();
        self.accumulated_nanos = 0;
        self.kinds.clear();
        self.kinds_mode = None;
        self.kinds_assets = Weak::new();
        self.diagnostics = diagnostics::Diagnostics::default();
    }

    /// Vanilla runs ambient block particles once per
    /// world tick, not once per rendered frame. This clock must not depend on
    /// movement packet admission. Reuse the world tick duration and app catch-up bound.
    pub(super) fn drive(
        &mut self,
        elapsed: Duration,
        view: &ParticleView,
        stream: &WorldStream,
        world: &StreamParticleWorld<'_>,
        collisions: &PhysicsCollisionRegistries,
        system: &mut ParticleSystem,
    ) {
        let due = self.due_ticks(elapsed);
        self.diagnostics.enabled = bevy::log::tracing::enabled!(
            target: "cinnabar::ambient_leaves",
            bevy::log::Level::DEBUG
        );
        if due == 0 {
            self.diagnostics.idle(elapsed);
            return;
        }
        let leaf_effect_present = ParticleEffect::ALL.iter().any(|effect| {
            assets::facts::presentation::is_leaf_particle(*effect)
                && system.has_effect(effect.identifier())
        });
        let fire_effect_present = system.has_effect(FIRE_SMOKE_EFFECT);
        let candle_effect_present =
            system.has_effect(CANDLE_FLAME_EFFECT) || system.has_effect(CANDLE_SMOKE_EFFECT);
        let effect_present = leaf_effect_present
            || fire_effect_present
            || candle_effect_present
            || system.has_effect(ENDER_CHEST_EFFECT)
            || portal::effects_present(system);
        let view_valid = valid_view(view);
        if !effect_present || !view_valid {
            self.report(elapsed, due, leaf_effect_present, view_valid, system);
            return;
        }
        let mode = stream.network_id_mode();
        self.bind_kinds(mode, stream.runtime_assets());
        let position = view.position.map(|component| component as f32);
        let mut lookup = world.ambient_lookup();
        for _ in 0..due {
            let started = Instant::now();
            let plan = self.sampler.plan(position, view.forward);
            for index in 0..plan.sample_count {
                let Some(block) = plan.sample(index, &mut self.random) else {
                    continue;
                };
                if self.diagnostics.enabled {
                    self.diagnostics.samples += 1;
                }
                // One lookup serves every callback; unloaded or out-of-range blocks have none.
                let Some(runtime_id) = lookup(block) else {
                    continue;
                };
                let kind = *self.kinds.entry(runtime_id).or_insert_with(|| {
                    let facts = collisions.block_facts(mode, runtime_id);
                    let variant = stream
                        .runtime_assets()
                        .resolve_known(mode, runtime_id)
                        .map(|visual| visual.variant());
                    AmbientKind::new(facts.ambient, facts.leaf_particle, variant)
                });
                if fire_effect_present && kind.block == AmbientBlock::Fire {
                    self.try_fire(block, stream, world, collisions, system);
                }
                if leaf_effect_present {
                    self.try_leaf(block, runtime_id, kind, stream, world, system);
                }
                // Legacy block callbacks use only the nearest sample cohort.
                if kind.block == AmbientBlock::Portal && index < particles::ambient::MIN_SAMPLES {
                    self.try_portal(block, runtime_id, stream, system);
                }
                if candle_effect_present
                    && kind.block == AmbientBlock::Candle
                    && index < particles::ambient::MIN_SAMPLES
                {
                    self.try_candle(block, runtime_id, stream, system);
                }
                // Native consumes the rolls even when the pack lacks the effect.
                if kind.block == AmbientBlock::EnderChest && index < particles::ambient::MIN_SAMPLES
                {
                    self.try_ender_chest(block, system);
                }
            }
            self.sampler.finish(position, started.elapsed());
        }
        self.report(elapsed, due, leaf_effect_present, view_valid, system);
    }

    /// A pack reload can change the seasonal bit without changing network IDs.
    fn bind_kinds(&mut self, mode: assets::NetworkIdMode, assets: &Arc<assets::RuntimeAssets>) {
        if self.kinds_mode != Some(mode)
            || !std::ptr::eq(self.kinds_assets.as_ptr(), Arc::as_ptr(assets))
        {
            self.kinds.clear();
            self.kinds_mode = Some(mode);
            self.kinds_assets = Arc::downgrade(assets);
        }
    }

    fn report(
        &mut self,
        elapsed: Duration,
        due: usize,
        effect_present: bool,
        view_valid: bool,
        system: &ParticleSystem,
    ) {
        self.diagnostics.report(
            elapsed,
            due,
            [effect_present, view_valid],
            self.sampler.sample_count,
            system,
        );
    }

    fn due_ticks(&mut self, elapsed: Duration) -> usize {
        self.accumulated_nanos = self.accumulated_nanos.saturating_add(elapsed.as_nanos());
        let tick_nanos = simulation_clock::TICK_DURATION.as_nanos();
        let elapsed_ticks = self.accumulated_nanos / tick_nanos;
        self.accumulated_nanos %= tick_nanos;
        elapsed_ticks.min(MAX_LOCAL_PHYSICS_TICKS_PER_FRAME as u128) as usize
    }

    fn try_leaf(
        &mut self,
        block: [i32; 3],
        runtime_id: u32,
        kind: AmbientKind,
        stream: &WorldStream,
        world: &StreamParticleWorld<'_>,
        system: &mut ParticleSystem,
    ) {
        let mode = stream.network_id_mode();
        let Some(effect) = kind.leaf_effect() else {
            return;
        };
        if !system.has_effect(effect) {
            return;
        }
        if self.diagnostics.enabled {
            self.diagnostics.eligible += 1;
        }
        // Native rolls before looking beneath the block, including blocked leaves.
        if self.random.bounded(LEAF_CHANCE_DENOMINATOR) != 0 {
            return;
        }
        if self.diagnostics.enabled {
            self.diagnostics.roll_hits += 1;
        }
        let Some(y) = block[1].checked_sub(1) else {
            return;
        };
        let Some(below_id) = world.block_runtime_id([block[0], y, block[2]]) else {
            return;
        };
        let below = stream.runtime_assets().resolve(mode, below_id);
        if !material_allows_leaf(below.native_material()) {
            return;
        }
        if self.diagnostics.enabled {
            self.diagnostics.below_admitted += 1;
        }
        let color = if kind.leaf.is_some() {
            [1.0; 4]
        } else {
            let leaf = stream.runtime_assets().resolve(mode, runtime_id);
            let flags = stream
                .runtime_assets()
                .material(leaf.face(assets::BlockFace::Down).material_id())
                .flags;
            color::leaf_tint(stream, world, flags, block)
        };
        let before = self.diagnostics.enabled.then(|| system.live_particles());
        let accepted = system.spawn_biome_tinted(effect, block, color);
        if let Some(before) = before {
            self.diagnostics.accepted_requests += u64::from(accepted.is_some());
            self.diagnostics.emitted_lower_bound +=
                system.live_particles().saturating_sub(before) as u64;
        }
    }
}

fn valid_view(view: &ParticleView) -> bool {
    view.position.iter().all(|component| component.is_finite())
        && view.forward.iter().all(|component| component.is_finite())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::AmbientParticles;
    use gameplay::movement::MAX_LOCAL_PHYSICS_TICKS_PER_FRAME;

    #[test]
    fn cached_leaf_eligibility_follows_the_visual_catalog_and_network_mode() {
        use super::{
            AmbientBlock, AmbientKind, Arc, BLOCK_VISUAL_VARIANT_SEASONAL_LEAF, LEAF_EFFECT,
            ParticleEffect,
        };
        use assets::{NetworkIdMode, RuntimeAssets};

        let mut ambient = AmbientParticles::default();
        let assets = Arc::new(RuntimeAssets::diagnostic());
        let mode = NetworkIdMode::Sequential;
        ambient.bind_kinds(mode, &assets);
        let seasonal = Some(BLOCK_VISUAL_VARIANT_SEASONAL_LEAF);
        let special = ParticleEffect::ALL
            .iter()
            .copied()
            .find(|effect| {
                assets::facts::presentation::is_leaf_particle(*effect)
                    && effect.identifier() != LEAF_EFFECT
            })
            .unwrap();
        for (id, (species, variant, expected)) in [
            (None, Some(0), None),
            (None, seasonal, Some(LEAF_EFFECT)),
            (Some(special), seasonal, Some(special.identifier())),
            (Some(special), None, None),
        ]
        .into_iter()
        .enumerate()
        {
            ambient.kinds.insert(
                id as u32,
                AmbientKind::new(AmbientBlock::Other, species, variant),
            );
            ambient.bind_kinds(mode, &assets);
            assert_eq!(ambient.kinds[&(id as u32)].leaf_effect(), expected);
        }
        ambient.bind_kinds(NetworkIdMode::Hashed, &assets);
        assert!(ambient.kinds.is_empty());
        ambient
            .kinds
            .insert(1, AmbientKind::new(AmbientBlock::Other, None, seasonal));
        ambient.bind_kinds(
            NetworkIdMode::Hashed,
            &Arc::new(RuntimeAssets::diagnostic()),
        );
        assert!(ambient.kinds.is_empty());
    }

    #[test]
    fn ambient_leaf_cadence_is_fixed_tick_not_render_frame_and_resets_without_a_backlog() {
        let mut ambient = AmbientParticles::default();
        let quarter_tick = simulation_clock::TICK_DURATION / 4;
        for _ in 0..30 {
            for _ in 0..3 {
                assert_eq!(ambient.due_ticks(quarter_tick), 0);
            }
            assert_eq!(ambient.due_ticks(quarter_tick), 1);
        }
        assert_eq!(ambient.due_ticks(simulation_clock::TICK_DURATION * 3), 3);
        assert_eq!(
            ambient.due_ticks(simulation_clock::TICK_DURATION * 1000),
            MAX_LOCAL_PHYSICS_TICKS_PER_FRAME
        );
        assert_eq!(ambient.due_ticks(Duration::ZERO), 0);
        assert_eq!(ambient.due_ticks(quarter_tick), 0);
        ambient.reset();
        assert_eq!(
            ambient.due_ticks(simulation_clock::TICK_DURATION - quarter_tick),
            0
        );
        assert_eq!(ambient.due_ticks(quarter_tick), 1);
    }
}
