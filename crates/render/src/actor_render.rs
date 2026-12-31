use crate::queue_writes::ProfiledQueue as _;
use bevy::prelude::IntoScheduleConfigs;
use bevy::render::GpuResourceAppExt;
use bevy::render::render_phase::AddRenderCommand;
use bevy::render::render_resource::ShaderType;

use std::mem::size_of;
mod artwork;
pub(crate) mod bindings;
mod bones;
mod dissolve;
pub(crate) mod hand_layers;
pub(crate) mod masks;
pub(crate) mod motion;
pub(crate) mod phase;
pub(crate) mod pipeline;
mod plan;
#[cfg(feature = "publication-test-support")]
pub(crate) mod publication_test_support;
pub(crate) mod shaderpack_source;
mod skin_faces;
mod skins;
use crate::gpu_allocation;
use artwork::{GpuArtwork, draw_spans};
use bindings::{MaterialClass, prepare_actor_bind_group};
use phase::{DrawActorCommands, DrawTransparentActorCommands, queue_actors};
use pipeline::*;
use skins::GpuSkinArrays;

use bevy::{
    asset::{AssetId, load_internal_asset, uuid_handle},
    core_pipeline::core_3d::{
        CORE_3D_DEPTH_FORMAT, Opaque3d, Opaque3dBatchSetKey, Opaque3dBinKey, Transparent3d,
    },
    ecs::{
        query::ROQueryItem,
        system::{
            SystemParam, SystemParamItem,
            lifetimeless::{Read, SRes},
        },
    },
    prelude::{
        App, Assets, BevyError, Commands, Entity, FromWorld, Handle, Msaa, Plugin, Query, Res,
        ResMut, Resource, Result, Shader, Vec3, World, default,
    },
    render::{
        Render, RenderApp, RenderStartup, RenderSystems,
        render_phase::{
            BinnedRenderPhaseType, CachedRenderPipelinePhaseItem, DrawFunctions, InputUniformIndex,
            PhaseItemExtraIndex, RenderCommand, RenderCommandResult, TrackedRenderPass,
            ViewBinnedRenderPhases, ViewSortedRenderPhases,
        },
        render_resource::{
            AddressMode, BindGroup, BindGroupEntry, BindGroupLayoutDescriptor,
            BindGroupLayoutEntry, BindingResource, BindingType, Buffer, BufferBindingType,
            BufferDescriptor, BufferId, BufferSize, BufferUsages, CachedRenderPipelineId,
            Canonical, ColorTargetState, ColorWrites, CommandEncoderDescriptor, CompareFunction,
            DepthStencilState, Extent3d, FilterMode, FragmentState, PipelineCache,
            RenderPassColorAttachment, RenderPassDescriptor, RenderPipeline,
            RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor, ShaderStages,
            Specializer, SpecializerKey, TexelCopyBufferLayout, TexelCopyTextureInfo, Texture,
            TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
            TextureView, TextureViewDescriptor, TextureViewDimension, Variants, VertexState,
        },
        renderer::{RenderDevice, RenderQueue},
        sync_world::MainEntity,
        view::{ExtractedView, ViewUniform, ViewUniformOffset, ViewUniforms},
    },
};
use render_model::ActorRigVertex;
use {render_model::ActorGpuInstance, render_scene::ActorRenderFrame};

const ACTOR_SHADER_HANDLE: Handle<Shader> = uuid_handle!("09d34708-6fd4-4c65-b27e-ce22f172cc73");
const ACTOR_SOLID_SHADER_HANDLE: Handle<Shader> =
    uuid_handle!("1a1e7940-9824-4402-b0bd-00e934943ae2");
const ACTOR_RIG_SHADER_HANDLE: Handle<Shader> =
    uuid_handle!("5b1f0c6e-2f4e-4c55-9a43-7c1d2e8b9f30");

/// Registers `render::actor_rig`, the rig skinning the actor and hand passes share.
pub(crate) fn load_rig_shader(app: &mut App) {
    let (id, shader) = rig_shader_asset();
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(id, shader)
        .expect("the rig uses a stable shader ID");
}

