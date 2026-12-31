//! Replay a witnessed stock sky and retained terrain with unchanged bindings and depth ownership.
use super::*;
use crate::chunk::pipeline::replay::{Terrain, terrain};
use crate::{atmosphere_render::sky_pass, scene_target::SceneTarget};
use bevy::render::renderer::RenderContext;
use bevy::{
    app::SubApp,
    render::{
        diagnostic::DiagnosticsRecorder,
        gpu_readback::Readback,
        renderer::{
            PendingCommandBuffers, RenderAdapterInfo, RenderDevice, RenderGraph,
            RenderGraphSystems, RenderQueue,
        },
        view::{ViewDepthStencilTexture, ViewTarget, ViewUniforms, window::ExtractedWindow},
    },
};
use std::sync::atomic::{AtomicBool, Ordering};

#[path = "record.rs"]
mod record;

#[derive(Resource, Default)]
struct Replay {
    submitted: bool,
    witnessed: AtomicBool,
    sky: Option<Sky>,
}

#[derive(Clone)]
struct Sky {
    entity: Entity,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::PipelineLayout,
    group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    depth: wgpu::TextureView,
    offset: u32,
    terrain: Option<Terrain>,
    terrain_layout: Option<wgpu::PipelineLayout>,
}

/// Decide after direct-output planning. Keep graph finalization and Bevy presentation.
pub(crate) fn install(app: &mut SubApp) {
    app.init_resource::<Replay>()
        .add_systems(
            RenderGraph,
            decide
                .in_set(ReplayDecision)
                .in_set(RenderGraphSystems::Begin),
        )
        .add_systems(
            RenderGraph,
            finish_capture
                .run_if(|state: Res<Replay>| {
                    state.sky.as_ref().is_some_and(|sky| sky.terrain.is_some())
                })
                .after(bevy::core_pipeline::schedule::camera_driver)
                .in_set(RenderGraphSystems::Render),
        )
        .configure_sets(
            RenderGraph,
            (
                RenderGraphSystems::Render.run_if(needs_graph),
                RenderGraphSystems::Submit.run_if(needs_graph),
            ),
        );
}

/// Validation may have read indirect arguments as storage. End the tracked frame in
/// the precise read state needed by native draws on the next queue submission.
fn finish_capture(replay: Res<Replay>, mut context: RenderContext) {
    if replay.witnessed.load(Ordering::Relaxed)
        && let Some(terrain) = replay.sky.as_ref().and_then(|sky| sky.terrain.as_ref())
    {
        context.command_encoder().transition_resources(
            std::iter::once(wgpu::BufferTransition {
                buffer: &terrain.args,
                state: wgpu::BufferUses::INDIRECT,
            }),
            std::iter::empty(),
        );
    }
}

/// A rejected or failed recording leaves the tracked graph intact.
fn needs_graph(replay: Res<Replay>) -> bool {
    !replay.submitted
}

/// Only the real stock draw establishes sampled asset and depth states for replay.
pub(crate) fn sky_drawn(world: &World, view: Entity) {
    if let Some(replay) = world.get_resource::<Replay>()
        && replay.sky.as_ref().is_some_and(|sky| sky.entity == view)
    {
        replay.witnessed.store(true, Ordering::Relaxed);
    }
}

type Views = QueryState<(
    Entity,
    &'static ExtractedView,
    &'static SceneTarget,
    &'static ViewDepthStencilTexture,
    &'static ViewTarget,
)>;

#[derive(Default)]
struct Queries {
    views: Option<Views>,
    windows: Option<QueryState<&'static ExtractedWindow>>,
    readbacks: Option<QueryState<Entity, With<Readback>>>,
}

/// Forget stale captures even if a camera, pending upload or missing surface disqualifies a frame.
fn decide(world: &mut World, mut queries: Local<Queries>) {
    world.resource_scope(|world, mut replay: Mut<Replay>| {
        replay.submitted = false;
        if try_frame(world, &mut queries, &mut replay).is_none() {
            replay.sky = None;
            replay.witnessed.store(false, Ordering::Relaxed);
        }
    });
}

