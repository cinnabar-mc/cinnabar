//! The live particle world: emitter registry, spawn API, fixed-budget ticking.

use std::{collections::VecDeque, sync::Arc};

use assets::RuntimeParticleAssets;

use super::{
    atlas::{ParticleAtlas, Placement},
    def::TextureSource,
    emitter::{Emitter, Outputs, ParticleSound, SpawnRequest},
    event_budget::{EventOverflows, MAX_QUEUED_SOUNDS},
    library::EffectLibrary,
    material::ParticleMaterials,
    particle::offset_exact,
    world::ParticleWorld,
};

mod biome_tinted;
mod bookkeeping;
#[cfg(test)]
mod cosmetic_tests;
#[cfg(test)]
mod event_tests;

use bookkeeping::Bookkeeping;

/// Live particles across all emitters; the oldest are dropped past this.
pub const MAX_LIVE_PARTICLES: usize = 8192;
pub const MAX_EMITTERS: usize = 768;
/// Spawn requests farther than this from the camera are dropped.
pub const MAX_SPAWN_DISTANCE: f32 = 128.0;
/// Longest single simulation step; larger frame gaps are split.
const MAX_STEP: f32 = 1.0 / 30.0;
const MAX_FRAME_SECONDS: f32 = 0.25;
/// Vanilla terrain effects check the selected effect's
/// existing emitter/particle totals, with strict `>` comparisons before spawn.
const TERRAIN_EMITTER_LIMIT: usize = 20;
const TERRAIN_PARTICLE_LIMIT: usize = 500;
/// Process-unique identity of one particle world; emitter ids are only meaningful within it.
#[derive(Debug)]
struct Instance(u64);

impl Default for Instance {
    /// Draws the next identity, so a rebuilt system never matches its predecessor.
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

#[derive(Default)]
pub struct ParticleSystem {
    /// Winning client-entity aliases and authored controller-state effects.
    pub actor_bindings: super::actor::ActorEffectBindings,
    /// Emitters retained for the currently observed actor/controller state entries.
    pub actor_emitters: super::actor::ActorEffectTracker,
    library: EffectLibrary,
    atlas: ParticleAtlas,
    emitters: VecDeque<Emitter>,
    bookkeeping: Bookkeeping,
    sounds: Vec<ParticleSound>,
    next_id: u64,
    seed: u64,
    camera: [f32; 3],
    boxes: Vec<[f32; 6]>,
    /// Reused draw-list building buffers.
    pub(super) draw_scratch: super::draw::DrawScratch,
    /// Requests dropped for an unknown effect, distance or a full emitter table.
    pub dropped_spawns: u64,
    instance: Instance,
    /// Cumulative authored-event admission losses; work counts skipped roots, not their descendants.
    pub event_overflows: EventOverflows,
}

impl ParticleSystem {
    /// Builds the system from the compiled carrier; effects parse eagerly.
    #[must_use]
    pub fn from_assets(assets: &RuntimeParticleAssets) -> Self {
        Self::from_assets_with_materials(assets, ParticleMaterials::default())
    }

    /// Loads the catalog with the particle materials its resource packs declare.
    #[must_use]
    pub fn from_assets_with_materials(
        assets: &RuntimeParticleAssets,
        materials: ParticleMaterials,
    ) -> Self {
        Self {
            library: EffectLibrary::from_assets(assets, materials),
            atlas: ParticleAtlas::from_assets(assets),
            ..Self::default()
        }
    }

    /// Drops every registered effect; those registered later read their materials from `materials`.
    #[must_use]
    pub fn with_materials(mut self, materials: ParticleMaterials) -> Self {
        self.actor_bindings.invalidate();
        self.library = EffectLibrary::with_materials(materials);
        self
    }

    /// Registers or overrides an effect from raw json (joined server packs).
    pub fn register_effect(&mut self, bytes: &[u8]) -> bool {
        self.actor_bindings.invalidate();
        self.library.insert(bytes)
    }

    #[must_use]
    pub fn has_effect(&self, name: &str) -> bool {
        self.resolve(name).is_some()
    }

    /// Queries the effect's own scripts read from the actor it plays on.
    pub fn actor_queries(&self, name: &str) -> impl Iterator<Item = &crate::ActorQuery> {
        self.resolve(name)
            .into_iter()
            .flat_map(|def| def.interner.actor_queries())
    }

    #[must_use]
    pub fn effect_count(&self) -> usize {
        self.library.len()
    }

    #[must_use]
    pub fn atlas(&self) -> &ParticleAtlas {
        &self.atlas
    }

    pub fn set_camera(&mut self, position: [f32; 3]) {
        self.camera = position;
    }