/// Builds the shared rig module for a renderer-owned shader cache.
pub(crate) fn rig_shader_asset() -> (AssetId<Shader>, Shader) {
    crate::shader_asset::internal_shader_asset!(
        ACTOR_RIG_SHADER_HANDLE,
        "actor_rig.wesl",
        crate::shader_safety::from_wesl
    )
}

#[cfg(test)]
const ACTOR_SHADER_SOURCE: &str = include_str!("actor.wesl");

#[derive(Debug, Clone, Copy, Default)]
pub struct ActorRenderPlugin;

impl Plugin for ActorRenderPlugin {
    fn build(&self, app: &mut App) {
        install_actor_render(app);
    }

    fn finish(&self, app: &mut App) {
        install_actor_render(app);
    }
}

#[derive(Resource)]
struct ActorRenderInstalled;

fn install_actor_render(app: &mut App) {
    app.init_resource::<ActorRenderFrame>()
        .init_resource::<render_scene::ActorPipelineReadiness>()
        .init_resource::<render_scene::ActorDrawOutcome>();
    crate::lighting::install(app);
    crate::upload_staging::install(app);
    let Some(render_app) = app.get_sub_app(RenderApp) else {
        return;
    };
    if render_app
        .world()
        .contains_resource::<ActorRenderInstalled>()
    {
        return;
    }
    let pipeline_readiness = app
        .world()
        .resource::<render_scene::ActorPipelineReadiness>()
        .clone();
    let draw_outcome = app
        .world()
        .resource::<render_scene::ActorDrawOutcome>()
        .clone();
    load_rig_shader(app);
    load_internal_asset!(
        app,
        ACTOR_SHADER_HANDLE,
        "actor.wesl",
        crate::shader_safety::from_actor_wesl,
        render_model::ACTOR_GPU_INSTANCE_WORDS,
        render_model::ACTOR_RIG_VERTEX_WORDS
    );
    load_internal_asset!(
        app,
        ACTOR_SOLID_SHADER_HANDLE,
        "actor_solid.wesl",
        crate::shader_safety::from_actor_wesl,
        render_model::ACTOR_GPU_INSTANCE_WORDS,
        render_model::ACTOR_RIG_VERTEX_WORDS
    );
    crate::nametag_render::install_nametag_render(app);
    crate::pipeline_warmup::register_pending::<render_scene::ActorPipelineReadiness>(app);
    crate::install_opaque_phase_reset(app.sub_app_mut(RenderApp));
    crate::device_poll::install(app.sub_app_mut(RenderApp));
    crate::transparent_phase::install(app.sub_app_mut(RenderApp));
    crate::world_passes::install(app.sub_app_mut(RenderApp));
    app.sub_app_mut(RenderApp)
        .insert_resource(ActorRenderInstalled)
        .insert_resource(pipeline_readiness)
        .insert_resource(draw_outcome)
        .init_gpu_resource::<ActorPipeline>()
        .init_resource::<hand_layers::HandLayers>()
        .add_render_command::<Opaque3d, DrawActorCommands>()
        .add_render_command::<Transparent3d, DrawTransparentActorCommands>()
        .add_systems(RenderStartup, init_actor_gpu)
        .add_systems(
            Render,
            (
                prepare_actor_resources
                    .in_set(RenderSystems::Queue)
                    .before(queue_actors),
                (prepare_actor_bind_group, hand_layers::prepare)
                    .chain()
                    .in_set(RenderSystems::PrepareBindGroups),
                bindings::publish_draw_outcome
                    .after(RenderSystems::Render)
                    .before(RenderSystems::Cleanup),
                queue_actors
                    .in_set(crate::world_passes::WorldPassSystems)
                    .in_set(RenderSystems::Queue),
            )
                .run_if(bevy::ecs::schedule::common_conditions::resource_exists::<ActorGpu>),
        )
        // Loading waits on pipeline readiness, which needs no actor allocations.
        .add_systems(
            Render,
            prepare_actor_pipelines
                .run_if(render_scene::startup_work::world_work_allowed)
                .in_set(RenderSystems::Queue)
                .before(queue_actors),
        );
    masks::install(app.sub_app_mut(RenderApp));
}

