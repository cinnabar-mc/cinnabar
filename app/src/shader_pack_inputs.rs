//! Publishes the game state behind the standard Iris uniforms for the experimental shader-pack
//! render mode. Every value is read from the authority the vanilla renderer and HUD already use;
//! fields without a Cinnabar source keep [`ShaderPackFrameInputs::default`].

use bevy::{
    prelude::{
        App, DetectChanges, DetectChangesMut, IntoScheduleConfigs, Local, Plugin, Query, Res,
        ResMut, Resource, SystemCondition, Time, Transform, Update, With,
    },
    time::Real,
};
use chunk_pipeline::WorldStream;
use client_interaction::movement::LocalPhysicsController;
use client_presentation::{
    camera::{FlyCamera, ServerCameraView, VisionEffects},
    environment::{WorldClock, visual_world_time},
    local_player::LocalPlayerFrameSet,
};
use client_shell::ui_resources::UiRuntimeResource;
use meshing::CameraMedium;
use protocol::NetworkItemStack;
use render_model::celestial;
use render_scene::{
    ActorRenderFrame, AtmosphereFrame, ChunkRenderQueue, SkyKind, WorldLighting,
    shaderpack::{
        SKY_BIOME_SLOTS, ShaderPackActorIds, ShaderPackFrameInputs, ShaderPackIdMaps,
        ShaderPackRequest, ShaderPackStatus,
    },
};
use std::sync::Arc;

use crate::environment::{
    CameraMediumState, ClientPartEnvironment, FixedTime, VisualTimeOverride, rendered_clock,
    update_atmosphere_frame,
};
use session_world::ClientWorld;

#[cfg(test)]
mod time_override_tests;

/// Highest block or sky light level; light is stored in one nibble.
const MAX_LIGHT_LEVEL: u8 = 15;
/// Iris scales each light level by 16, so `eyeBrightness` spans `0..=240`.
const EYE_BRIGHTNESS_PER_LEVEL: i32 = 16;
/// Length of the lunar cycle in days; the phase advances once per day.
const MOON_PHASES: i64 = 8;
/// Java blends biome sky and fog colours with these Gaussian weights, one per quart (four
/// blocks) along each axis; a sample's weight interpolates between neighbouring entries by
/// the camera's place within its quart.
const BIOME_BLEND_KERNEL: [f32; 7] = [0.0, 1.0, 4.0, 6.0, 4.0, 1.0, 0.0];
/// Quarts sampled per axis around the camera.
const BIOME_BLEND_SPAN: usize = 6;
/// Blocks per quart, the resolution Java stores biomes at.
const QUART_BLOCKS: i32 = 4;

/// Developer-only `--frame-time-counter` pin: `frameTimeCounter` frozen at this many
/// seconds so animations driven by it (BSL's clouds) match a reference capture.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq)]
pub(crate) struct FrameTimeCounterPin(pub(crate) Option<f32>);

/// Samples the game for [`ShaderPackFrameInputs`] only while a pack requests it.
pub(crate) struct ShaderPackInputsPlugin;

impl Plugin for ShaderPackInputsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ShaderPackFrameInputs>()
            .init_resource::<FrameTimeCounterPin>()
            .init_resource::<ShaderPackIdMaps>()
            .init_resource::<ShaderPackActorIds>()
            .add_systems(
                Update,
                (
                    publish_frame_inputs
                        .after_ignore_deferred(update_atmosphere_frame)
                        .after(LocalPlayerFrameSet::Interaction)
                        .run_if(shader_work_pending.and_then(shader_inputs_sampled)),
                    publish_dimension
                        .after_ignore_deferred(update_atmosphere_frame)
                        .run_if(shader_work_pending.and_then(requested_pack_failed)),
                    reset_dimension.run_if(dimension_outlived_request),
                    publish_actor_ids.run_if(shader_work_pending.and_then(actor_ids_published)),
                    mesh_like_java_for_shader_packs
                        .run_if(shader_work_pending.and_then(java_meshing_may_change)),
                ),
            );
    }
}