    #[must_use]
    pub fn camera(&self) -> [f32; 3] {
        self.camera
    }

    #[must_use]
    pub fn live_particles(&self) -> usize {
        self.bookkeeping.live_particles()
    }

    #[must_use]
    pub fn emitter_count(&self) -> usize {
        self.emitters.len()
    }

    /// Number of single-particle actor effects that can start on this step.
    pub fn actor_tick_slots(&self, dt: f32) -> usize {
        if !dt.is_finite() || dt <= 1e-6 {
            return 0;
        }
        MAX_LIVE_PARTICLES
            .saturating_sub(self.live_particles().max(self.bookkeeping.tick_emitters()))
    }

    /// Whether the emitter slots shared by ordinary spawns are occupied.
    #[must_use]
    pub fn ordinary_emitters_full(&self) -> bool {
        self.emitters.len() - self.bookkeeping.tick_emitters() >= MAX_EMITTERS
    }

    /// Removes every emitter and particle (dimension change, disconnect).
    pub fn clear(&mut self) {
        self.emitters.clear();
        self.bookkeeping.clear(&mut self.atlas);
        self.sounds.clear();
        self.actor_emitters.clear();
    }

    /// The atlas's static-region snapshot; see [`ParticleAtlas::base`].
    pub fn atlas_base(&mut self) -> std::sync::Arc<[u8]> {
        self.atlas.base()
    }

    /// Borrows render expression state in creation order; callers must preserve emitter
    /// lifetimes and particle counts.
    pub(super) fn emitters_mut(&mut self) -> &mut [Emitter] {
        self.emitters.make_contiguous()
    }

    fn resolve(&self, name: &str) -> Option<&Arc<super::def::EffectDef>> {
        self.library.get(name).or_else(|| {
            if name.contains(':') {
                None
            } else {
                self.library.get(&format!("minecraft:{name}"))
            }
        })
    }

    /// Starts an emitter; returns its id, or `None` when the effect is unknown, too far away,
    /// or the emitter table is full.
    pub fn spawn(&mut self, request: &SpawnRequest) -> Option<u64> {
        self.spawn_with_source(request, None)
    }

    /// Starts an independent world-space spawn from an actor tick. Its pool shares the live
    /// particle budget but does not compete for slots with packet and controller effects.
    pub fn spawn_actor_tick(
        &mut self,
        request: &SpawnRequest,
        runtime_id: u64,
        spawn_revision: u64,
    ) -> Option<u64> {
        self.spawn_with_source(request, Some((runtime_id, spawn_revision)))
    }

    /// Stops world-space emitters from expired tick sources, allowing their particles to finish.
    pub fn stop_retired_actor_ticks(&mut self, mut is_live: impl FnMut(u64, u64) -> bool) {
        if self.bookkeeping.tick_emitters() == 0 {
            return;
        }
        for emitter in &mut self.emitters {
            if let Some((runtime_id, revision)) = emitter.tick_source
                && !emitter.done
                && !is_live(runtime_id, revision)
            {
                self.bookkeeping.edit(emitter, &mut self.atlas, |emitter| {
                    emitter.done = true;
                });
            }
        }
    }

    /// Resolves a spawn and admits it into the emitter pool for its source.
    fn spawn_with_source(
        &mut self,
        request: &SpawnRequest,
        tick_source: Option<(u64, u64)>,
    ) -> Option<u64> {
        let def = match request.native_effect {
            Some(effect) => self.library.get_native(effect),
            None => self.resolve(&request.effect),
        };
        let Some(def) = def.cloned() else {
            self.dropped_spawns += 1;
            return None;
        };
        let distance_sq: f32 = (0..3)
            .map(|i| (request.position[i] - self.camera[i]).powi(2))
            .sum();
        if !distance_sq.is_finite() || distance_sq > MAX_SPAWN_DISTANCE * MAX_SPAWN_DISTANCE {
            self.dropped_spawns += 1;
            return None;
        }
        let full = if tick_source.is_some() {
            self.bookkeeping.tick_emitters() >= MAX_LIVE_PARTICLES
        } else {
            self.ordinary_emitters_full()
        };
        if full
            && let Some(index) = self
                .emitters
                .iter()
                .position(|emitter| emitter.tick_source.is_some() == tick_source.is_some())
            && let Some(oldest) = self.emitters.remove(index)
        {
            self.bookkeeping.remove(&oldest, &mut self.atlas);
        }
        let texture = self.resolve_texture(&def.texture, request);
        self.next_id += 1;
        let id = self.next_id;
        let seed = request.seed
            ^ self.seed.wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ id.wrapping_mul(0xD6E8_FEB8_6659_FD93)
            ^ u64::from(request.position[0].to_bits())
            ^ (u64::from(request.position[2].to_bits()) << 32);
        let mut emitter = Emitter::new(id, def, texture, request, seed);
        emitter.tick_source = tick_source;
        self.bookkeeping.insert(&emitter, &mut self.atlas);
        self.emitters.push_back(emitter);
        Some(id)
    }

