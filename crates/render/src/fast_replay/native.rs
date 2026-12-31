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
use bevy::{
    app::SubApp,
    render::{
        Render, RenderSystems,
        diagnostic::DiagnosticsRecorder,
        gpu_readback::Readback,
        renderer::{
            PendingCommandBuffers, RenderAdapterInfo, RenderContext, RenderDevice, RenderGraph,
            RenderGraphSystems, RenderQueue, frame_tail_submission,
        },
        view::{
            ViewDepthStencilTexture, ViewTarget, ViewUniforms,
            window::{ExtractedWindow, create_surfaces, need_surface_configuration},
        },
    },
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};
use wgpu::hal::api::Vulkan;

#[path = "direct.rs"]
pub(super) mod direct;

#[path = "record.rs"]
pub(super) mod record;

#[derive(Resource, Default)]
struct Replay {
    direct: direct::State,
    submitted: bool,
    reason: Option<Skip>,
    shadow_drawn: AtomicBool,
    hand_drawn: AtomicBool,
    late_drawn: AtomicBool,
    witnessed: AtomicBool,
    rgb_only: AtomicBool,
    recordings: Vec<(ImageKey, Arc<wgpu::ReusableRawCommandBuffer>)>,
    retirement: Option<Arc<Mutex<Retirement>>>,
    sky: Option<Arc<Sky>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ImageKey {
    pub(super) image: u64,
    pub(super) color: u64,
    pub(super) encoded: u64,
    pub(super) extent: wgpu::Extent3d,
    pub(super) format: wgpu::TextureFormat,
}

impl ImageKey {
    /// Bevy creates new wrappers each acquire. The Vulkan swapchain owns the underlying
    /// image views until reconfiguration, including the encoded HUD attachment.
    fn new(color: &wgpu::TextureView, encoded: &wgpu::TextureView) -> Option<Self> {
        let texture = color.texture();
        // SAFETY: ash represents these non-dispatchable handles as transparent u64s.
        // Read identity only, releasing each snatch guard before borrowing the next.
        unsafe {
            let image = std::mem::transmute::<_, u64>(texture.as_hal::<Vulkan>()?.raw_handle());
            let color = std::mem::transmute::<_, u64>(color.as_hal::<Vulkan>()?.raw_handle());
            let encoded = std::mem::transmute::<_, u64>(encoded.as_hal::<Vulkan>()?.raw_handle());
            Some(Self {
                image,
                color,
                encoded,
                extent: texture.size(),
                format: texture.format(),
            })
        }
    }
}

pub(super) const CACHE_CAPACITY: usize = 8;

/// Reuse only an exact attachment match within the current sky and swapchain generation.
pub(super) fn cached<T: Clone>(
    entries: &mut Vec<(ImageKey, T)>,
    key: ImageKey,
    record: impl FnOnce() -> Option<T>,
) -> Option<T> {
    if let Some((_, commands)) = entries.iter().find(|(prior, _)| *prior == key) {
        return Some(commands.clone());
    }
    let commands = record()?;
    if entries.len() == CACHE_CAPACITY {
        entries.remove(0);
    }
    entries.push((key, commands.clone()));
    Some(commands)
}

enum CommandsForFrame {
    Reusable(Arc<wgpu::ReusableRawCommandBuffer>),
    Once(wgpu::CommandBuffer),
}

struct KeepAlive {
    _commands: Option<Arc<wgpu::ReusableRawCommandBuffer>>,
    _sky: Arc<Sky>,
    _color: wgpu::TextureView,
    _encoded: wgpu::TextureView,
}

struct Retirement {
    device: wgpu::Device,
    frames: VecDeque<KeepAlive>,
}

impl Drop for Retirement {
    fn drop(&mut self) {
        // Repair and teardown may precede the polls which would normally retire these frames.
        if !self.frames.is_empty() {
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        }
    }
}

pub(super) const RETAINED_FRAMES: usize =
    crate::device_poll::MAX_FRAMES_IN_FLIGHT + crate::device_poll::DIRECT_POLL_BATCH;

/// The oldest batch has completed before the ring can wrap.
/// One replay per frame means skipped frames can only delay retirement.
pub(super) fn retain_frame<T>(frames: &mut VecDeque<T>, frame: T) {
    if frames.len() == RETAINED_FRAMES {
        frames.pop_front();
    }
    frames.push_back(frame);
}

/// Vulkan may recycle numeric image and view handles after the old swapchain is released.
fn release_surface(mut replay: ResMut<Replay>) {
    replay.recordings.clear();
    replay.retirement = None;
}

struct Sky {
    draws: draws::Draws,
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
    shadow: Option<crate::entity_shadow_render::ReplayShadow>,
    hand: Option<ReplayHand>,
    hand_layout: Option<wgpu::PipelineLayout>,
    hud: Option<ReplayHud>,
    hud_layout: Option<wgpu::PipelineLayout>,
    invert_layout: Option<wgpu::PipelineLayout>,
    terrain_layout: Option<wgpu::PipelineLayout>,
}

impl Sky {
    /// Tracked capture and raw replay leave these queue-written buffers in COPY_DST.
    fn uniforms(&self) -> impl Iterator<Item = &wgpu::Buffer> {
        std::iter::once(&self.uniform)
            .chain(&self.draws.actor_clock)
            .chain(&self.draws.nametag_clock)
    }
}

/// Decide after direct-output planning. Keep graph finalization and Bevy presentation.
pub(crate) fn install(app: &mut SubApp) {
    crate::device_poll::install(app);
    direct::install(app);
    app.insert_resource(RawHalOutcome::Skipped(Skip::NotFastFrame))
        .init_resource::<Replay>()
        .add_systems(
            Render,
            release_surface
                .run_if(need_surface_configuration)
                .in_set(RenderSystems::PrepareViews)
                .after(crate::present_mode::SurfaceLatencySet)
                .after(crate::present_mode::PresentModePolicySet)
                .before(create_surfaces),
        )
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
fn finish_capture(
    replay: Res<Replay>,
    layers: Query<&UiLayerTexture>,
    actors: Option<Res<crate::actor_render::ActorGpu>>,
    mut context: RenderContext,
) {
    let Some(sky) = &replay.sky else {
        return;
    };
    if !replay.witnessed.load(Ordering::Relaxed) {
        return;
    }
    if sky.shadow.is_some() && !replay.shadow_drawn.load(Ordering::Relaxed)
        || sky.hand.is_some() && !replay.hand_drawn.load(Ordering::Relaxed)
        || sky
            .terrain
            .as_ref()
            .is_some_and(|t| t.draws.iter().any(|d| d.late))
            && !replay.late_drawn.load(Ordering::Relaxed)
        || sky.draws.actor_clock.is_some()
            && !actors.is_some_and(|gpu| gpu.witnessed(sky.draws.receipts))
        || sky.hud.as_ref().is_some_and(|hud| {
            !layers
                .get(sky.entity)
                .is_ok_and(|layer| layer.replay_ready(hud))
        })
    {
        replay.witnessed.store(false, Ordering::Relaxed);
        return;
    }
    context.command_encoder().transition_resources(
        sky.uniforms().map(|buffer| wgpu::BufferTransition {
            buffer,
            state: wgpu::BufferUses::COPY_DST,
        }),
        // A shadow-only frame ends with sampled depth. Restore the raw entry state.
        sky.shadow.iter().map(|_| wgpu::TextureTransition {
            texture: sky.depth.texture(),
            selector: None,
            state: wgpu::TextureUses::DEPTH_WRITE,
        }),
    );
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

/// Only the captured camera's completed draw establishes stencil ownership.
pub(crate) fn shadow_drawn(world: &World, entity: Entity) {
    if let Some(r) = world.get_resource::<Replay>()
        && r.sky
            .as_ref()
            .is_some_and(|sky| sky.entity == entity && sky.shadow.is_some())
    {
        r.shadow_drawn.store(true, Ordering::Relaxed);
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
        replay.shadow_drawn.store(false, Ordering::Relaxed);
        replay.hand_drawn.store(false, Ordering::Relaxed);
        replay.late_drawn.store(false, Ordering::Relaxed);
        if try_frame(world, &mut queries, &mut replay).is_none() {
            replay.recordings.clear();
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
            (
                old.shadow.as_ref().map(|s| &s.pipeline),
                old.shadow.as_ref().map(|s| &s.layout),
            ),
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
    let transparent = world
        .get_resource::<ViewSortedRenderPhases<Transparent3d>>()?
        .get(id)?;
    if !world
        .get_resource::<ViewBinnedRenderPhases<AlphaMask3d>>()?
        .get(id)?
        .is_empty()
        || crate::far_terrain::node::reads_depth(world, entity)
        || world
            .get_resource::<crate::actor::gpu::ArtworkRawViews>()
            .is_some_and(|r| r.0)
    {
        return None;
    }
    let device = world.get_resource::<RenderDevice>()?.wgpu_device();
    let shadow = if crate::entity_shadow_render::reads_depth(world, entity) {
        if backend != wgpu::Backend::Vulkan
            || !world
                .get_resource::<bevy::render::renderer::RenderAdapter>()?
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::READ_ONLY_DEPTH_STENCIL)
        {
            return None;
        }
        Some(crate::entity_shadow_render::replay(
            world,
            entity,
            |pipeline| layout(device, pipeline, false, replay.sky.as_deref()),
        )?)
    } else {
        None
    };
    replay.reason = fast.then_some(Skip::DepthStoreRetained);
    let culled = crate::chunk::late_depth(world, entity);
    let final_depth = if transparent.items.is_empty() {
        scene.opaque_only_depth()
            || shadow.is_some()
                && scene.depth_store(WorldPass::Opaque) == wgpu::StoreOp::Store
                && scene.depth_store(WorldPass::WorldUi) == wgpu::StoreOp::Store
                && !crate::chunk::direct_depth(world, entity)
                && !crate::chunk::blocks::drawing::contains(world, entity, None, None)
                && world
                    .get_resource::<render_scene::ViewmodelScene>()
                    .is_none_or(|v| v.frame.is_none())
            || culled && scene.depth_store(WorldPass::LateCull) == wgpu::StoreOp::Discard
    } else {
        scene.depth_store(WorldPass::Transparent) == wgpu::StoreOp::Discard
    };
    if !final_depth {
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
    replay.reason = fast.then_some(Skip::UnsupportedPhase);
    let mut capture = draws::Capture::new(world, entity, replay.sky.as_ref().map(|s| &s.draws))?;
    let terrain = if opaque.is_empty() && !culled {
        None
    } else {
        let Some(terrain) = terrain(world, entity, opaque, &mut capture) else {
            if !capture.opaque_rejected {
                replay.reason = fast.then_some(Skip::TerrainUnsupported);
            }
            return None;
        };
        terrain
    };
    capture.transparent(transparent)?;
    let extra = shadow.is_some() || capture.early.is_some() || !transparent.items.is_empty();
    if !capture.admitted(backend)
        || fast
            && !capture
                .draws
                .clocks_ready(world, world.resource::<FastReplayPatch>().partial_tick)
    {
        return None;
    }
    let draws = capture.draws;
    // CPU indirect batches also depend on the eye through solid-face selection.
    let camera = (extra || terrain.is_some()).then(|| {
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
            && sky.shadow == shadow
            && sky.hand == hand
            && sky.hud == hud
            && sky.terrain == terrain
            && sky.draws == draws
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
            replay.recordings.clear();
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
            replay.sky = Some(Arc::new(Sky {
                draws,
                light_revision,
                terrain,
                terrain_layout,
                camera,
                shadow,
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
    if encoded.texture() != &surface.texture {
        return None;
    }
    let sky = replay.sky.as_ref()?;
    let queue = world.get_resource::<RenderQueue>()?.clone();
    let commands = match backend {
        wgpu::Backend::Vulkan => reusable(&mut replay.recordings, device, sky, color, encoded)
            .map(CommandsForFrame::Reusable)
            .or_else(|| {
                record::record_raw::<Vulkan>(device, sky, color, encoded)
                    .map(CommandsForFrame::Once)
            }),
        #[cfg(target_os = "windows")]
        wgpu::Backend::Dx12 => {
            record::record_raw::<wgpu::hal::api::Dx12>(device, sky, color, encoded)
                .map(CommandsForFrame::Once)
        }
        _ => None,
    }?;
    let submit = submission_job(
        &mut replay.retirement,
        device,
        queue,
        commands,
        sky.clone(),
        color.clone(),
        encoded.clone(),
    );
    if let Some((tail, submission)) = frame_tail_submission(world) {
        let _ = target.out_texture_color_attachment(None);
        world
            .resource_mut::<PendingCommandBuffers>()
            .mark_external_deferred();
        // Bevy queues presentation after this job and consumes its index in the tail poll.
        submission.defer_submit(&tail, submit);
    } else {
        let index = submit()?;
        let _ = target.out_texture_color_attachment(None);
        world
            .resource_mut::<PendingCommandBuffers>()
            .record_external_submission(index);
    }
    if sky.draws.actor_clock.is_some() {
        world.resource::<crate::actor_render::ActorGpu>().replayed();
    }
    mark_submitted(world, sky);
    replay.submitted = true;
    Some(())
}

/// Record once per swapchain image while the witnessed bindings remain valid.
fn reusable(
    recordings: &mut Vec<(ImageKey, Arc<wgpu::ReusableRawCommandBuffer>)>,
    device: &wgpu::Device,
    sky: &Sky,
    color: &wgpu::TextureView,
    encoded: &wgpu::TextureView,
) -> Option<Arc<wgpu::ReusableRawCommandBuffer>> {
    cached(recordings, ImageKey::new(color, encoded)?, || {
        // SAFETY: Both views belong to this acquisition. Reconfiguration and sky
        // replacement invalidate recordings before the next lookup.
        unsafe {
            device.create_reusable_raw_command_buffer::<Vulkan>(
                Some("reusable native replay"),
                |raw| record::encode_raw_commands::<Vulkan>(raw, sky, color, encoded).is_some(),
            )
        }
        .map(Arc::new)
    })
}

/// Keep the recording and its borrowed GPU resources alive through retirement.
fn submission_job(
    retirement: &mut Option<Arc<Mutex<Retirement>>>,
    device: &wgpu::Device,
    queue: RenderQueue,
    commands: CommandsForFrame,
    sky: Arc<Sky>,
    color: wgpu::TextureView,
    encoded: wgpu::TextureView,
) -> impl FnOnce() -> Option<wgpu::SubmissionIndex> + Send + 'static {
    let retirement = retirement
        .get_or_insert_with(|| {
            Arc::new(Mutex::new(Retirement {
                device: device.clone(),
                frames: VecDeque::with_capacity(RETAINED_FRAMES),
            }))
        })
        .clone();
    move || {
        // SAFETY: The retained color view owns the current acquisition's texture. Both
        // paths define it completely, return it to PRESENT and restore shared states.
        // Reacquisition orders image access on the GPU. The Vulkan recording requires
        // SIMULTANEOUS_USE because the host may still see its last submission as pending.
        let surface = Some(color.texture());
        let (index, reusable) = unsafe {
            match commands {
                CommandsForFrame::Reusable(buffer) => (
                    queue.submit_reusable_raw_for_surface(&buffer, surface)?,
                    Some(buffer),
                ),
                CommandsForFrame::Once(buffer) => {
                    (queue.submit_raw_for_surface([buffer], surface)?, None)
                }
            }
        };
        let mut retirement = retirement.lock().unwrap_or_else(PoisonError::into_inner);
        retain_frame(
            &mut retirement.frames,
            KeepAlive {
                _commands: reusable,
                _sky: sky,
                _color: color,
                _encoded: encoded,
            },
        );
        Some(index)
    }
}

/// Publish the retained draw to its hand, HUD and timing owners.
fn mark_submitted(world: &mut World, sky: &Sky) {
    if sky.hand.is_some() {
        rig::replayed(world);
    }
    if sky.hud.is_some()
        && let Some(layer) = world.get::<UiLayerTexture>(sky.entity)
    {
        layer.replayed();
    }
    crate::gpu_timing::raw_submitted(world);
}