/// Keeps sampling and the final native-meshing/id reset inside the pack lifecycle.
fn shader_work_pending(
    request: Option<Res<ShaderPackRequest>>,
    status: Option<Res<ShaderPackStatus>>,
    ids: Res<ShaderPackIdMaps>,
    actors: Res<ShaderPackActorIds>,
) -> bool {
    request.is_some_and(|request| request.pack.is_some())
        || status
            .is_some_and(|status| status.is_ready() || (status.is_changed() && !status.is_added()))
        || ids.is_loaded()
        || !actors.by_runtime_id.is_empty()
}

/// Whether the requested pack currently falls back to Vanilla after a load failure.
fn pack_failed(request: &ShaderPackRequest, status: Option<&ShaderPackStatus>) -> bool {
    matches!(
        (status, &request.pack),
        (Some(ShaderPackStatus::Failed { pack, .. }), Some(requested)) if pack == requested
    )
}

/// Samples shader-only world data while a pack is requested, including its initial load,
/// unless that pack failed.
fn shader_inputs_sampled(
    request: Option<Res<ShaderPackRequest>>,
    status: Option<Res<ShaderPackStatus>>,
) -> bool {
    request
        .is_some_and(|request| request.pack.is_some() && !pack_failed(&request, status.as_deref()))
}

/// A failed pack only needs the current dimension to select its next result.
fn requested_pack_failed(
    request: Option<Res<ShaderPackRequest>>,
    status: Option<Res<ShaderPackStatus>>,
) -> bool {
    request.is_some_and(|request| pack_failed(&request, status.as_deref()))
}

/// Publishes the active dimension so the loader can select a cached result or start a build.
fn publish_dimension(client_world: Res<ClientWorld>, mut inputs: ResMut<ShaderPackFrameInputs>) {
    let Some(stream) = client_world.stream() else {
        return;
    };
    let dimension = SkyKind::from_dimension(stream.current_dimension()) as i32;
    if inputs.dimension != dimension {
        inputs.dimension = dimension;
    }
}

/// Whether shaders are off but the dimension retained for their last pack remains. A comparison
/// showing Vanilla still holds packs built for it.
fn dimension_outlived_request(
    request: Option<Res<ShaderPackRequest>>,
    inputs: Res<ShaderPackFrameInputs>,
) -> bool {
    inputs.dimension != ShaderPackFrameInputs::default().dimension
        && request.is_none_or(|request| request.pack.is_none() && !request.preview)
}

/// Forgets the retained dimension once, so a pack enabled later never builds for a world the
/// player already left.
fn reset_dimension(mut inputs: ResMut<ShaderPackFrameInputs>) {
    inputs.dimension = ShaderPackFrameInputs::default().dimension;
}

/// Actor ids follow a loaded pack's maps, and clear once after it unloads.
fn actor_ids_published(ids: Res<ShaderPackIdMaps>, actor_ids: Res<ShaderPackActorIds>) -> bool {
    ids.is_loaded() || *actor_ids != ShaderPackActorIds::default()
}

/// Java meshing follows a ready pack, so it is re-evaluated while one is ready and whenever
/// the load status changes.
fn java_meshing_may_change(status: Option<Res<ShaderPackStatus>>) -> bool {
    status.is_some_and(|status| status.is_ready() || (status.is_changed() && !status.is_added()))
}

/// Bedrock blocks Java fills with water (`seagrass`, `kelp` and `kelp_plant`, `bubble_column`
/// have a water fluid state), so Java draws no water faces toward them.
const JAVA_WATER_FILLED: [&str; 3] = [
    "minecraft:seagrass",
    "minecraft:kelp",
    "minecraft:bubble_column",
];

/// The water-filled network values last resolved, keyed by session and block-name revision.
type ResolvedWaterFilled = ((u64, u64), std::sync::Arc<[u32]>);