    /// Native terrain-effect admission, independent of unrelated particle effects.
    /// The threshold is not a clamp on this burst: an admitted burst may cross it.
    pub fn spawn_terrain(&mut self, request: &SpawnRequest) -> Option<u64> {
        let Some(def) = self.resolve(&request.effect) else {
            return self.spawn(request);
        };
        let counts = self.bookkeeping.effect(&def.identifier);
        if counts.emitters > TERRAIN_EMITTER_LIMIT || counts.particles > TERRAIN_PARTICLE_LIMIT {
            self.dropped_spawns += 1;
            return None;
        }
        self.spawn(request)
    }

    /// Looks up or uploads the sprite before emitter initialization binds its UVs.
    fn resolve_texture(&mut self, source: &TextureSource, request: &SpawnRequest) -> Placement {
        let fallback = self.atlas.fallback();
        match source {
            TextureSource::Path(path) => self.atlas.placement(path).unwrap_or(fallback),
            TextureSource::Cosmetic => request
                .tile
                .as_ref()
                .and_then(|tile| self.atlas.sprite(tile.key, tile.size, &tile.pixels))
                .unwrap_or(fallback),
            TextureSource::Terrain | TextureSource::Items => {
                let Some(tile) = request.tile.as_ref() else {
                    return fallback;
                };
                self.atlas
                    .tile(tile.key, tile.size, &tile.pixels)
                    .unwrap_or(fallback)
            }
        }
    }

    /// `(emitter id, actor runtime id, offset)` for every actor-bound emitter; the host sets each
    /// emitter's transform from the actor pose, or stops it when the actor is gone.
    pub fn bound_emitters(&self) -> impl Iterator<Item = (u64, u64, [f32; 3])> + '_ {
        self.emitters
            .iter()
            .filter(|e| !e.done)
            .filter_map(|e| e.bound.map(|(actor, offset)| (e.id, actor, offset)))
    }

    /// Moves each actor-bound emitter once, to its exact offset from the position that `transform`
    /// returns for its actor. A missing transform stops its emission and ends the particles that
    /// live in the actor's space; others finish as usual.
    pub fn update_bound_emitters(
        &mut self,
        mut transform: impl FnMut(u64) -> Option<([f32; 3], [[f32; 3]; 3])>,
    ) {
        if !self.bookkeeping.has_bound() {
            return;
        }
        for emitter in &mut self.emitters {
            if !emitter.follows_actor() {
                continue;
            }
            let Some((actor, offset)) = emitter.bound else {
                continue;
            };
            if let Some((position, basis)) = transform(actor) {
                let (position, remainder) = offset_exact(position, [0.0; 3], offset);
                emitter.place(position, remainder, basis);
            } else {
                self.bookkeeping
                    .edit(emitter, &mut self.atlas, Emitter::lose_actor);
            }
        }
    }

    /// Updates placed attachments, retains pending ones, and stops those of removed actors as
    /// [`Self::update_bound_emitters`] does.
    pub fn update_actor_attachments(
        &mut self,
        mut transform: impl FnMut(&super::actor::ActorAttachment) -> super::actor::ActorAttachmentUpdate,
    ) {
        if !self.bookkeeping.has_attachments() {
            return;
        }
        for emitter in &mut self.emitters {
            if !emitter.follows_actor() {
                continue;
            }
            let Some(attachment) = &emitter.actor_attachment else {
                continue;
            };
            match transform(attachment) {
                super::actor::ActorAttachmentUpdate::Placed {
                    transform,
                    position_remainder,
                    queries,
                } => {
                    let (position, remainder) = offset_exact(
                        transform.position,
                        position_remainder,
                        attachment.world_offset,
                    );
                    emitter.place(position, remainder, transform.basis);
                    emitter.queries = queries;
                }
                super::actor::ActorAttachmentUpdate::Pending => {}
                super::actor::ActorAttachmentUpdate::Removed => {
                    self.bookkeeping
                        .edit(emitter, &mut self.atlas, Emitter::lose_actor);
                }
            }
        }
    }

    /// Identifies this particle world. Hosts holding emitter ids discard them when it changes,
    /// because a rebuilt system restarts its id sequence.
    #[must_use]
    pub fn instance(&self) -> u64 {
        self.instance.0
    }

