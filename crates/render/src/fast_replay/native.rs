//! Replay a witnessed stock sky and retained terrain with unchanged bindings and depth ownership.
use super::*;
use crate::hand_rig_render::node::{self as rig, ReplayHand};
use crate::scene_target::WorldPass;
use crate::ui_render::composite::{UiLayerTexture, sparse::ReplayHud};
use render_scene::RawHalMiss as Skip;

#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RawHalOutcome {
    Submitted,
    Skipped(Skip),
}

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
    reason: Option<Skip>,
    hand_drawn: AtomicBool,
    late_drawn: AtomicBool,
    witnessed: AtomicBool,
    rgb_only: AtomicBool,
    sky: Option<std::sync::Arc<Sky>>,
}

struct Sky {
    light_revision: Option<u32>,
    entity: Entity,
    layers: sky_pass::ReplaySky<wgpu::RenderPipeline>,
    layout: wgpu::PipelineLayout,
    group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    depth: wgpu::TextureView,
    offset: u32,
    terrain: Option<Terrain>,
    camera: Option<(Mat4, Mat4, Option<Mat4>)>,
    hand: Option<ReplayHand>,
    hand_layout: Option<wgpu::PipelineLayout>,
    hud: Option<ReplayHud>,
    hud_layout: Option<wgpu::PipelineLayout>,
    invert_layout: Option<wgpu::PipelineLayout>,
    terrain_layout: Option<wgpu::PipelineLayout>,
}