/// Meshes the way Java draws while a shader pack is loaded, as Iris renders it: leaves as
/// Java's fancy leaves (every leaf cutout, none opaque) and no water faces toward the blocks
/// Java fills with water; Bedrock's opaque deep leaves and water faces otherwise.
fn mesh_like_java_for_shader_packs(
    status: Option<Res<ShaderPackStatus>>,
    mut client_world: ResMut<ClientWorld>,
    mut resolved: Local<Option<ResolvedWaterFilled>>,
    queue: Option<ResMut<ChunkRenderQueue>>,
) {
    let ready = status.as_deref().is_some_and(ShaderPackStatus::is_ready);
    let Some(stream) = client_world.stream() else {
        return;
    };
    let wanted = ready.then(|| {
        let authority = stream.authority();
        // The name index fills in after join, and a new session brings new ids.
        let key = (
            authority.actor_session_id(),
            authority.block_name_revision(),
        );
        match &*resolved {
            Some((resolved_key, ids)) if *resolved_key == key => ids.clone(),
            _ => {
                let mut ids: Vec<u32> = JAVA_WATER_FILLED
                    .iter()
                    .flat_map(|name| authority.block_ids_for_name(name))
                    .copied()
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                let ids: std::sync::Arc<[u32]> = ids.into();
                *resolved = Some((key, ids.clone()));
                ids
            }
        }
    });
    // Borrowed mutably only on a change, so the world is not marked changed every frame.
    if stream.java_meshing() != wanted.as_deref()
        && let Some(stream) = client_world.stream_mut()
    {
        stream.set_java_meshing(wanted, web_time::Instant::now());
        if let Some(mut queue) = queue {
            queue.discard_resource_work();
        }
    }
}

/// The rendered clock, atmosphere frame and lightmap inputs the vanilla sky draws from.
type EnvironmentSources<'w> = (
    Res<'w, WorldClock>,
    Option<Res<'w, FixedTime>>,
    Option<Res<'w, VisualTimeOverride>>,
    Option<Res<'w, ClientPartEnvironment>>,
    Res<'w, Time<Real>>,
    Res<'w, AtmosphereFrame>,
    Res<'w, WorldLighting>,
    Res<'w, CameraMediumState>,
);

/// World stream, local-player authority, HUD state, camera-selected status effects and the
/// capture pin.
type PlayerSources<'w> = (
    Res<'w, ClientWorld>,
    Res<'w, client_state::PlayerRuntime>,
    Res<'w, UiRuntimeResource>,
    Res<'w, VisionEffects>,
    Option<Res<'w, ServerCameraView>>,
    Option<Res<'w, LocalPhysicsController>>,
    Res<'w, FrameTimeCounterPin>,
);

type BiomeGrid = [[[Option<u32>; BIOME_BLEND_SPAN]; BIOME_BLEND_SPAN]; BIOME_BLEND_SPAN];

/// The biomes sampled around the camera, re-read only when the camera or its terrain changes.
#[derive(Default)]
struct CameraSamples {
    feet_biome: chunk_pipeline::TerrainSampleCache<[u32; 3], Option<u32>>,
    grid: chunk_pipeline::TerrainSampleCache<[i64; 3], Arc<BiomeGrid>>,
    sky_biomes: chunk_pipeline::TerrainSampleCache<[u32; 3], [(u32, f32); SKY_BIOME_SLOTS]>,
}