#[derive(Resource)]
pub(crate) struct ActorGpu {
    artwork: GpuArtwork,
    player_material: Buffer,
    neutral_material: Buffer,
    multitexture_material: Buffer,
    spans: Vec<crate::actor::gpu::ActorDrawSpan>,
    /// One bit per world span. Views may execute the same span concurrently.
    submitted: Vec<std::sync::atomic::AtomicBool>,
    mask_spans: Vec<crate::actor::gpu::ActorDrawSpan>,
    /// The local player's model layers, drawn with the first-person hand only.
    hand_spans: Vec<crate::actor::gpu::ActorDrawSpan>,
    main_manifest: std::sync::Arc<[render_model::ActorDrawManifestEntry]>,
    sorted: dissolve::SortedDraws,
    plan: plan::Inputs,
    instance_writes: Vec<std::ops::Range<usize>>,
    mixed_instances: Vec<ActorGpuInstance>,
    instances: std::sync::Arc<[ActorGpuInstance]>,
    /// Equal-depth overlays share the native depth surface with their producing layers.
    pack_depth_dependency: bool,
    #[cfg(any(test, feature = "publication-test-support"))]
    executed_instances: std::sync::atomic::AtomicU32,
    /// Spans the current frame's commands drew, so fixtures can tell partial draws apart.
    #[cfg(test)]
    drawn_spans: std::sync::Mutex<Vec<crate::actor::gpu::ActorDrawSpan>>,
    artwork_identity: [u8; 32],
    artwork_current: bool,
    instance_buffer: Buffer,
    clock_buffer: Buffer,
    /// Shared fractions can be stale in storage. Native exceptions use the current base
    /// for both endpoint buffers and keep their exact fraction.
    shared_tick: Option<f32>,
    clock_compatible: bool,
    /// Actual uniform after a retained draw. Keep shared_tick aligned with the CPU diff baseline.
    retained_clock: Option<f32>,
    previous_bone_buffer: Buffer,
    current_bone_buffer: Buffer,
    current_bone_offset: u64,
    bones: bones::BoneResidency,
    geometry_vertices: crate::actor::gpu::SegmentedVertexBuffer,
    geometry_spans: crate::actor::gpu::SpanBuffer,
    instance_count: u32,
    skins: GpuSkinArrays,
    skin_faces: skin_faces::SkinFaceDraws,
    sampler: Sampler,
    glint_sampler: Sampler,
    /// The frame's buffers; [`GpuArtwork`] holds the artwork groups drawn with it.
    bind_group: Option<BindGroup>,
    /// The view, vertex and span buffers `bind_group` binds.
    bound_buffers: Option<[BufferId; 3]>,
    frame_generation: u64,
    geometry_revision: u64,
    geometry_ready: bool,
    skin_revision: u64,
    manifest: std::sync::Arc<[render_model::ActorDrawManifestEntry]>,
}

/// Whether every player-page instance samples a resident skin slot.
fn player_skins_resident(frame: &ActorRenderFrame) -> bool {
    !frame.rig.instances.is_empty()
        && frame
            .rig
            .instances
            .iter()
            .enumerate()
            .all(|(index, instance)| {
                frame.instance_pages.get(index).copied().unwrap_or(0) != 0
                    || frame.skins.resident(instance.texture_layer).is_some()
            })
}

/// Leaves actor rendering disabled if its initial resources cannot be allocated.
fn init_actor_gpu(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
) {
    commands.insert_resource(hand_layers::HandLayers::default());
    if let Some(gpu) = create_actor_gpu(&render_device, &render_queue) {
        commands.insert_resource(gpu);
    }
}