    /// Whether `id` is a live emitter that has not been stopped or finished emitting.
    #[must_use]
    pub fn is_emitting(&self, id: u64) -> bool {
        self.emitter(id).is_some_and(|emitter| !emitter.done)
    }

    /// Whether `id` still occupies the emitter table, including a stopped emitter whose
    /// particles are draining.
    #[must_use]
    pub fn contains_emitter(&self, id: u64) -> bool {
        self.emitter(id).is_some()
    }

    /// Finds an emitter by id. Spawning appends increasing ids and removal keeps order, so the
    /// table stays sorted by id.
    fn emitter(&self, id: u64) -> Option<&Emitter> {
        self.emitters.get(self.emitter_index(id)?)
    }

    /// The deque stays in ID order even when its oldest emitter is evicted.
    fn emitter_index(&self, id: u64) -> Option<usize> {
        self.emitters.binary_search_by_key(&id, |e| e.id).ok()
    }

    /// Moves an attached emitter; ignored once the emitter is gone. `remainder` is what 32-bit
    /// rounding took from `position`.
    pub fn set_transform(
        &mut self,
        id: u64,
        position: [f32; 3],
        remainder: [f32; 3],
        basis: [[f32; 3]; 3],
    ) {
        if let Some(index) = self.emitter_index(id) {
            self.emitters[index].place(position, remainder, basis);
        }
    }

    /// Stops an emitter from emitting; its live particles finish out.
    pub fn stop(&mut self, id: u64) {
        if let Some(index) = self.emitter_index(id) {
            self.bookkeeping
                .edit(&mut self.emitters[index], &mut self.atlas, |emitter| {
                    emitter.done = true;
                });
        }
    }

    /// Stops client-owned emission and retires its particles only when none can draw.
    /// Call after simulation and drawing so motion into this frame's view is preserved.
    /// Missing or invalid visibility information retains the ordinary particle lifetime.
    pub fn discard_hidden(&mut self, id: u64, view: Option<&crate::ParticleView>) {
        self.stop(id);
        let Some(view) = view else {
            return;
        };
        if !view.position.iter().all(|value| value.is_finite())
            || !view.forward.iter().all(|value| value.is_finite())
            || !view.half_diagonal.is_finite()
            || view.half_diagonal <= 0.0
        {
            return;
        }
        let Some(emitter) = self.emitter(id) else {
            return;
        };
        let cos_limit = view.cos_limit();
        if (0..emitter.particles.len()).any(|index| {
            let (position, remainder) = emitter.world_position(index);
            super::draw::particle_may_draw(view, cos_limit, view.relative(position, remainder))
        }) {
            return;
        }
        if let Some(index) = self.emitter_index(id)
            && let Some(emitter) = self.emitters.remove(index)
        {
            self.bookkeeping.remove(&emitter, &mut self.atlas);
        }
    }

    /// Sound requests (`sound_effect` events) raised since the last call; the audio runtime
    /// drains this and resolves `event_name` against the sound catalog.
    pub fn take_sounds(&mut self) -> Vec<ParticleSound> {
        std::mem::take(&mut self.sounds)
    }

    /// Queues a sound beside the ones particle events raise, dropping the oldest past the bound.
    pub fn push_sound(&mut self, sound: ParticleSound) {
        self.accept_outputs(Outputs {
            sounds: [sound].into(),
            ..Outputs::default()
        });
    }