/// Rebuilds the inputs from defaults and replaces the resource only when a value changed, so
/// an idle frame raises no change tick.
fn publish_frame_inputs(
    environment: EnvironmentSources,
    player: PlayerSources,
    cameras: Query<&Transform, With<FlyCamera>>,
    ids: Res<ShaderPackIdMaps>,
    mut inputs: ResMut<ShaderPackFrameInputs>,
    mut samples: Local<CameraSamples>,
) {
    let (clock, fixed_time, visual_time, client_part, time, frame, lighting, medium) = environment;
    let (client_world, player_runtime, ui, vision, server_camera, physics, pin) = player;
    let mut next = ShaderPackFrameInputs {
        frame_time_counter: pin.0,
        dimension: inputs.dimension,
        ..ShaderPackFrameInputs::default()
    };

    // Same clock as the vanilla atmosphere draws with.
    let clock = rendered_clock(
        *clock,
        fixed_time.as_deref(),
        visual_time.as_deref(),
        client_part.as_deref(),
    );
    let day = DayClock::at(visual_world_time(clock, time.elapsed_secs_f64()));
    next.world_time = day.world_time;
    next.world_day = day.world_day;
    next.moon_phase = day.moon_phase;
    next.celestial_angle = day.celestial_angle;

    let frame = *frame;
    next.rain_strength = frame.rain_level();
    next.thunder_strength = frame.thunder_level();
    next.fog_range = [frame.fog_start(), frame.fog_end()];
    next.eye_medium = eye_medium(medium.0);

    // Lightmap inputs already apply the camera's effect capability and the Darkness setting.
    next.night_vision = lighting.0.night_vision;
    next.darkness = lighting.0.darkness;
    next.blindness = server_camera
        .as_deref()
        .map_or(*vision, |camera| vision.for_camera(camera))
        .blindness;

    let hud = ui.hud();
    if let Some(health) = hud
        .health()
        .and_then(|stat| fraction(stat.current(), stat.maximum()))
    {
        next.player_health = health;
    }
    if let Some(hunger) = hud
        .hunger()
        .and_then(|stat| fraction(stat.current(), stat.maximum()))
    {
        next.player_hunger = hunger;
    }
    if let Some(air) = ui
        .gameplay_hud()
        .air_ticks()
        .and_then(|(air, maximum)| fraction(air, maximum))
    {
        next.player_air = air;
    }

    let physics = physics.as_deref();
    let (sneaking, sprinting) = physics
        .and_then(LocalPhysicsController::latest_sneak_sprint)
        .unwrap_or_default();
    next.sneaking = sneaking;
    next.sprinting = sprinting;

    if let Some(stream) = client_world.stream() {
        next.dimension = SkyKind::from_dimension(stream.current_dimension()) as i32;
        let camera = cameras.single().ok().copied();
        let camera_position = camera.map(|transform| transform.translation.to_array());
        let eye = physics
            .and_then(|physics| physics.render_eye_position())
            .or(camera_position);
        let feet = physics
            .and_then(|physics| physics.render_feet_position())
            .or(camera_position);
        publish_world_inputs(&mut next, stream, eye, feet, &mut samples.feet_biome);
        if let Some(camera) = camera {
            publish_camera_inputs(&mut next, stream, &camera, &mut samples);
        }
        if let Some(actor) = stream.authority().actor(stream.local_player_runtime_id()) {
            next.hurt = actor.status.hurt_time > 0;
            next.on_fire = actor.is_on_fire();
            if let Some(on_ground) = actor.on_ground {
                next.on_ground = on_ground;
            }
        }
        if let Some(state) = physics.and_then(|physics| physics.state()) {
            next.on_ground = state.on_ground;
        }
        let main_hand = player_runtime.selected_stack();
        next.held_item_id = held_item_id(stream, &ids, main_hand);
        next.held_block_light = held_block_light(stream, main_hand);
        let off_hand = ui.local_offhand_stack(&player_runtime);
        next.held_item_id2 = held_item_id(stream, &ids, off_hand);
        next.held_block_light2 = held_block_light(stream, off_hand);
    }

    inputs.set_if_neq(next);
}

