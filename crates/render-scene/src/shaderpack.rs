//! Main-world state of the experimental Java shader-pack render mode: which pack the player
//! selected, how loading went, the per-camera opt-in, and the game state packs read through
//! their standard uniforms. Every client build includes the renderer; pack-specific work
//! waits until a pack is selected.

use std::{
    collections::HashMap,
    fmt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use bevy::{
    ecs::system::SystemParam,
    prelude::{Component, Entity, Query, Res, Resource, With},
    render::{extract_component::ExtractComponent, extract_resource::ExtractResource},
};

/// The pack the settings ask for. The render host loads it on a worker whenever `pack` or
/// `revision` changes and reports progress through [`ShaderPackStatus`].
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub struct ShaderPackRequest {
    /// Pack folder or zip; `None` unloads the current pack.
    pub pack: Option<PathBuf>,
    /// Private directory for cached translations; `None` disables the cache.
    pub cache_dir: Option<PathBuf>,
    /// The pack's saved option values (Iris's `<pack>.txt` beside it), read on every load.
    pub options: Option<PathBuf>,
    /// Bumped to reload `pack` from disk. A reload of the shown pack keeps drawing it until
    /// the reloaded pipelines are ready.
    pub revision: u64,
    /// A comparison asks for `pack`, or for Vanilla while that is `None`. Packs it takes off
    /// screen stay loaded until a request without this flag.
    pub preview: bool,
}

/// The [`ShaderPackRequest::revision`] whose load last finished, ready or failed. Written by
/// the render host so a reload can tell when its own load has settled, since reloading the
/// shown pack leaves [`ShaderPackStatus`] at `Ready` throughout. Loads for a comparison never
/// write it.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShaderPackSettledRevision(pub u64);

/// An executable compiler host on platforms where the client is a shared library.
#[derive(Resource, Clone, Debug)]
pub struct ShaderPackCompilerExecutable(pub PathBuf);

/// Diagnostics for programs skipped in a ready pack; empty for a fully supported pack.
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub struct ShaderPackWarnings(pub String);

/// Whether the ready pack asks for far terrain over its finished frame; every other pack runs
/// without any. Means nothing unless [`ShaderPackStatus`] is `Ready`.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShaderPackFarTerrain(pub bool);

/// Load state of the requested pack, written by the render host.
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub enum ShaderPackStatus {
    /// No pack requested.
    #[default]
    Idle,
    /// Translation is running for this pack.
    Loading(PathBuf),
    /// The pack is translated and its programs are ready to bind.
    Ready(PathBuf),
    /// The pack could not be used; cameras stay on Vanilla. `reason` holds one problem per
    /// line, the first summarising the failure.
    Failed { pack: PathBuf, reason: String },
}

impl ShaderPackStatus {
    /// Whether cameras may opt into the loaded pack.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }
}

/// How far the load in progress has translated the pack's programs, shared with its worker.
/// Each load starts a fresh counter, so a superseded worker never reports into the next one.
#[derive(Resource, Clone, Debug, Default)]
pub struct ShaderPackLoadProgress {
    counter: Option<Arc<LoadProgress>>,
    revision: u64,
}

impl ShaderPackLoadProgress {
    /// Replaces the counter with a fresh one for a load that starts now.
    pub fn start(&mut self) -> Arc<LoadProgress> {
        self.finish();
        self.revision = self.revision.wrapping_add(1);
        Arc::clone(self.counter.insert(Arc::default()))
    }

    /// Identifies the latest started load, even when no loading frame was observed.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Stops publishing a completed or cancelled load, leaving late worker updates detached.
    pub fn finish(&mut self) {
        if let Some(counter) = self.counter.take() {
            counter.cancel();
        }
    }

    /// Stops publishing a load that keeps running out of sight.
    pub fn set_aside(&mut self) {
        self.counter = None;
    }

    /// Publishes a load again after [`Self::set_aside`].
    pub fn resume(&mut self, counter: Arc<LoadProgress>) {
        self.counter = Some(counter);
    }

    /// Whether a load is running, including reloads that keep the previous pack drawing.
    #[must_use]
    pub fn is_loading(&self) -> bool {
        self.counter.is_some()
    }

    /// `(translated, programs)` of the active load once it knows its program count.
    #[must_use]
    pub fn programs(&self) -> Option<(u32, u32)> {
        self.counter.as_deref().and_then(LoadProgress::programs)
    }

    /// `(built, pipelines)` of the active load once its GPU build has started.
    #[must_use]
    pub fn pipelines(&self) -> Option<(u32, u32)> {
        self.counter.as_deref().and_then(LoadProgress::pipelines)
    }
}

/// How far a load worker has come, written as it works.
#[derive(Debug, Default)]
pub struct LoadProgress {
    programs: AtomicU64,
    pipelines: AtomicU64,
    cancelled: AtomicBool,
}

/// Packs `done` of `total` into one word; both saturate at `u32::MAX`.
fn pack_counts(done: usize, total: usize) -> u64 {
    let clamp = |count: usize| u64::from(u32::try_from(count).unwrap_or(u32::MAX));
    clamp(done) << 32 | clamp(total)
}

/// The packed `(done, total)`, or `None` while the total is unknown.
fn unpack_counts(packed: u64) -> Option<(u32, u32)> {
    let total = packed as u32;
    (total > 0).then_some(((packed >> 32) as u32, total))
}

impl LoadProgress {
    /// Records `translated` of `programs` done.
    pub fn record(&self, translated: usize, programs: usize) {
        self.programs
            .store(pack_counts(translated, programs), Ordering::Relaxed);
    }

    /// Records `built` of `pipelines` GPU build steps done.
    pub fn record_built(&self, built: usize, pipelines: usize) {
        self.pipelines
            .store(pack_counts(built, pipelines), Ordering::Relaxed);
    }

    /// Counts one more build step done, from any of the threads building the pack's pipelines.
    pub fn add_built(&self) {
        self.pipelines.fetch_add(1 << 32, Ordering::Relaxed);
    }

    /// Signals a retired worker to stop.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Whether the host has completed or replaced this load and the worker should stop.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// `(translated, programs)`, or `None` before the program count is known.
    #[must_use]
    pub fn programs(&self) -> Option<(u32, u32)> {
        unpack_counts(self.programs.load(Ordering::Relaxed))
    }

    /// `(built, pipelines)`, or `None` before the GPU build starts.
    #[must_use]
    pub fn pipelines(&self) -> Option<(u32, u32)> {
        unpack_counts(self.pipelines.load(Ordering::Relaxed))
    }
}

/// Per-camera opt-in: the camera's world passes run through the loaded pack.
#[derive(Component, ExtractComponent, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[extract_app(bevy::render::RenderApp)]
#[require(bevy::render::view::Msaa::Off)]
pub struct ShaderPackRendering;

/// The most biomes [`ShaderPackFrameInputs::sky_biomes`] carries; the Gaussian blend's
/// lighter biomes beyond these are dropped.
pub const SKY_BIOME_SLOTS: usize = 4;
/// The Vanilla categories the loaded pack draws itself on [`ShaderPackRendering`] cameras.
/// Written in the render world by the shader-pack host each frame; the Vanilla terrain,
/// far-terrain passes skip those cameras for what is set. Native actor and hand commands
/// retain only geometry the pack cannot replace and draw it over the completed pack.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShaderPackDrawnCategories {
    /// Terrain: a section the pack has not expanded yet shows nothing, as Iris draws no
    /// unbuilt section, rather than Vanilla-lit terrain or far-terrain tiles.
    pub terrain: bool,
    /// Far terrain: left out of the pack's cameras, unless the pack opts into having it drawn
    /// over its finished frame ([`ShaderPackFarTerrain`]).
    pub far_terrain: bool,
    pub actors: bool,
    pub block_entities: bool,
    pub hand: bool,
}