/// Decide after direct-output planning. Keep graph finalization and Bevy presentation.
pub(crate) fn install(app: &mut SubApp) {
    app.insert_resource(RawHalOutcome::Skipped(Skip::NotFastFrame))
        .init_resource::<Replay>()
        .add_systems(
            RenderGraph,
            decide
                .in_set(ReplayDecision)
                .in_set(RenderGraphSystems::Begin),
        )
        .add_systems(
            RenderGraph,
            finish_capture
                .run_if(|state: Res<Replay>| state.sky.is_some())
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
fn finish_capture(replay: Res<Replay>, layers: Query<&UiLayerTexture>, mut context: RenderContext) {
    let Some(sky) = &replay.sky else {
        return;
    };
    if !replay.witnessed.load(Ordering::Relaxed) {
        return;
    }
    if sky.hand.is_some() && !replay.hand_drawn.load(Ordering::Relaxed)
        || sky.camera.is_some() && !replay.late_drawn.load(Ordering::Relaxed)
        || sky.hud.as_ref().is_some_and(|hud| {
            !layers
                .get(sky.entity)
                .is_ok_and(|layer| layer.replay_ready(hud))
        })
    {
        replay.witnessed.store(false, Ordering::Relaxed);
        return;
    }
    if let Some(terrain) = &sky.terrain {
        context.command_encoder().transition_resources(
            std::iter::once(&terrain.args)
                .chain(terrain.counts.iter())
                .map(|buffer| wgpu::BufferTransition {
                    buffer,
                    state: wgpu::BufferUses::INDIRECT,
                })
                .chain(std::iter::once(wgpu::BufferTransition {
                    buffer: &terrain.offsets,
                    state: wgpu::BufferUses::VERTEX,
                })),
            std::iter::empty(),
        );
    }
}

/// Mark the private hand depth and pose as consumed by the tracked pass.
pub(crate) fn hand_drawn(world: &World) {
    if let Some(r) = world.get_resource::<Replay>() {
        r.hand_drawn.store(true, Ordering::Relaxed);
    }
}

/// Both compacted regions must be produced before the captured arguments can be reused.
pub(crate) fn late_drawn(world: &World) {
    if let Some(r) = world.get_resource::<Replay>() {
        r.late_drawn.store(true, Ordering::Relaxed);
    }
}

/// A rejected or failed recording leaves the tracked graph intact.
fn needs_graph(replay: Res<Replay>) -> bool {
    !replay.submitted
}

/// Only the real stock draw establishes sampled asset and depth states for replay.
pub(crate) fn sky_drawn(
    world: &World,
    view: Entity,
    pipeline: &wgpu::RenderPipeline,
    opaque_alpha: bool,
) {
    if let Some(replay) = world.get_resource::<Replay>()
        && let Some(sky) = &replay.sky
        && sky.entity == view
    {
        replay.rgb_only.store(!opaque_alpha, Ordering::Relaxed);
        replay
            .witnessed
            .store(&sky.layers.stock == pipeline, Ordering::Relaxed);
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
        replay.reason = None;
        replay.hand_drawn.store(false, Ordering::Relaxed);
        replay.late_drawn.store(false, Ordering::Relaxed);
        if try_frame(world, &mut queries, &mut replay).is_none() {
            replay.sky = None;
            replay.witnessed.store(false, Ordering::Relaxed);
        }
        let outcome = if replay.submitted {
            RawHalOutcome::Submitted
        } else {
            RawHalOutcome::Skipped(replay.reason.unwrap_or(Skip::NotFastFrame))
        };
        *world.resource_mut::<RawHalOutcome>() = outcome;
        if let Some(profiler) = world.get_resource::<render_scene::RuntimeStageProfiler>() {
            match outcome {
                RawHalOutcome::Submitted => profiler.record_raw_hal_hit(),
                RawHalOutcome::Skipped(Skip::NotFastFrame) => {}
                RawHalOutcome::Skipped(reason) => profiler.record_raw_hal_miss(reason),
            }
        }
    });
}

/// Retain layouts across camera changes and refreshed publications with the same pipelines.
fn layout(
    device: &wgpu::Device,
    pipeline: &wgpu::RenderPipeline,
    light: bool,
    old: Option<&Sky>,
) -> wgpu::PipelineLayout {
    if let Some(old) = old {
        let terrain = old.terrain.as_ref().map(|t| &t.draws[0].pipeline);
        let hand = old.hand.as_ref().map(|h| &h.pipeline);
        let hud = old.hud.as_ref();
        let invert = hud.and_then(|h| h.invert.as_ref()).map(|i| &i.pipeline);
        for (prior, layout) in [
            (Some(&old.layers.stock), Some(&old.layout)),
            (terrain, old.terrain_layout.as_ref()),
            (hand, old.hand_layout.as_ref()),
            (hud.map(|h| &h.pipeline), old.hud_layout.as_ref()),
            (invert, old.invert_layout.as_ref()),
        ] {
            if prior == Some(pipeline)
                && let Some(layout) = layout
            {
                return layout.clone();
            }
        }
    }
    let first = pipeline.get_bind_group_layout(0);
    let second = light.then(|| pipeline.get_bind_group_layout(1));
    let groups = [Some(&first), second.as_ref()];
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("resident replay"),
        bind_group_layouts: &groups[..1 + usize::from(light)],
        immediate_size: 0,
    })
}