/// Fills the values sampled from the world around the player: light at the eye, the biome at
/// the feet, and the render distance.
fn publish_world_inputs(
    next: &mut ShaderPackFrameInputs,
    stream: &WorldStream,
    eye: Option<[f32; 3]>,
    feet: Option<[f32; 3]>,
    feet_biome: &mut chunk_pipeline::TerrainSampleCache<[u32; 3], Option<u32>>,
) {
    next.render_distance = stream.render_distance_blocks();
    if let Some(range) = stream.dimension_range(stream.current_dimension()) {
        next.bedrock_level = range.base_sub_chunk_y * world::SUB_CHUNK_SIDE as i32;
    }
    if let Some(light) = eye.and_then(|eye| stream.solved_light_at(eye)) {
        next.eye_brightness = eye_brightness(light);
    }
    let Some(feet) = feet else {
        return;
    };
    next.biome = feet_biome.sample(stream, feet.map(f32::to_bits), |stream, _| {
        stream.camera_biome_id(feet)
    });
    next.biome_block_y = feet[1].floor() as i32;
}

/// Fills the values sampled around the rendered camera: the biomes Java blends the sky and
/// fog colours over.
fn publish_camera_inputs(
    next: &mut ShaderPackFrameInputs,
    stream: &WorldStream,
    camera: &Transform,
    samples: &mut CameraSamples,
) {
    let position = camera.translation.to_array();
    next.sky_biomes = samples.sky(stream, position, |block| {
        stream.camera_biome_id(block.map(|v| v as f32))
    });
}

impl CameraSamples {
    /// A stationary camera also reuses its weights. Both entries expire on terrain changes.
    fn sky(
        &mut self,
        stream: &WorldStream,
        position: [f32; 3],
        biome_at: impl Fn([i32; 3]) -> Option<u32>,
    ) -> [(u32, f32); SKY_BIOME_SLOTS] {
        self.sky_biomes
            .sample(stream, position.map(f32::to_bits), |stream, _| {
                blend_sky(position, |base| {
                    self.grid
                        .sample(stream, base, |_, base| sample_grid(*base, biome_at))
                })
            })
    }
}

/// Read zero-weight edge cells too, since a later position in this quart can use them.
fn sample_grid(base: [i64; 3], biome_at: impl Fn([i32; 3]) -> Option<u32>) -> Arc<BiomeGrid> {
    let block = |axis: usize, offset: usize| -> Option<i32> {
        base[axis]
            .checked_add(offset as i64 - 2)?
            .checked_mul(i64::from(QUART_BLOCKS))?
            .try_into()
            .ok()
    };
    Arc::new(std::array::from_fn(|x| {
        std::array::from_fn(|y| {
            std::array::from_fn(|z| biome_at([block(0, x)?, block(1, y)?, block(2, z)?]))
        })
    }))
}

/// Direct sampling for comparison with a moving camera.
#[cfg(test)]
fn sky_biomes(
    position: [f32; 3],
    biome_at: impl Fn([i32; 3]) -> Option<u32>,
) -> [(u32, f32); SKY_BIOME_SLOTS] {
    blend_sky(position, |base| sample_grid(base, biome_at))
}

/// Recompute fractional weights in the original traversal order, including ties.
fn blend_sky(
    position: [f32; 3],
    grid_at: impl FnOnce([i64; 3]) -> Arc<BiomeGrid>,
) -> [(u32, f32); SKY_BIOME_SLOTS] {
    if !position.iter().all(|value| value.is_finite()) {
        return [(0, 0.0); SKY_BIOME_SLOTS];
    }
    // The kernel centres on the position shifted back half a quart, in quarts.
    let axes = position.map(|v| {
        let quart = (v - QUART_BLOCKS as f32 * 0.5) / QUART_BLOCKS as f32;
        let base = quart.floor();
        let fraction = quart - base;
        let weights: [f32; BIOME_BLEND_SPAN] = std::array::from_fn(|i| {
            BIOME_BLEND_KERNEL[i + 1]
                + fraction * (BIOME_BLEND_KERNEL[i] - BIOME_BLEND_KERNEL[i + 1])
        });
        (base as i64, weights)
    });
    let grid = grid_at(axes.map(|(base, _)| base));
    let mut totals: Vec<(u32, f32)> = Vec::new();
    for (x, plane) in grid.iter().enumerate() {
        for (y, row) in plane.iter().enumerate() {
            for (z, &cell) in row.iter().enumerate() {
                let quart = [x, y, z];
                let weight: f32 = (0..3).map(|axis| axes[axis].1[quart[axis]]).product();
                if weight <= 0.0 {
                    continue;
                }
                let Some(biome) = cell else {
                    continue;
                };
                match totals.iter_mut().find(|(id, _)| *id == biome) {
                    Some((_, total)) => *total += weight,
                    None => totals.push((biome, weight)),
                }
            }
        }
    }
    totals.sort_by(|a, b| b.1.total_cmp(&a.1));
    totals.truncate(SKY_BIOME_SLOTS);
    let sum: f32 = totals.iter().map(|(_, w)| w).sum();
    let mut slots = [(0, 0.0); SKY_BIOME_SLOTS];
    for (slot, (biome, weight)) in slots.iter_mut().zip(totals) {
        *slot = (biome, weight / sum);
    }
    slots
}