/// Which render-world views the pack draws a Vanilla category for, for the Vanilla
/// renderers' queue systems.
#[derive(SystemParam)]
pub struct ShaderPackDrawnViews<'w, 's> {
    drawn: Option<Res<'w, ShaderPackDrawnCategories>>,
    cameras: Query<'w, 's, (), With<ShaderPackRendering>>,
}

impl ShaderPackDrawnViews<'_, '_> {
    /// Whether the pack draws the category `which` picks on render-world view `view`.
    #[must_use]
    pub fn replaces(
        &self,
        view: Entity,
        which: impl Fn(&ShaderPackDrawnCategories) -> bool,
    ) -> bool {
        self.drawn.as_deref().is_some_and(which) && self.cameras.contains(view)
    }
}

/// Game state behind the standard Iris uniforms that the render world cannot derive from
/// the view. Published each frame by the app; camera matrices, positions, screen size and
/// frame timing come from the extracted view and render-world clock instead.
#[derive(Resource, ExtractResource, Clone, Copy, Debug, PartialEq)]
#[extract_app(bevy::render::RenderApp)]
pub struct ShaderPackFrameInputs {
    /// Time of day in ticks, `0..24000` (`worldTime`).
    pub world_time: i32,
    /// Whole days elapsed (`worldDay`).
    pub world_day: i32,
    /// Moon phase `0..8` (`moonPhase`).
    pub moon_phase: i32,
    /// Celestial angle as a fraction of a full turn, `0..1`, where 0 is noon (Java's
    /// `getTimeOfDay`); drives `sunAngle`, `shadowAngle` and the celestial positions.
    pub celestial_angle: f32,
    /// Rain level `0..1` (`rainStrength`).
    pub rain_strength: f32,
    /// Thunder level `0..1` (`thunderStrength`).
    pub thunder_strength: f32,
    /// Block and sky light at the eye, each `0..240` in steps of 16 (`eyeBrightness`).
    pub eye_brightness: [i32; 2],
    /// 0 air, 1 water, 2 lava, 3 powder snow (`isEyeInWater`).
    pub eye_medium: i32,
    /// Bedrock biomes around the camera with Java's Gaussian sky and fog blend weights, the
    /// heaviest first; the weights sum to 1 over the used slots and unused slots weigh 0.
    /// The render host derives `skyColor` and `fogColor` from their Java biomes.
    pub sky_biomes: [(u32, f32); SKY_BIOME_SLOTS],
    /// Frozen `frameTimeCounter` in seconds for captures (developer `--frame-time-counter`);
    /// `None` counts real time.
    pub frame_time_counter: Option<f32>,
    /// Fog start and end distances in blocks (`fogStart`, `fogEnd`).
    pub fog_range: [f32; 2],
    /// Render distance in blocks (`far`).
    pub render_distance: f32,
    /// Night vision strength `0..1` (`nightVision`).
    pub night_vision: f32,
    /// Blindness strength `0..1` (`blindness`).
    pub blindness: f32,
    /// Darkness effect strength `0..1` (`darknessFactor`).
    pub darkness: f32,
    /// `block.properties`/`item.properties` id of the main-hand item, -1 when unmapped
    /// (`heldItemId`).
    pub held_item_id: i32,
    /// Light emitted by the main-hand item's block, `0..15` (`heldBlockLightValue`).
    pub held_block_light: i32,
    /// Off-hand counterparts (`heldItemId2`, `heldBlockLightValue2`).
    pub held_item_id2: i32,
    pub held_block_light2: i32,
    /// Player health, hunger and air as fractions `0..1`, -1 when unknown
    /// (`currentPlayerHealth`, `currentPlayerHunger`, `currentPlayerAir`).
    pub player_health: f32,
    pub player_hunger: f32,
    pub player_air: f32,
    /// Bedrock biome id at the camera entity's block, `None` before the world streams; the
    /// biome uniforms (`biome`, `biome_category`, `temperature`, `rainfall`,
    /// `biome_precipitation`) read it through its Java biome.
    pub biome: Option<u32>,
    /// Block Y the biome was sampled at, for the snow line of `biome_precipitation`.
    pub biome_block_y: i32,
    /// Sky dimension: 0 Overworld, 1 Nether, 2 End; selects the pack's `world*` folder.
    pub dimension: i32,
    /// Lowest block Y of the current dimension (`bedrockLevel`, Iris's dimension `minY`).
    pub bedrock_level: i32,
    /// Positive range over which void fog fades; normal worlds use 32, flat worlds use 1.
    pub void_darkness_range: f32,
    /// Local player is sneaking, sprinting, hurt, burning (`is_sneaking` …).
    pub sneaking: bool,
    pub sprinting: bool,
    pub hurt: bool,
    pub on_fire: bool,
    /// Camera is on the ground (`is_on_ground`).
    pub on_ground: bool,
}