/// Builds checked actor resources without publishing partially initialized state.
fn create_actor_gpu(render_device: &RenderDevice, render_queue: &RenderQueue) -> Option<ActorGpu> {
    let (previous_bone_buffer, current_bone_buffer, current_bone_offset) =
        bones::gpu_buffers(render_device)?;
    let sampler = gpu_allocation::checked(render_device, "actor sampler", 0, || {
        render_device.create_sampler(&SamplerDescriptor {
            label: Some("nearest shared actor artwork sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Nearest,
            min_filter: FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..default()
        })
    })?;
    Some(ActorGpu {
        artwork: GpuArtwork::default(),
        player_material: gpu_allocation::buffer_with_data(
            render_device,
            render_queue,
            "unchanged player material class",
            bytemuck::bytes_of(&MaterialClass::default()),
            BufferUsages::UNIFORM,
        )?,
        neutral_material: gpu_allocation::buffer_with_data(
            render_device,
            render_queue,
            "neutral binary-alpha material class",
            bytemuck::bytes_of(&MaterialClass::NEUTRAL),
            BufferUsages::UNIFORM,
        )?,
        multitexture_material: gpu_allocation::buffer_with_data(
            render_device,
            render_queue,
            "native actor three-sampler material",
            bytemuck::bytes_of(&MaterialClass::MULTITEXTURE),
            BufferUsages::UNIFORM,
        )?,
        spans: Vec::new(),
        submitted: Vec::new(),
        mask_spans: Vec::new(),
        hand_spans: Vec::new(),
        main_manifest: std::sync::Arc::from([]),
        sorted: dissolve::SortedDraws::default(),
        plan: default(),
        instance_writes: default(),
        mixed_instances: default(),
        instances: std::sync::Arc::from([]),
        pack_depth_dependency: false,
        #[cfg(any(test, feature = "publication-test-support"))]
        executed_instances: std::sync::atomic::AtomicU32::new(0),
        #[cfg(test)]
        drawn_spans: default(),
        artwork_identity: [0; 32],
        artwork_current: false,
        shared_tick: None,
        clock_compatible: false,
        retained_clock: None,
        clock_buffer: gpu_allocation::buffer(
            render_device,
            &BufferDescriptor {
                label: Some("actor interpolation clock"),
                size: size_of::<[f32; 2]>() as u64,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        )?,
        instance_buffer: gpu_allocation::buffer(
            render_device,
            &BufferDescriptor {
                label: Some("bounded shared actor instance arena"),
                size: (render_model::MAX_ACTOR_RENDER_INSTANCES * size_of::<ActorGpuInstance>())
                    as u64,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        )?,
        previous_bone_buffer,
        current_bone_buffer,
        current_bone_offset,
        bones: bones::BoneResidency::default(),
        geometry_vertices: default(),
        geometry_spans: default(),
        instance_count: 0,
        skins: GpuSkinArrays::new(render_device)?,
        skin_faces: default(),
        glint_sampler: gpu_allocation::checked(render_device, "actor glint sampler", 0, || {
            render_device.create_sampler(&SamplerDescriptor {
                label: Some("repeat actor glint sampler"),
                address_mode_u: AddressMode::Repeat,
                address_mode_v: AddressMode::Repeat,
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                ..Default::default()
            })
        })?,
        sampler,
        bind_group: None,
        bound_buffers: None,
        frame_generation: u64::MAX,
        geometry_revision: u64::MAX,
        geometry_ready: false,
        skin_revision: u64::MAX,
        manifest: std::sync::Arc::from([]),
    })
}

/// Compares the projected instance bytes, including remapped bone bases and material routes.
/// A rejected publication may have partially overwritten storage, so it cannot be a cache hit.
fn upload_actor_frame(
    gpu: &mut ActorGpu,
    prepared: &bones::BoneFrame,
    uploads: &crate::upload_staging::FrameUploads,
    rig: &render_model::ActorRigRenderFrame,
    pack: bool,
) -> bool {
    debug_assert_eq!(prepared.instances.len(), rig.instances.len());
    let reset = gpu.frame_generation == u64::MAX || gpu.instance_count == 0;
    // A reset can be followed immediately by replay. Pack skinning reads exact instance words.
    let tick = prepared.shared_tick.filter(|_| !pack);
    let clock = tick.map_or([0.0; 2], |fraction| [fraction, 1.0]);
    let write_clock = gpu.retained_clock.take().is_some()
        || reset
        || gpu.shared_tick.map(f32::to_bits) != tick.map(f32::to_bits);
    plan::instance_writes(
        &mut gpu.instance_writes,
        &gpu.instances,
        &prepared.instances,
        reset,
        gpu.shared_tick,
        tick,
    );
    gpu.shared_tick = tick;
    gpu.clock_compatible = tick.is_some();
    let writes = &gpu.instance_writes;
    let instance_writes = writes.len();
    let bone_writes = prepared.previous.len() + prepared.current.len();
    let count = instance_writes + bone_writes + usize::from(write_clock);
    if count == 0 {
        return true;
    }
    let mixed = tick.filter(|_| prepared.mixed && !writes.is_empty());
    if let Some(tick) = mixed {
        plan::encode_mixed(&mut gpu.mixed_instances, &prepared.instances, writes, tick);
    }
    let gpu = &*gpu;
    let instances = if mixed.is_some() {
        gpu.mixed_instances.as_slice()
    } else {
        prepared.instances.as_ref()
    };
    let bytes = writes.iter().map(|run| run.len()).sum::<usize>() * size_of::<ActorGpuInstance>()
        + prepared.uploaded_bytes()
        + usize::from(write_clock) * size_of::<[f32; 2]>();
    #[cfg(feature = "tracy")]
    let _span = bevy::log::info_span!(
        "actor.frame_upload",
        generation = rig.frame_generation,
        instances = prepared.instances.len(),
        bones = rig.current_bones.len(),
        bone_bytes = prepared.uploaded_bytes(),
        bone_writes,
        instance_writes,
        shared_clock = tick.is_some(),
        mixed_clocks = prepared.mixed,
        write_clock,
        compacted = prepared.compacted,
        bytes,
    )
    .entered();
    gpu_allocation::checked(
        &uploads.device,
        "actor instance and bone upload",
        bytes as u64,
        || {
            uploads.write_generated(count, |index| {
                if index == instance_writes + bone_writes {
                    return (&*gpu.clock_buffer, 0, bytemuck::bytes_of(&clock));
                }
                if index < instance_writes {
                    let run = &writes[index];
                    return (
                        &*gpu.instance_buffer,
                        (run.start * size_of::<ActorGpuInstance>()) as u64,
                        bytemuck::cast_slice(&instances[run.clone()]),
                    );
                }
                let (current, offset, bytes) =
                    gpu.bones.write_at(prepared, index - instance_writes);
                if current {
                    (
                        &*gpu.current_bone_buffer,
                        offset + gpu.current_bone_offset,
                        bytes,
                    )
                } else {
                    (&*gpu.previous_bone_buffer, offset, bytes)
                }
            });
        },
    )
    .is_some()
}

/// Keep the CPU instance diff baseline intact while advancing the shared GPU uniform.
fn update_clock(gpu: &mut ActorGpu, queue: &RenderQueue, tick: f32) {
    if gpu.retained_clock.map(f32::to_bits) != Some(tick.to_bits()) {
        queue.profiled_write_buffer(&gpu.clock_buffer, 0, bytemuck::bytes_of(&[tick, 1.0]));
        gpu.retained_clock = Some(tick);
    }
    gpu.instance_writes.clear();
}

impl ActorGpu {
    /// Only the native rig with a shared interpolation fraction can advance independently.
    fn replay_ready(&self, frame: &ActorRenderFrame, raw: bool) -> bool {
        !raw && self.clock_compatible
            && self.instance_count != 0
            && self.bind_group.is_some()
            && self.artwork_current
            && self.artwork_identity == frame.artwork.identity()
            && self.geometry_ready
            && self.frame_generation == frame.rig.frame_generation
            && self.geometry_revision == frame.rig.geometry_revision
            && self.skin_revision == frame.skin_revision
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// The identity also guards direct writes against a replacement rig.
pub(crate) fn clock_buffer(world: &World) -> Option<&wgpu::Buffer> {
    let gpu = world.get_resource::<ActorGpu>()?;
    let raw = world.get_resource::<crate::actor::gpu::ArtworkRawViews>();
    gpu.replay_ready(world.get_resource()?, raw.is_some_and(|r| r.0))
        .then_some(&gpu.clock_buffer)
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// Advance the same retained fraction as scheduled preparation.
pub(crate) fn direct_update_clock(world: &mut World, tick: f32) -> bool {
    if !(0.0..=1.0).contains(&tick) || clock_buffer(world).is_none() {
        return false;
    }
    let queue = world.resource::<RenderQueue>().clone();
    update_clock(&mut world.resource_mut::<ActorGpu>(), &queue, tick);
    true
}

fn prepare_actor_resources(
    fast: Option<Res<bevy::render::pipelined_rendering::FastRenderFrame>>,
    patch: Option<Res<render_scene::FastReplayPatch>>,
    clock: Option<Res<render_scene::ChunkAnimationClock>>,
    frame: Res<ActorRenderFrame>,
    uploads: crate::upload_staging::FrameUploads,
    mut gpu: ResMut<ActorGpu>,
    raw_views: Option<Res<crate::actor::gpu::ArtworkRawViews>>,
) {
    // Queueing is skipped while the world is hidden, so it cannot reset these.
    #[cfg(any(test, feature = "publication-test-support"))]
    gpu.executed_instances
        .store(0, std::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    gpu.drawn_spans.get_mut().unwrap().clear();
    let raw_views = crate::actor::gpu::ArtworkRawViews::current(raw_views);
    if fast.is_some_and(|fast| fast.0)
        && let Some(patch) = patch
        && (0.0..=1.0).contains(&patch.partial_tick)
        && gpu.replay_ready(&frame, raw_views.0)
    {
        update_clock(&mut gpu, &uploads.queue, patch.partial_tick);
        return;
    }
    gpu.bones.begin_frame();
    // Pack skinning reads the instance buffer directly, even when the rig was republished
    // unchanged during the switch. Restore its fractions before exposing that buffer.
    if raw_views.0 && gpu.shared_tick.take().is_some() {
        gpu.frame_generation = u64::MAX;
    }
    gpu.artwork.set_raw_views(raw_views);
    gpu.skins.set_raw_views(raw_views);
    // Leaving pack skinning invalidates skin views even if the extraction is unchanged.
    if !raw_views.0 && !gpu.clock_compatible && !gpu.skins.is_synced(&frame.skins) {
        gpu.frame_generation = u64::MAX;
    }
    if gpu.skins.failed(&frame.skins) {
        gpu.instance_count = 0;
        return;
    }
    let rig = &frame.rig;
    if let Some(tick) = frame.retained_clock
        && !raw_views.0
        && gpu.clock_compatible
        && gpu.instance_count != 0
        && gpu.instances.len() == rig.instances.len()
        && gpu.bones.holds(rig, &gpu.manifest)
        && gpu.frame_generation == rig.frame_generation
        && gpu.geometry_revision == rig.geometry_revision
        && gpu.skin_revision == frame.skin_revision
        && gpu.skins.is_synced(&frame.skins)
        && gpu.artwork_current
        && gpu.artwork_identity == frame.artwork.identity()
    {
        if let Some(clock) = clock {
            gpu.artwork
                .animate_blocks(&frame, *clock, &uploads.device, &uploads.queue);
        }
        update_clock(&mut gpu, &uploads.queue, tick);
        return;
    }
    // A skipped extraction, pack transition or incomplete upload needs exact instance words.
    if frame.retained_clock.is_some() || (gpu.retained_clock.is_some() && raw_views.0) {
        gpu.frame_generation = u64::MAX;
    } else if gpu.frame_generation == rig.frame_generation && gpu.retained_clock.take().is_some() {
        // The original extraction can return unchanged after one or more replay frames.
        let clock = gpu.shared_tick.map_or([0.0; 2], |tick| [tick, 1.0]);
        uploads
            .queue
            .profiled_write_buffer(&gpu.clock_buffer, 0, bytemuck::bytes_of(&clock));
    }
    let artwork_valid = gpu.artwork.prepare_demanded(
        &frame.artwork,
        &frame.instance_pages,
        &uploads.device,
        &uploads.queue,
    );
    if artwork_valid && let Some(clock) = clock {
        gpu.artwork
            .animate_blocks(&frame, *clock, &uploads.device, &uploads.queue);
    }
    gpu.artwork_current = artwork_valid;
    if gpu.artwork_identity != frame.artwork.identity() {
        gpu.artwork_identity = frame.artwork.identity();
        gpu.frame_generation = u64::MAX;
    }
    if gpu.frame_generation == rig.frame_generation
        && gpu.geometry_revision == rig.geometry_revision
        && gpu.skin_revision == frame.skin_revision
        && gpu.skins.is_synced(&frame.skins)
    {
        return;
    }
    let skins_resident = player_skins_resident(&frame);
    let mut structurally_valid = !rig.instances.is_empty()
        && rig.instances.len() <= render_model::MAX_ACTOR_RENDER_INSTANCES
        && rig.previous_bones.len() == rig.current_bones.len()
        && rig.previous_bones.len() <= render_model::actor::MAX_ACTOR_POSE_BONES
        && rig.manifest.len() == rig.instances.len()
        && rig.maximum_vertex_count != 0
        && skins_resident
        && frame.instance_pages.len() == rig.instances.len();
    if gpu.geometry_revision != rig.geometry_revision {
        gpu.frame_generation = u64::MAX;
        // A new skin model or item mesh uploads only its own vertices and spans; resident bones
        // do not depend on geometry, and bindings follow only replaced buffers.
        gpu.geometry_ready = gpu.geometry_vertices.sync(
            &uploads.device,
            &uploads.queue,
            "shared actor rig vertices",
            &rig.geometry_vertices,
        ) && gpu.geometry_spans.sync(
            &uploads.device,
            &uploads.queue,
            "shared actor rig geometry spans",
            &rig.geometry_spans,
        );
        gpu.geometry_revision = rig.geometry_revision;
    }
    structurally_valid &= gpu.geometry_ready;
    if gpu.frame_generation != rig.frame_generation {
        let prepared = structurally_valid
            .then(|| {
                gpu.bones
                    .prepare_at(rig, &frame.closing_mask_riders, frame.frame_partial_tick)
            })
            .flatten();
        if let Some(mut prepared) = prepared {
            if !raw_views.0
                && let Some(bases) = &frame.placement_bases
                && prepared.shared_tick.is_some()
            {
                for (entry, draw) in prepared
                    .manifest
                    .iter()
                    .zip(std::sync::Arc::make_mut(&mut prepared.instances))
                {
                    if let Some(base) = bases.get(&entry.identity) {
                        draw.world_from_actor = base.rows;
                        draw.position_remainder = base.remainder;
                        draw.placement_motion = base.motion;
                    }
                }
            }
            if !upload_actor_frame(&mut gpu, &prepared, &uploads, rig, raw_views.0) {
                gpu.bones.recycle(prepared.previous, prepared.current);
                gpu.bones.clear();
                gpu.instance_count = 0;
                gpu.frame_generation = rig.frame_generation;
                return;
            }
            let gpu = &mut *gpu;
            let reuse = gpu.frame_generation != u64::MAX
                && gpu.instance_count != 0
                && gpu.plan.matches(
                    &frame,
                    &gpu.instances,
                    &gpu.manifest,
                    &prepared,
                    &gpu.instance_writes,
                );
            gpu.instance_count = rig.instances.len() as u32;
            if !reuse {
                gpu.plan = plan::Inputs::new(&frame, &prepared);
                gpu.pack_depth_dependency = draw_spans(
                    &mut gpu.spans,
                    &frame.instance_pages,
                    &prepared.instances,
                    &rig.geometry_spans,
                    &rig.rasters,
                    prepared.manifest.iter().map(|entry| entry.identity.layer),
                );
                gpu.mask_spans.clear();
                hand_layers::split_spans(&mut gpu.spans, &prepared.manifest, &mut gpu.hand_spans);
                if !frame.mask_only_runtime_ids.is_empty()
                    || frame.main_pass_instance_count.is_some()
                {
                    std::mem::swap(&mut gpu.mask_spans, &mut gpu.spans);
                    phase::visible_spans(
                        &mut gpu.spans,
                        &gpu.mask_spans,
                        &prepared.manifest,
                        &frame.mask_only_runtime_ids,
                        frame.main_pass_instance_count,
                    );
                }
                gpu.sorted.prepare(&gpu.spans, &prepared.manifest);
            }
            let same_receipt = reuse && std::sync::Arc::ptr_eq(&gpu.manifest, &prepared.manifest);
            if !same_receipt {
                let main_count = gpu
                    .spans
                    .last()
                    .map_or(0, |span| (span.first + span.count) as usize);
                // Coverage-only submissions follow the contiguous visible prefix at publication.
                gpu.main_manifest = if frame.mask_only_runtime_ids.is_empty()
                    && frame.main_pass_instance_count.is_none()
                {
                    std::sync::Arc::clone(&prepared.manifest)
                } else {
                    std::sync::Arc::from(&prepared.manifest[..main_count])
                };
            }
            if !reuse
                || !gpu.skin_faces.reusable(
                    &frame,
                    &gpu.instances,
                    &prepared.instances,
                    &gpu.instance_writes,
                )
            {
                gpu.skin_faces.prepare(
                    &frame,
                    &prepared.instances,
                    &uploads.device,
                    &uploads.queue,
                );
            }
            gpu.bones.recycle(prepared.previous, prepared.current);
            gpu.manifest = prepared.manifest;
            gpu.instances = prepared.instances;
        } else {
            gpu.bones.clear();
            gpu.instance_count = 0;
            if !gpu.manifest.is_empty() {
                gpu.manifest = std::sync::Arc::from([]);
            }
            gpu.spans.clear();
            gpu.mask_spans.clear();
            gpu.hand_spans.clear();
            if !gpu.main_manifest.is_empty() {
                gpu.main_manifest = std::sync::Arc::from([]);
            }
            gpu.sorted.prepare(&[], &[]);
            if !gpu.instances.is_empty() {
                gpu.instances = std::sync::Arc::from([]);
            }
            {
                gpu.pack_depth_dependency = false;
            }
        }
        gpu.frame_generation = rig.frame_generation;
    }
    if gpu.skin_revision != frame.skin_revision || !gpu.skins.is_synced(&frame.skins) {
        if !skins_resident {
            gpu.instance_count = 0;
            gpu.skin_revision = frame.skin_revision;
            gpu.artwork.player_bind_group = None;
            return;
        }
        let views_changed = gpu
            .skins
            .sync(&frame.skins, &uploads.device, &uploads.queue);
        if !gpu.skins.is_synced(&frame.skins) {
            gpu.artwork.player_bind_group = None;
            gpu.instance_count = 0;
            gpu.frame_generation = u64::MAX;
            return;
        }
        if views_changed {
            gpu.artwork.player_bind_group = None;
        }
        gpu.skin_revision = frame.skin_revision;
    }
}

#[cfg(test)]
mod tests;

#[cfg(feature = "publication-test-support")]
pub(crate) mod equipment_test_support;