/// Capture a full frame or submit its matching replay. A miss invalidates the capture.
fn try_frame(world: &mut World, queries: &mut Queries, replay: &mut Replay) -> Option<()> {
    let fast = world.get_resource::<FastRenderFrame>().is_some_and(|f| f.0)
        && world.contains_resource::<FastReplayPatch>();
    let tracked = if !fast {
        Some(Skip::NotFastFrame)
    } else if crate::gpu_timing::requires_graph(world) {
        Some(Skip::GpuTimingDetail)
    } else if crate::upload_staging::copies_pending(world) {
        Some(Skip::PendingCommandsOrStaging)
    } else {
        None
    };
    replay.reason = fast.then_some(Skip::PendingCommandsOrStaging);
    if world.contains_resource::<DiagnosticsRecorder>()
        || !world.get_resource::<PendingCommandBuffers>()?.is_empty()
        || queries
            .readbacks
            .get_or_insert_with(|| world.query_filtered())
            .iter(world)
            .next()
            .is_some()
    {
        return None;
    }
    replay.reason = fast.then_some(Skip::SurfaceUnavailable);
    let views = queries.views.get_or_insert_with(|| world.query());
    let windows = queries.windows.get_or_insert_with(|| world.query());
    let (entity, view, scene, depth, target) = views.single(world).ok()?;
    let surface = windows.single(world).ok()?.swap_chain_texture.as_deref()?;
    let backend = world.get_resource::<RenderAdapterInfo>()?.backend;
    let direct = match eligible(
        backend,
        scene.texture.sample_count(),
        world
            .get::<render_scene::shaderpack::ShaderPackRendering>(entity)
            .is_some(),
        scene.planned_output(),
        sky_pass::host(world, entity) != sky_pass::SkyHost::Opaque,
    ) {
        Ok(output) => output,
        Err(reason) => {
            replay.reason = fast.then_some(reason);
            return None;
        }
    };
    if crate::strict_webgpu::enabled() {
        replay.reason = fast.then_some(Skip::UnsupportedTarget);
        return None;
    }
    let id = &view.retained_view_entity;
    replay.reason = fast.then_some(Skip::UnsupportedPhase);
    let opaque = world
        .get_resource::<ViewBinnedRenderPhases<Opaque3d>>()?
        .get(id)?;
    if !world
        .get_resource::<ViewBinnedRenderPhases<AlphaMask3d>>()?
        .get(id)?
        .is_empty()
        || !world
            .get_resource::<ViewSortedRenderPhases<Transparent3d>>()?
            .get(id)?
            .items
            .is_empty()
    {
        return None;
    }
    replay.reason = fast.then_some(Skip::DepthStoreRetained);
    let culled = crate::chunk::late_depth(world, entity);
    if !(scene.opaque_only_depth()
        || culled && scene.depth_store(WorldPass::LateCull) == wgpu::StoreOp::Discard)
    {
        return None;
    }
    replay.reason = fast.then_some(Skip::UnsupportedDepth);
    if !matches!(
        world.get::<Camera3d>(entity)?.depth_load_op,
        bevy::camera::Camera3dDepthLoadOp::Clear(0.0)
    ) || depth.texture().format() != wgpu::TextureFormat::Depth32Float
    {
        return None;
    }
    replay.reason = fast.then_some(Skip::HandActive);
    let hand = rig::replay(world, scene)?;
    replay.reason = fast.then_some(Skip::UiUnsupported);
    let hud = direct.replay(world, entity)?;
    replay.reason = fast.then_some(Skip::TerrainUnsupported);
    let terrain = if opaque.is_empty() && !culled {
        None
    } else {
        terrain(world, entity, opaque)?
    };
    let camera = (culled && terrain.is_some()).then(|| {
        (
            view.world_from_view.to_matrix(),
            view.clip_from_view,
            view.clip_from_world,
        )
    });
    replay.reason = fast.then_some(Skip::SurfaceUnavailable);
    let color: &wgpu::TextureView = scene.color_view(false);
    if color.texture() != &surface.texture {
        return None;
    }
    let depth: &wgpu::TextureView = crate::scene_sampling::view_depth(depth);
    let uniform: &wgpu::Buffer = world.get_resource::<ViewUniforms>()?.uniforms.buffer()?;
    replay.reason = fast.then_some(Skip::SkyClearAlpha);
    let camera_clear = world.get::<bevy::render::camera::ExtractedCamera>(entity)?;
    let clear = match camera_clear.clear_color {
        bevy::camera::ClearColorConfig::Default => {
            world.get_resource::<bevy::camera::ClearColor>()?.0
        }
        bevy::camera::ClearColorConfig::Custom(color) => color,
        bevy::camera::ClearColorConfig::None => return None,
    };
    if clear.to_linear().alpha != 1.0 {
        return None;
    }
    let (layers, group, offset) =
        match sky_pass::replay_sky(world, entity, !replay.rgb_only.load(Ordering::Relaxed)) {
            Ok(sky) => sky,
            Err(reason) => {
                replay.reason = fast.then_some(reason);
                return None;
            }
        };
    replay.reason = fast.then_some(Skip::SurfaceUnavailable);
    let device = world.get_resource::<RenderDevice>()?.wgpu_device();
    // Queue texture writes can change lighting in place without replacing its bind group.
    let light_revision = world
        .get_resource_ref::<crate::lighting::LightmapGpu>()
        .map(|light| light.last_changed().get());
    replay.reason = fast.then_some(Skip::SkyNotWitnessed);
    let matches = replay.sky.as_ref().is_some_and(|sky| {
        sky.entity == entity
            && sky.light_revision == light_revision
            && sky.layers == layers
            && &sky.group == group
            && &sky.depth == depth
            && &sky.uniform == uniform
            && sky.offset == offset
            && sky.camera == camera
            && sky.hand == hand
            && sky.hud == hud
            && sky.terrain == terrain
    });
    if tracked.is_some() || !matches || !replay.witnessed.load(Ordering::Relaxed) {
        if tracked.is_some() {
            replay.reason = tracked;
        } else if let Some(old) = &replay.sky {
            replay.reason = Some(if old.camera != camera {
                Skip::CullViewChanged
            } else if old.hand != hand {
                Skip::HandActive
            } else if old.hud != hud {
                Skip::UiUnsupported
            } else if old.terrain != terrain {
                Skip::TerrainUnsupported
            } else {
                Skip::SkyNotWitnessed
            });
        }
        replay.witnessed.store(false, Ordering::Relaxed);
        if !matches {
            let old = replay.sky.as_deref();
            let hand_layout = hand
                .as_ref()
                .map(|h| layout(device, &h.pipeline, true, old));
            let hud_layout = hud
                .as_ref()
                .map(|h| layout(device, &h.pipeline, false, old));
            let invert_layout = hud
                .as_ref()
                .and_then(|h| h.invert.as_ref())
                .map(|i| layout(device, &i.pipeline, false, old));
            let terrain_layout = terrain
                .as_ref()
                .map(|t| layout(device, &t.draws[0].pipeline, true, old));
            let layout = layout(device, &layers.stock, false, old);
            replay.sky = Some(std::sync::Arc::new(Sky {
                light_revision,
                terrain,
                terrain_layout,
                camera,
                hand,
                hand_layout,
                hud,
                hud_layout,
                invert_layout,
                entity,
                layers,
                layout,
                group: group.clone(),
                uniform: uniform.clone(),
                depth: depth.clone(),
                offset,
            }));
        }
        return Some(());
    }
    replay.reason = Some(Skip::RecordFailed);
    let encoded: &wgpu::TextureView = &direct.encoded;
    let sky = replay.sky.as_ref()?;
    let queue = world.get_resource::<RenderQueue>()?;
    let commands = match backend {
        wgpu::Backend::Vulkan => {
            record::record_raw::<wgpu::hal::api::Vulkan>(device, sky, color, encoded)
        }
        #[cfg(target_os = "windows")]
        wgpu::Backend::Dx12 => {
            record::record_raw::<wgpu::hal::api::Dx12>(device, sky, color, encoded)
        }
        _ => None,
    }?;
    // SAFETY: The sole acquired image is completely defined and returned to PRESENT.
    // The draw restores the view buffer state and retains its other bindings until retirement.
    let index = unsafe { queue.submit_raw_for_surface([commands], Some(surface)) }?;
    let keep_alive = (sky.clone(), color.clone(), encoded.clone());
    queue.on_submitted_work_done(move || drop(keep_alive));
    let _ = target.out_texture_color_attachment(None);
    world
        .resource_mut::<PendingCommandBuffers>()
        .record_external_submission(index);
    if sky.hand.is_some() {
        rig::replayed(world);
    }
    if sky.hud.is_some()
        && let Some(layer) = world.get::<UiLayerTexture>(entity)
    {
        layer.replayed();
    }
    crate::gpu_timing::raw_submitted(world);
    replay.submitted = true;
    Some(())
}