impl Default for ShaderPackFrameInputs {
    fn default() -> Self {
        Self {
            world_time: 6000,
            world_day: 0,
            moon_phase: 0,
            celestial_angle: 0.0,
            rain_strength: 0.0,
            thunder_strength: 0.0,
            eye_brightness: [0, 240],
            eye_medium: 0,
            sky_biomes: [(0, 0.0); SKY_BIOME_SLOTS],
            frame_time_counter: None,
            fog_range: [0.0, 256.0],
            render_distance: 256.0,
            night_vision: 0.0,
            blindness: 0.0,
            darkness: 0.0,
            held_item_id: -1,
            held_block_light: 0,
            held_item_id2: -1,
            held_block_light2: 0,
            player_health: -1.0,
            player_hunger: -1.0,
            player_air: -1.0,
            biome: None,
            biome_block_y: 64,
            dimension: 0,
            bedrock_level: 0,
            void_darkness_range: 32.0,
            sneaking: false,
            sprinting: false,
            hurt: false,
            on_fire: false,
            on_ground: true,
        }
    }
}

/// The effects the loaded pack draws itself on [`ShaderPackRendering`] cameras, through its
/// own programs or not at all (`clouds=off`); the Vanilla renderers leave them out of those
/// views. Written in the render world by the pack host.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShaderPackEffects {
    pub particles_opaque: bool,
    pub particles_translucent: bool,
    pub particles_additive: bool,
    pub weather: bool,
    pub lightning: bool,
    pub clouds: bool,
    /// The block selection outline.
    pub selection: bool,
    /// Block cracks; selection highlights follow `selection`.
    pub cracks: bool,
}