/// Capture a full frame or submit its matching replay. A miss invalidates the capture.
fn try_frame(world: &mut World, queries: &mut Queries, replay: &mut Replay) -> Option<()> {
    if world.contains_resource::<crate::gpu_timing::GpuTimestamps>()
        || world.contains_resource::<DiagnosticsRecorder>()
        || !world.get_resource::<PendingCommandBuffers>()?.is_empty()
        || crate::upload_staging::copies_pending(world)
        || queries
            .readbacks
            .get_or_insert_with(|| world.query_filtered())
            .iter(world)
            .next()
            .is_some()
    {
        return None;
    }
    let views = queries.views.get_or_insert_with(|| world.query());
    let windows = queries.windows.get_or_insert_with(|| world.query());
    let (entity, view, scene, depth, target) = views.single(world).ok()?;
    let surface = windows.single(world).ok()?.swap_chain_texture.as_deref()?;
    let backend = world.get_resource::<RenderAdapterInfo>()?.backend;
    let id = &view.retained_view_entity;
    let opaque = world
        .get_resource::<ViewBinnedRenderPhases<Opaque3d>>()?
        .get(id)?;
    let uncaptured = !scene.opaque_only_depth()
        || !world
            .get_resource::<ViewBinnedRenderPhases<AlphaMask3d>>()?
            .get(id)?
            .is_empty()
        || !world
            .get_resource::<ViewSortedRenderPhases<Transparent3d>>()?
            .get(id)?
            .items
            .is_empty()
        || world
            .get_resource::<crate::ui_render::UiGpu>()
            .is_some_and(|gpu| !gpu.batches.is_empty())
        || world
            .get_resource::<render_scene::HandRigScene>()
            .is_some_and(|rig| rig.is_active())
        || sky_pass::host(world, entity) != sky_pass::SkyHost::Opaque;
    if !eligible(
        backend,
        scene.texture.sample_count(),
        world
            .get::<render_scene::shaderpack::ShaderPackRendering>(entity)
            .is_some(),
        scene.direct_output().is_some(),
        uncaptured,
    ) || !matches!(
        world.get::<Camera3d>(entity)?.depth_load_op,
        bevy::camera::Camera3dDepthLoadOp::Clear(0.0)
    ) || depth.texture().format() != wgpu::TextureFormat::Depth32Float
        || crate::strict_webgpu::enabled()
    {
        return None;
    }
    let terrain = if opaque.is_empty() {
        None
    } else {
        Some(terrain(world, opaque)?)
    };
    let color: &wgpu::TextureView = scene.color_view(false);
    if color.texture() != &surface.texture {
        return None;
    }
    let depth: &wgpu::TextureView = crate::scene_sampling::view_depth(depth);
    let uniform: &wgpu::Buffer = world.get_resource::<ViewUniforms>()?.uniforms.buffer()?;
    let (pipeline, group, offset) = sky_pass::replay_sky(world, entity)?;
    let device = world.get_resource::<RenderDevice>()?.wgpu_device();
    let fast = world.get_resource::<FastRenderFrame>().is_some_and(|f| f.0)
        && world.contains_resource::<FastReplayPatch>();
    let matches = replay.sky.as_ref().is_some_and(|sky| {
        sky.entity == entity
            && &sky.pipeline == pipeline
            && &sky.group == group
            && &sky.depth == depth
            && &sky.uniform == uniform
            && sky.offset == offset
            && sky.terrain == terrain
    });
    if !fast {
        replay.witnessed.store(false, Ordering::Relaxed);
        if !matches {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("stock sky replay"),
                bind_group_layouts: &[Some(&pipeline.get_bind_group_layout(0))],
                immediate_size: 0,
            });
            let terrain_layout = terrain.as_ref().map(|terrain| {
                let pipeline = &terrain.draws[0].pipeline;
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("retained terrain replay"),
                    bind_group_layouts: &[
                        Some(&pipeline.get_bind_group_layout(0)),
                        Some(&pipeline.get_bind_group_layout(1)),
                    ],
                    immediate_size: 0,
                })
            });
            replay.sky = Some(Sky {
                terrain,
                terrain_layout,
                entity,
                pipeline: pipeline.clone(),
                layout,
                group: group.clone(),
                uniform: uniform.clone(),
                depth: depth.clone(),
                offset,
            });
        }
        return Some(());
    }
    if !matches || !replay.witnessed.load(Ordering::Relaxed) {
        return None;
    }
    let sky = replay.sky.as_ref()?;
    let queue = world.get_resource::<RenderQueue>()?;
    let commands = match backend {
        wgpu::Backend::Vulkan => record::record_raw::<wgpu::hal::api::Vulkan>(device, sky, color),
        #[cfg(target_os = "windows")]
        wgpu::Backend::Dx12 => record::record_raw::<wgpu::hal::api::Dx12>(device, sky, color),
        _ => None,
    }?;
    // SAFETY: The sole acquired image is completely defined and returned to PRESENT.
    // The draw restores the view buffer state and retains its other bindings until retirement.
    let index = unsafe { queue.submit_raw_for_surface([commands], Some(surface)) }?;
    let keep_alive = (sky.clone(), color.clone());
    queue.on_submitted_work_done(move || drop(keep_alive));
    let _ = target.out_texture_color_attachment(None);
    world
        .resource_mut::<PendingCommandBuffers>()
        .record_external_submission(index);
    replay.submitted = true;
    Some(())
}