    /// Advances every emitter by `dt` seconds against `world`.
    pub fn tick(&mut self, dt: f32, world: &dyn ParticleWorld) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let mut remaining = dt.min(MAX_FRAME_SECONDS);
        while remaining > 1e-6 {
            let step = remaining.min(MAX_STEP);
            remaining -= step;
            if self.emitters.is_empty() {
                // Empty steps still advance the seed used by the next spawn.
                self.seed = self.seed.wrapping_add(1);
            } else {
                self.step(step, world);
            }
        }
        if !self.emitters.is_empty() {
            self.enforce_budget();
        }
    }

    /// Advances lifetimes and accounts for removals before admitting nested effects.
    fn step(&mut self, dt: f32, world: &dyn ParticleWorld) {
        self.step_with_output(dt, world, Outputs::default());
    }

    /// Shares one output allowance across creation, deferred dispatch and all existing emitters.
    fn step_with_output(&mut self, dt: f32, world: &dyn ParticleWorld, mut output: Outputs) {
        let live = self.live_particles();
        let mut budget = MAX_LIVE_PARTICLES.saturating_sub(live);
        let mut boxes = std::mem::take(&mut self.boxes);
        for emitter in &mut self.emitters {
            self.bookkeeping.edit(emitter, &mut self.atlas, |emitter| {
                let before = emitter.particles.len();
                emitter.advance(dt, &mut output, budget);
                budget = budget.saturating_sub(emitter.particles.len().saturating_sub(before));
                emitter.update_particles(dt, world, &mut boxes, &mut output);
            });
        }
        self.boxes = boxes;
        self.emitters.retain(|emitter| {
            if emitter.is_finished() {
                self.bookkeeping.remove(emitter, &mut self.atlas);
                false
            } else {
                true
            }
        });
        self.seed = self.seed.wrapping_add(1);
        self.accept_outputs(output);
    }

    /// Publishes bounded outputs after lifetime retention, keeping the latest undrained sounds.
    fn accept_outputs(&mut self, mut output: Outputs) {
        let excess = (self.sounds.len() + output.sounds.len()).saturating_sub(MAX_QUEUED_SOUNDS);
        self.sounds.drain(..excess);
        self.sounds.extend(output.sounds);
        output.budget.overflow.sounds = output.budget.overflow.sounds.saturating_add(excess as u64);
        if self.event_overflows == EventOverflows::default()
            && output.budget.overflow != EventOverflows::default()
        {
            tracing::warn!(overflow = ?output.budget.overflow, "particle event admission limit reached");
        }
        self.event_overflows.add(output.budget.overflow);
        for request in output.spawns {
            self.spawn(&request);
        }
    }

    /// Drops the oldest particles until the live count fits the budget.
    fn enforce_budget(&mut self) {
        let mut excess = self.live_particles().saturating_sub(MAX_LIVE_PARTICLES);
        for victim in &mut self.emitters {
            if excess == 0 {
                break;
            }
            if victim.particles.is_empty() {
                continue;
            }
            let take = excess.min(victim.particles.len());
            self.bookkeeping.edit(victim, &mut self.atlas, |victim| {
                victim.particles.drain(..take);
            });
            excess -= take;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::EmptyWorld;

    const EFFECT: &str = r#"{"particle_effect":{"description":{"identifier":"minecraft:burst","basic_render_parameters":{"material":"particles_alpha","texture":"x"}},
      "components":{
        "minecraft:emitter_lifetime_once":{"active_time":1},
        "minecraft:emitter_rate_instant":{"num_particles":4},
        "minecraft:emitter_shape_point":{},
        "minecraft:particle_lifetime_expression":{"max_lifetime":0.5},
        "minecraft:particle_appearance_billboard":{"size":[0.1,0.1],"facing_camera_mode":"lookat_xyz","uv":{"uv":[0,0],"uv_size":[1,1]}}}}}"#;

    fn system() -> ParticleSystem {
        let mut system = ParticleSystem::default();
        assert!(system.register_effect(EFFECT.as_bytes()));
        system
    }

    #[test]
    fn empty_substeps_preserve_the_next_spawn_seed() {
        let mut fast = ParticleSystem::default();
        let mut reference = ParticleSystem::default();
        fast.tick(MAX_STEP * 2.0, &EmptyWorld);
        reference.step(MAX_STEP, &EmptyWorld);
        reference.step(MAX_STEP, &EmptyWorld);
        assert_eq!(fast.seed, reference.seed);
    }

    fn request(name: &str, x: f32) -> SpawnRequest {
        SpawnRequest {
            effect: name.into(),
            position: [x, 0.0, 0.0],
            ..SpawnRequest::default()
        }
    }

    #[test]
    fn spawn_resolves_bare_names_and_bursts_particles() {
        let mut system = system();
        assert!(system.spawn(&request("burst", 0.0)).is_some());
        system.tick(0.05, &EmptyWorld);
        assert_eq!(system.live_particles(), 4);
    }

    #[test]
    fn hosts_can_tell_live_emitters_and_rebuilt_systems_apart() {
        let mut system = system();
        let id = system.spawn(&request("burst", 0.0)).unwrap();
        assert!(system.is_emitting(id));
        let later = system.spawn(&request("burst", 1.0)).unwrap();
        system.tick(0.01, &EmptyWorld);
        system.stop(id);
        assert!(!system.is_emitting(id));
        assert!(
            system.contains_emitter(id),
            "stopped emitters drain their particles"
        );
        assert!(system.is_emitting(later) || system.contains_emitter(later));
        for _ in 0..8 {
            system.tick(0.25, &EmptyWorld);
        }
        assert!(
            !system.contains_emitter(id),
            "drained emitters leave the table"
        );
        assert!(!system.contains_emitter(u64::MAX));
        let rebuilt = self::system();
        assert_ne!(rebuilt.instance(), system.instance());
        assert!(!rebuilt.is_emitting(id));
    }

    #[test]
    fn pending_actor_placement_retains_emission_until_the_lifetime_is_removed() {
        use crate::actor::{ActorAttachment, ActorAttachmentUpdate};
        use render_model::ActorEmitterTransform;
        let mut system = ParticleSystem::default();
        let steady = EFFECT.replace(
            "\"minecraft:emitter_rate_instant\":{\"num_particles\":4}",
            "\"minecraft:emitter_rate_steady\":{\"spawn_rate\":20,\"max_particles\":30}",
        );
        assert!(system.register_effect(steady.as_bytes()));
        system
            .spawn(&SpawnRequest {
                actor_attachment: Some(ActorAttachment {
                    runtime_id: 42,
                    spawn_revision: 1,
                    locator: None,
                    queries: Box::default(),
                    entered_tick: 0,
                    world_offset: [0.0; 3],
                }),
                ..request("burst", 0.0)
            })
            .unwrap();
        system.tick(0.1, &EmptyWorld);
        system.update_actor_attachments(|_| ActorAttachmentUpdate::Pending);
        system.update_actor_attachments(|_| ActorAttachmentUpdate::Placed {
            transform: ActorEmitterTransform {
                position: [2.0, 0.0, 0.0],
                basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            },
            position_remainder: [0.0; 3],
            queries: crate::Queries::default(),
        });
        let count = system.live_particles();
        system.tick(0.1, &EmptyWorld);
        assert!(
            system.live_particles() > count,
            "pending placement retains emission"
        );
        system.update_actor_attachments(|_| ActorAttachmentUpdate::Removed);
        let count = system.live_particles();
        system.tick(0.1, &EmptyWorld);
        assert_eq!(
            system.live_particles(),
            count,
            "removed lifetimes stop emission"
        );
    }

    #[test]
    fn particles_in_actor_space_follow_a_finished_emitter_and_leave_with_the_actor() {
        for (local, left) in [(true, 0), (false, 4)] {
            let mut system = ParticleSystem::default();
            let effect = EFFECT.replace(
                "\"minecraft:emitter_rate_instant\"",
                &format!(
                    "\"minecraft:emitter_local_space\":{{\"position\":{local},\"rotation\":{local}}},\"minecraft:emitter_rate_instant\""
                ),
            );
            assert!(system.register_effect(effect.as_bytes()));
            let id = system
                .spawn(&SpawnRequest {
                    bound: Some((42, [0.0; 3])),
                    ..request("burst", 0.0)
                })
                .unwrap();
            system.tick(0.05, &EmptyWorld);
            assert_eq!(system.live_particles(), 4);
            system.stop(id);
            let basis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
            system.update_bound_emitters(|_| Some(([5.0, 0.0, 0.0], basis)));
            assert_eq!(system.emitter(id).unwrap().pos[0] == 5.0, local);
            system.update_bound_emitters(|_| None);
            assert_eq!(system.live_particles(), left);
        }
    }

    #[test]
    fn actor_bound_emitters_keep_the_actor_water_query_across_steps() {
        use crate::actor::{ActorAttachment, ActorAttachmentUpdate};
        use render_model::ActorEmitterTransform;
        let mut system = system();
        system
            .spawn(&SpawnRequest {
                actor_attachment: Some(ActorAttachment {
                    runtime_id: 42,
                    spawn_revision: 1,
                    locator: None,
                    queries: Box::default(),
                    entered_tick: 0,
                    world_offset: [0.0; 3],
                }),
                ..request("burst", 0.0)
            })
            .unwrap();
        system.update_actor_attachments(|_| ActorAttachmentUpdate::Placed {
            transform: ActorEmitterTransform {
                position: [2.0, 0.0, 0.0],
                basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            },
            position_remainder: [0.0; 3],
            queries: crate::Queries {
                is_in_water: 1.0,
                ..crate::Queries::default()
            },
        });
        system.tick(0.1, &EmptyWorld);
        assert_eq!(system.emitters[0].queries.is_in_water, 1.0);
    }

    #[test]
    fn unknown_and_distant_effects_are_dropped_and_counted() {
        let mut system = system();
        assert!(system.spawn(&request("missing", 0.0)).is_none());
        assert!(system.spawn(&request("burst", 500.0)).is_none());
        assert_eq!(system.dropped_spawns, 2);
    }

    #[test]
    fn finished_emitters_are_removed_once_particles_die() {
        let mut system = system();
        system.spawn(&request("burst", 0.0));
        system.tick(0.1, &EmptyWorld);
        assert_eq!(system.emitter_count(), 1);
        // One tick advances at most a quarter second.
        for _ in 0..4 {
            system.tick(0.25, &EmptyWorld);
        }
        assert_eq!(system.emitter_count(), 0);
    }

    #[test]
    fn oldest_particles_are_dropped_past_the_budget() {
        let mut system = ParticleSystem::default();
        let heavy = EFFECT
            .replace("minecraft:burst", "minecraft:heavy")
            .replace("\"num_particles\":4", "\"num_particles\":100");
        assert!(system.register_effect(heavy.as_bytes()));
        for _ in 0..(MAX_LIVE_PARTICLES / 100 + 20) {
            system.spawn(&request("heavy", 0.0));
        }
        system.tick(0.02, &EmptyWorld);
        assert!(system.live_particles() <= MAX_LIVE_PARTICLES);
    }

    #[test]
    fn terrain_admission_uses_strict_per_effect_emitter_threshold() {
        let mut system = system();
        let req = request("burst", 0.0);
        for _ in 0..=TERRAIN_EMITTER_LIMIT {
            assert!(system.spawn_terrain(&req).is_some());
        }
        assert!(system.spawn_terrain(&req).is_none());
        assert_eq!(system.emitter_count(), TERRAIN_EMITTER_LIMIT + 1);
        let other = EFFECT.replace("minecraft:burst", "minecraft:other");
        assert!(system.register_effect(other.as_bytes()));
        assert!(system.spawn_terrain(&request("other", 0.0)).is_some());
        let stopped = system.emitters[0].id;
        system.stop(stopped);
        assert!(
            system.spawn_terrain(&req).is_none(),
            "retained empty entries still count"
        );
        system.tick(0.01, &EmptyWorld);
        assert!(
            system.spawn_terrain(&req).is_some(),
            "removed entries free admission"
        );
        assert!(system.spawn_terrain(&req).is_none());
    }

    #[test]
    fn terrain_admission_does_not_clamp_an_admitted_burst() {
        let mut system = system();
        let large = EFFECT.replace(
            "\"num_particles\":4",
            &format!("\"num_particles\":{TERRAIN_PARTICLE_LIMIT}"),
        );
        assert!(system.register_effect(large.as_bytes()));
        let req = request("burst", 0.0);
        assert!(system.spawn_terrain(&req).is_some());
        system.tick(0.01, &EmptyWorld);
        assert_eq!(system.live_particles(), TERRAIN_PARTICLE_LIMIT);
        assert!(system.spawn_terrain(&req).is_some());
        system.tick(0.01, &EmptyWorld);
        assert!(system.live_particles() > TERRAIN_PARTICLE_LIMIT);
        assert!(system.spawn_terrain(&req).is_none());
    }

    #[test]
    fn replacing_a_pack_effect_does_not_reset_terrain_admission() {
        let mut system = system();
        let req = request("burst", 0.0);
        for _ in 0..=TERRAIN_EMITTER_LIMIT {
            assert!(system.spawn_terrain(&req).is_some());
        }
        assert!(system.register_effect(EFFECT.as_bytes()));
        assert!(system.spawn_terrain(&req).is_none());
    }

    /// Starts bound and unbound emitters with identical seeded particles for comparisons.
    fn bound_system(count: u64) -> ParticleSystem {
        let mut system = system();
        for actor in 0..count {
            system.spawn(&SpawnRequest {
                bound: Some((actor, [1.0, 2.0, 3.0])),
                ..request("burst", 0.0)
            });
        }
        system.spawn(&request("burst", 0.0));
        system.tick(0.02, &EmptyWorld);
        system
    }

    /// Reproduces the host's previous allocate-and-find refresh for exact comparisons.
    fn old_bound_refresh(
        system: &mut ParticleSystem,
        mut transform: impl FnMut(u64) -> Option<([f32; 3], [[f32; 3]; 3])>,
    ) {
        for (id, actor, offset) in system.bound_emitters().collect::<Vec<_>>() {
            match transform(actor) {
                Some((position, basis)) => {
                    let (position, remainder) = offset_exact(position, [0.0; 3], offset);
                    system.set_transform(id, position, remainder, basis);
                }
                None => system.stop(id),
            }
        }
    }

    #[test]
    fn bound_refresh_visits_each_active_attachment_once_and_matches_the_old_path() {
        let mut old = bound_system(4);
        let mut new = bound_system(4);
        // A stopped emitter can still contain particles; neither refresh visits it again.
        old.stop(1);
        new.stop(1);
        let mut visited = Vec::new();
        let transform = |actor| {
            (actor != 2).then_some((
                [actor as f32, 0.0, 0.0],
                [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            ))
        };
        old_bound_refresh(&mut old, transform);
        new.update_bound_emitters(|actor| {
            visited.push(actor);
            transform(actor)
        });
        assert_eq!(visited, [1, 2, 3]);
        for (old, new) in old.emitters.iter().zip(&new.emitters) {
            assert_eq!(old.pos, new.pos);
            assert_eq!(old.basis, new.basis);
            assert_eq!(old.done, new.done);
            assert_eq!(old.particles.len(), new.particles.len());
        }
        assert!(new.emitters[2].done, "missing actor stops new emission");
        assert_eq!(new.emitters[2].particles.len(), 4, "live particles remain");
        let view = super::super::draw::ParticleView {
            position: [0.0, 0.0, 10.0],
            right: [1.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            forward: [0.0, 0.0, -1.0],
            half_diagonal: 1.0,
        };
        for _ in 0..4 {
            old.tick(0.02, &EmptyWorld);
            new.tick(0.02, &EmptyWorld);
            let old_draw = old.build_draw(&view, &EmptyWorld);
            let new_draw = new.build_draw(&view, &EmptyWorld);
            assert_eq!(old_draw.opaque, new_draw.opaque);
            assert_eq!(old_draw.blend, new_draw.blend);
            assert_eq!(old_draw.add, new_draw.add);
        }
        visited.clear();
        new.update_bound_emitters(|actor| {
            visited.push(actor);
            transform(actor)
        });
        assert_eq!(visited, [1, 3]);
    }

    #[test]
    #[ignore = "benchmark"]
    fn frame_cost_bench_bound_particle_emitters_768() {
        let transform = |actor| {
            Some((
                [actor as f32, 0.0, 0.0],
                [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            ))
        };
        let frames = 500;
        // The cap is 768; leave out the unbound comparison emitter so every slot is attached.
        let mut old = bound_system(MAX_EMITTERS as u64 - 1);
        old.emitters.pop_back();
        old.spawn(&SpawnRequest {
            bound: Some((MAX_EMITTERS as u64 - 1, [1.0, 2.0, 3.0])),
            ..request("burst", 0.0)
        });
        let started = std::time::Instant::now();
        for _ in 0..frames {
            old_bound_refresh(&mut old, std::hint::black_box(transform));
        }
        let old_time = started.elapsed() / frames;
        let mut new = bound_system(MAX_EMITTERS as u64 - 1);
        new.emitters.pop_back();
        new.spawn(&SpawnRequest {
            bound: Some((MAX_EMITTERS as u64 - 1, [1.0, 2.0, 3.0])),
            ..request("burst", 0.0)
        });
        let started = std::time::Instant::now();
        for _ in 0..frames {
            new.update_bound_emitters(std::hint::black_box(transform));
        }
        let new_time = started.elapsed() / frames;
        assert_eq!(new.bound_emitters().count(), MAX_EMITTERS);
        eprintln!(
            "FRAME_COST bound_particle_emitters_768: old={:.3}ms new={:.3}ms",
            old_time.as_secs_f64() * 1e3,
            new_time.as_secs_f64() * 1e3,
        );
    }
    #[test]
    fn review_render_local_spawn_offset_is_transformed_once() {
        let effect = EFFECT.replace("minecraft:emitter_shape_point\":{}", "minecraft:emitter_shape_point\":{\"offset\":[1,0,0]}")
            .replace("\"minecraft:emitter_lifetime_once\"", "\"minecraft:emitter_local_space\":{\"position\":true},\"minecraft:emitter_lifetime_once\"");
        let mut system = ParticleSystem::default();
        assert!(system.register_effect(effect.as_bytes()));
        let mut request = request("burst", 0.0);
        request.basis = Some([[0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]]);
        system.spawn(&request).unwrap();
        system.tick(0.01, &EmptyWorld);
        assert_eq!(system.emitters[0].world_position(0).0, [0.0, 0.0, -1.0]);
    }

    #[test]
    fn review_render_stopped_manual_emitter_does_not_burst() {
        let mut system = ParticleSystem::default();
        let effect = EFFECT.replace(
            "minecraft:emitter_rate_instant",
            "minecraft:emitter_rate_manual",
        );
        assert!(system.register_effect(effect.as_bytes()));
        let mut request = request("burst", 0.0);
        request.manual_count = Some(3);
        let id = system.spawn(&request).unwrap();
        system.stop(id);
        system.tick(0.01, &EmptyWorld);
        assert_eq!(system.live_particles(), 0);
    }
}