/// Which render-world views the pack draws an effect for, for the Vanilla renderers' queue
/// systems.
#[derive(SystemParam)]
pub struct ShaderPackDrawnEffects<'w, 's> {
    effects: Option<Res<'w, ShaderPackEffects>>,
    cameras: Query<'w, 's, (), With<ShaderPackRendering>>,
}

impl ShaderPackDrawnEffects<'_, '_> {
    /// Whether the pack draws the effect `which` picks on render-world view `view`.
    #[must_use]
    pub fn replaces(&self, view: Entity, which: impl Fn(&ShaderPackEffects) -> bool) -> bool {
        self.effects.as_deref().is_some_and(which) && self.cameras.contains(view)
    }
}

/// Resolves a Bedrock identifier (`minecraft:ender_crystal`) to the loaded pack's id.
pub type ShaderPackIdLookup = Arc<dyn Fn(&str) -> Option<i32> + Send + Sync>;

/// The loaded pack's `entity.properties` and `item.properties` ids by Bedrock identifier,
/// through the pinned Java mapping. Published by the render host when a pack loads (empty
/// without one); the app reads it to fill [`ShaderPackActorIds`] and the held-item ids.
#[derive(Resource, Clone, Default)]
pub struct ShaderPackIdMaps {
    entity: Option<ShaderPackIdLookup>,
    item: Option<ShaderPackIdLookup>,
    /// Changes whenever the lookups do.
    pub revision: u64,
}

impl ShaderPackIdMaps {
    #[must_use]
    pub fn new(entity: ShaderPackIdLookup, item: ShaderPackIdLookup, revision: u64) -> Self {
        Self {
            entity: Some(entity),
            item: Some(item),
            revision,
        }
    }