/// The pack's `entityId` of every actor the rig renders this frame, by runtime id.
fn publish_actor_ids(
    ids: Res<ShaderPackIdMaps>,
    frame: Res<ActorRenderFrame>,
    client_world: Res<ClientWorld>,
    mut actor_ids: ResMut<ShaderPackActorIds>,
) {
    let mut next = ShaderPackActorIds::default();
    if let (true, Some(stream)) = (ids.is_loaded(), client_world.stream()) {
        for entry in frame.rig.manifest.iter() {
            let runtime_id = entry.identity.runtime_id;
            let Some(actor) = stream.authority().actor(runtime_id) else {
                continue;
            };
            let identifier = match &actor.kind {
                protocol::ActorKind::Player { .. } => {
                    assets::facts::VanillaEntity::Player.identifier()
                }
                protocol::ActorKind::Entity { identifier } => identifier,
            };
            if let Some(id) = ids.entity_id(identifier) {
                next.by_runtime_id.insert(runtime_id, id);
            }
        }
    }
    actor_ids.set_if_neq(next);
}

/// `heldItemId` for a held stack: the pack's `item.properties` id of its Bedrock item through
/// the Java mapping, -1 when the hand is empty or the item is unmapped.
fn held_item_id(
    stream: &WorldStream,
    ids: &ShaderPackIdMaps,
    stack: Option<&NetworkItemStack>,
) -> i32 {
    stack
        .and_then(|stack| stream.authority().item_identifier(stack.network_id))
        .and_then(|identifier| ids.item_id(&identifier))
        .unwrap_or(-1)
}

/// Light the held stack's block emits, `0..=15`; 0 for empty hands, items that place no block
/// (Bedrock sends block runtime id 0 for those) and states missing from the block registry.
fn held_block_light(stream: &WorldStream, stack: Option<&NetworkItemStack>) -> i32 {
    stack
        .and_then(|stack| {
            client_interaction::block_use::held_block_store_id(stream, stack.block_runtime_id)
        })
        .and_then(|runtime_id| {
            stream
                .runtime_assets()
                .resolve_known(stream.network_id_mode(), runtime_id)
        })
        .map_or(0, |block| i32::from(block.light_properties().emission()))
}

/// The pack-visible clock derived from one absolute Bedrock tick.
#[derive(Clone, Copy, Debug, PartialEq)]
struct DayClock {
    /// Tick within the current day, `0..24000`.
    world_time: i32,
    /// Whole days elapsed, saturated to `i32`.
    world_day: i32,
    /// Moon phase `0..8`.
    moon_phase: i32,
    /// Fraction of a turn with 0 at noon, as Java's `getTimeOfDay`.
    celestial_angle: f32,
}