    /// The pack's `entityId` of a Bedrock entity identifier.
    #[must_use]
    pub fn entity_id(&self, bedrock_identifier: &str) -> Option<i32> {
        self.entity.as_ref()?(bedrock_identifier)
    }

    /// The pack's item id (`heldItemId`, `currentRenderedItemId`) of a Bedrock item identifier.
    #[must_use]
    pub fn item_id(&self, bedrock_identifier: &str) -> Option<i32> {
        self.item.as_ref()?(bedrock_identifier)
    }

    /// Whether a pack's maps are loaded.
    #[must_use]
    pub fn is_loaded(&self) -> bool {
        self.entity.is_some()
    }
}

impl fmt::Debug for ShaderPackIdMaps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShaderPackIdMaps")
            .field("loaded", &self.is_loaded())
            .field("revision", &self.revision)
            .finish()
    }
}

/// The pack's `entityId` of every actor the rig renders, by runtime id; actors absent read
/// Iris's -1. Published each frame by the app while a pack is loaded.
#[derive(Resource, ExtractResource, Clone, Debug, Default, PartialEq, Eq)]
#[extract_app(bevy::render::RenderApp)]
pub struct ShaderPackActorIds {
    pub by_runtime_id: HashMap<u64, i32>,
}

impl ShaderPackActorIds {
    /// The `entityId` of the actor with `runtime_id`.
    #[must_use]
    pub fn entity_id(&self, runtime_id: u64) -> i32 {
        self.by_runtime_id.get(&runtime_id).copied().unwrap_or(-1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::{system::RunSystemOnce, world::World};

    #[test]
    fn only_pack_cameras_skip_the_terrain_the_pack_draws() {
        let mut world = World::new();
        let pack_view = world.spawn(ShaderPackRendering).id();
        let vanilla_view = world.spawn_empty().id();
        let skips = |world: &mut World| {
            world
                .run_system_once(move |pack: ShaderPackDrawnViews| {
                    [pack_view, vanilla_view].map(|view| pack.replaces(view, |d| d.terrain))
                })
                .unwrap()
        };
        assert_eq!(skips(&mut world), [false, false], "no pack loaded");
        world.insert_resource(ShaderPackDrawnCategories {
            terrain: true,
            ..Default::default()
        });
        assert_eq!(skips(&mut world), [true, false]);
        world.insert_resource(ShaderPackDrawnCategories::default());
        assert_eq!(
            skips(&mut world),
            [false, false],
            "a pack without terrain keeps the Vanilla terrain it composites"
        );
    }

    #[test]
    fn each_load_reports_its_own_program_progress() {
        let mut progress = ShaderPackLoadProgress::default();
        assert_eq!(progress.programs(), None, "nothing loading");
        assert!(!progress.is_loading());
        let first = progress.start();
        assert!(progress.is_loading());
        assert_eq!(progress.programs(), None, "program count not known yet");
        first.record(0, 40);
        first.record(12, 40);
        assert_eq!(progress.programs(), Some((12, 40)));
        let first_revision = progress.revision();
        let second = progress.start();
        assert!(first.is_cancelled());
        assert!(!second.is_cancelled());
        assert_ne!(progress.revision(), first_revision);
        let second_revision = progress.revision();
        first.record(40, 40);
        assert_eq!(
            progress.programs(),
            None,
            "the superseded load reports elsewhere"
        );
        second.record(3, 7);
        assert_eq!(progress.programs(), Some((3, 7)));
        progress.finish();
        assert!(second.is_cancelled());
        assert_eq!(progress.revision(), second_revision);
        second.record(7, 7);
        assert!(!progress.is_loading());
        assert_eq!(progress.programs(), None);
    }

    #[test]
    fn built_pipelines_count_from_every_building_thread() {
        let mut progress = ShaderPackLoadProgress::default();
        let load = progress.start();
        load.record(3, 9);
        load.record_built(1, 40);
        assert_eq!(progress.pipelines(), Some((1, 40)));
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| (0..8).for_each(|_| load.add_built()));
            }
        });
        assert_eq!(progress.pipelines(), Some((33, 40)));
        assert_eq!(progress.programs(), Some((3, 9)));
    }
}