impl DayClock {
    /// Splits an absolute tick into time of day, day count, moon phase and celestial angle.
    /// Non-finite ticks read as tick 0; negative ticks count back from day 0.
    fn at(absolute_ticks: f64) -> Self {
        let ticks = if absolute_ticks.is_finite() {
            absolute_ticks.floor() as i64
        } else {
            0
        };
        let day_ticks = i64::from(world::TICKS_PER_DAY);
        let day = ticks.div_euclid(day_ticks);
        Self {
            world_time: ticks.rem_euclid(day_ticks) as i32,
            world_day: day.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            moon_phase: day.rem_euclid(MOON_PHASES) as i32,
            celestial_angle: celestial::celestial_angle(absolute_ticks),
        }
    }
}

/// Iris `eyeBrightness` from `(block, sky)` light levels: each level times 16, at most 240.
fn eye_brightness((block, sky): (u8, u8)) -> [i32; 2] {
    [block, sky].map(|level| i32::from(level.min(MAX_LIGHT_LEVEL)) * EYE_BRIGHTNESS_PER_LEVEL)
}

/// Iris `isEyeInWater`: 0 air, 1 water, 2 lava, 3 powder snow.
fn eye_medium(medium: CameraMedium) -> i32 {
    match medium {
        CameraMedium::Air => 0,
        CameraMedium::Water => 1,
        CameraMedium::Lava => 2,
        CameraMedium::PowderSnow => 3,
    }
}

/// `current / maximum` clamped to `0..=1`; `None` without a positive maximum.
fn fraction(current: u16, maximum: u16) -> Option<f32> {
    (maximum > 0).then(|| (f32::from(current) / f32::from(maximum)).min(1.0))
}

#[cfg(test)]
#[test]
fn sky_grid_reuses_quarts_but_reweights_edges_and_expires_on_dimension_change() {
    let stream_in = |dimension| {
        WorldStream::new(protocol::WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        })
    };
    let stream = stream_in(SkyKind::Nether as i32);
    let mut samples = CameraSamples::default();
    let calls = std::cell::Cell::new(0);
    let biome = |[x, y, z]: [i32; 3]| (y >= 0).then_some(u32::from(x + z >= 0));
    let read = |block| {
        calls.set(calls.get() + 1);
        biome(block)
    };
    let first = [-2., 2., 2.];
    let second = [1.75, 3., 2.];
    let a = samples.sky(&stream, first, read);
    let b = samples.sky(&stream, second, read);
    assert_ne!(a, b);
    assert_eq!(a, sky_biomes(first, biome));
    assert_eq!(b, sky_biomes(second, biome));
    assert_eq!(calls.get(), BIOME_BLEND_SPAN.pow(3));
    let boundary = [2., 3., 2.];
    assert_eq!(
        samples.sky(&stream, boundary, read),
        sky_biomes(boundary, biome)
    );
    assert_eq!(calls.get(), 2 * BIOME_BLEND_SPAN.pow(3));
    samples.sky(&stream_in(SkyKind::End as i32), boundary, read);
    assert_eq!(calls.get(), 3 * BIOME_BLEND_SPAN.pow(3));
}

#[cfg(test)]
#[test]
fn terrain_edits_expire_both_the_grid_and_the_stationary_blend() {
    let (mut world, _capture) = crate::block_use::published_tests::fixture();
    let mut client = world.resource_mut::<ClientWorld>();
    let stream = client.stream_mut().unwrap();
    let mut samples = CameraSamples::default();
    let eye = [4.5, 2.5, 8.5];
    assert_eq!(samples.sky(stream, eye, |_| Some(7))[0], (7, 1.));
    let next = stream.committed_sequence() + 1;
    let update = protocol::BlockUpdateEvent {
        dimension: stream.current_dimension(),
        position: [4, 2, 6],
        layer: 0,
        network_id: stream.air_block_id(),
    };
    stream
        .submit(next, protocol::WorldEvent::BlockUpdates(vec![update]))
        .unwrap();
    test_time::eventually("terrain edit", || {
        stream.poll(eye, 0);
        stream.committed_sequence() >= next
    });
    assert_eq!(samples.sky(stream, eye, |_| Some(8))[0], (8, 1.));
}

#[cfg(test)]
mod tests;
