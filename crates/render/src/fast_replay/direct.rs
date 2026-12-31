//! Replay a witnessed Vulkan frame without running the render schedules.
use super::*;
use crate::device_poll::{self, FrameCompletion, FrameSubmitted, FramesInFlight, WorkerSubmitGate};
use bevy::{
    camera::primitives::Frustum,
    ecs::system::SystemState,
    render::{
        pipelined_rendering::DirectFastRenderHook,
        renderer::{FrameTailOnRenderThread, SubmitInFrameTail},
        view::{
            window::{SurfaceData, screenshot::RenderScreenshotTargets},
            write_view_uniform_if_changed,
        },
    },
    shape::ViewFrustum,
};
use render_scene::{RuntimeStage, RuntimeStageProfiler};
use std::sync::OnceLock;
use web_time::Instant;

type Camera = (Mat4, Mat4, Option<Mat4>);
type Gate = SystemState<(Res<'static, WorkerSubmitGate>, FrameCompletion<'static>)>;

#[derive(Default)]
pub(super) struct State {
    lens: Option<(Entity, Mat4)>,
    windows: Option<QueryState<(&'static mut ExtractedWindow, &'static mut SurfaceData)>>,
    views: Option<QueryState<Entity, With<ExtractedView>>>,
    readbacks: Option<QueryState<Entity, With<Readback>>>,
    gate: Option<Gate>,
}

/// Preserve the extracted projection before world_projection offsets the eye.
pub(super) fn install(app: &mut SubApp) {
    app.insert_resource(DirectFastRenderHook(try_direct_frame))
        .add_systems(
            Render,
            remember_lens
                .run_if(full_frame)
                .after(RenderSystems::ExtractCommands)
                .before(RenderSystems::CreateViews),
        );
}

/// Screenshot requests survive a failed capture privately in Bevy until the next extraction.
fn remember_lens(
    views: Query<(Entity, &ExtractedView)>,
    screenshots: Option<Res<RenderScreenshotTargets>>,
    mut replay: ResMut<Replay>,
) {
    replay.direct.lens = views
        .single()
        .ok()
        .filter(|_| screenshots.is_none_or(|targets| targets.is_empty()))
        .map(|(entity, view)| (entity, view.clip_from_view));
}

/// A witnessed frame can bypass the graph only while its publication is still current.
pub(in crate::fast_replay) fn admitted(
    backend: wgpu::Backend,
    frame: Option<&FastRenderFrame>,
    patch: Option<&FastReplayPatch>,
    witnessed: bool,
    copies_pending: bool,
    requires_graph: bool,
) -> bool {
    backend == wgpu::Backend::Vulkan
        && frame.is_some_and(|frame| frame.0)
        && patch.is_some()
        && witnessed
        && !copies_pending
        && !requires_graph
}

/// Match world_projection's non-shaderpack eye shift without accumulating prior offsets.
pub(in crate::fast_replay) fn patched_camera(
    lens: Mat4,
    patch: &FastReplayPatch,
    culled: Option<Camera>,
) -> Option<(GlobalTransform, Mat4, Mat4)> {
    let transform = GlobalTransform::from(
        Transform::from_translation(patch.camera_translation).with_rotation(patch.camera_rotation),
    );
    let offset = transform.affine().matrix3.inverse() * patch.camera_remainder;
    let projection = lens * Mat4::from_translation(-offset);
    let matrix = transform.to_matrix();
    let clip = projection * matrix.inverse();
    if culled.is_some_and(|prior| prior != (matrix, projection, Some(clip))) {
        return None;
    }
    Some((transform, projection, clip))
}

/// Leave scheduled replay in charge of unsupported frames and acquisition recovery.
fn try_direct_frame(world: &mut World) -> bool {
    let frame_started = Instant::now();
    let Some(replay) = world.get_resource::<Replay>() else {
        return false;
    };
    let Some(info) = world.get_resource::<RenderAdapterInfo>() else {
        return false;
    };
    if !admitted(
        info.backend,
        world.get_resource(),
        world.get_resource(),
        replay.witnessed.load(Ordering::Relaxed),
        crate::upload_staging::copies_pending(world),
        crate::gpu_timing::requires_graph(world),
    ) || replay.sky.is_none()
        || crate::strict_webgpu::enabled()
        || world.contains_resource::<DiagnosticsRecorder>()
        || !world.contains_resource::<FrameTailOnRenderThread>()
        || !world.contains_resource::<SubmitInFrameTail>()
        || !world.contains_resource::<FrameSubmitted>()
        || !world.contains_resource::<FramesInFlight>()
        || !world.contains_resource::<WorkerSubmitGate>()
        || !world.contains_resource::<RawHalOutcome>()
        || !world
            .get_resource::<PendingCommandBuffers>()
            .is_some_and(PendingCommandBuffers::is_empty)
        || world
            .get_resource::<RenderScreenshotTargets>()
            .is_some_and(|targets| !targets.is_empty())
    {
        return false;
    }
    world.resource_scope(|world, mut replay: Mut<Replay>| {
        render(world, &mut replay, frame_started).is_some()
    })
}

/// Validate the retained bindings before changing the view or acquiring an image.
fn render(world: &mut World, replay: &mut Replay, frame_started: Instant) -> Option<()> {
    let sky = replay.sky.as_ref()?;
    let state = &mut replay.direct;
    let (entity, lens) = state.lens?;
    if entity != sky.entity
        || world
            .get_resource_ref::<crate::lighting::LightmapGpu>()
            .map(|light| light.last_changed().get())
            != sky.light_revision
        || state
            .readbacks
            .get_or_insert_with(|| world.query_filtered())
            .iter(world)
            .next()
            .is_some()
        || state
            .views
            .get_or_insert_with(|| world.query_filtered())
            .single(world)
            .ok()?
            != entity
    {
        return None;
    }
    let (tail, submission) = frame_tail_submission(world)?;
    let device = world.get_resource::<RenderDevice>()?.clone();
    let queue = world.get_resource::<RenderQueue>()?.clone();
    let windows = state.windows.get_or_insert_with(|| world.query());
    let (window, surface) = windows.single(world).ok()?;
    if !window.is_drawable(device.limits().max_texture_dimension_2d)
        || window.swap_chain_texture.is_some()
        || window.needs_initial_present
        || surface.requires_configuration(window)
    {
        return None;
    }
    let uniform: &wgpu::Buffer = world.get_resource::<ViewUniforms>()?.uniforms.buffer()?;
    if uniform != &sky.uniform {
        return None;
    }
    let patch = *world.resource::<FastReplayPatch>();
    let (transform, projection, clip) = patched_camera(lens, &patch, sky.camera)?;
    let mut view = world.get_mut::<ExtractedView>(entity)?;
    if view.world_from_view != transform
        || view.clip_from_view != projection
        || view.clip_from_world != Some(clip)
    {
        view.world_from_view = transform;
        view.clip_from_view = projection;
        view.clip_from_world = Some(clip);
        if let Some(far) = world.get::<Projection>(entity).map(|p| p.far())
            && let Some(mut frustum) = world.get_mut::<Frustum>(entity)
        {
            frustum.0 = ViewFrustum::from_clip_from_world_custom_far(
                &clip,
                &patch.camera_translation,
                &transform.back(),
                far,
            );
        }
    }
    write_view_uniform_if_changed(world)?;
    let tick = patch.partial_tick;
    if !sky.draws.clocks_ready(world, tick)
        || sky.draws.actor_clock.is_some() && !crate::actor_render::direct_update_clock(world, tick)
        || sky.draws.nametag_clock.is_some()
            && !crate::nametag_render::direct_update_clock(world, tick)
    {
        return None;
    }
    let uniform: &wgpu::Buffer = world.get_resource::<ViewUniforms>()?.uniforms.buffer()?;
    if uniform != &sky.uniform {
        return None;
    }
    let gate = state.gate.get_or_insert_with(|| Gate::new(world));
    let surface_profiler = world
        .get_resource::<RuntimeStageProfiler>()
        .filter(|p| p.active())
        .cloned();
    let (mut window, mut surface) = windows.single_mut(world).ok()?;
    let frame = timed(surface_profiler, RuntimeStage::SurfacePreparation, || {
        surface.try_acquire_direct_swapchain(&mut window, &device)
    })?;
    let color = frame.texture.create_view(&wgpu::TextureViewDescriptor {
        format: Some(surface.output_format()),
        ..default()
    });
    let encoded = frame.texture.create_view(&wgpu::TextureViewDescriptor {
        format: Some(frame.texture.format().remove_srgb_suffix()),
        usage: Some(wgpu::TextureUsages::RENDER_ATTACHMENT),
        ..default()
    });
    let Some(buffer) = reusable(
        &mut replay.recordings,
        device.wgpu_device(),
        sky,
        &color,
        &encoded,
    ) else {
        window.restore_direct_swapchain(frame, &surface);
        return None;
    };
    let submit = submission_job(
        &mut replay.retirement,
        device.wgpu_device(),
        queue.clone(),
        CommandsForFrame::Reusable(buffer),
        sky.clone(),
        color,
        encoded,
    );
    let profiler = world.get_resource::<RuntimeStageProfiler>();
    let timing = profiler
        .filter(|p| p.active())
        .map(|p| (p.clone(), Arc::new(OnceLock::new())));
    device_poll::defer_direct_poll(
        world,
        &tail,
        submission.clone(),
        gate.get(world).expect("validated worker gate and queue"),
        || {
            if let Some((_, start)) = &timing {
                let start = start.clone();
                tail.defer(move || {
                    let _ = start.set(Instant::now());
                });
            }
            let profile = timing.as_ref().map(|(p, _)| p.clone());
            submission.defer_submit(&tail, move || {
                timed(profile, RuntimeStage::RenderSubmit, submit)
            });
            let profile = timing.as_ref().map(|(p, _)| p.clone());
            tail.defer(move || {
                timed(profile, RuntimeStage::RenderPresent, || {
                    #[cfg(target_os = "windows")]
                    frame.present_in_tail(queue);
                    #[cfg(not(target_os = "windows"))]
                    frame.present(&queue);
                });
            });
        },
        {
            let timing = timing.clone();
            move |poll| {
                if let Some((profiler, start)) = timing {
                    let end = Instant::now();
                    profiler.record(RuntimeStage::RenderDevicePoll, poll, end - poll);
                    if let Some(&start) = start.get() {
                        profiler.record(RuntimeStage::RenderTail, start, end - start);
                    }
                }
            }
        },
    );
    replay.submitted = true;
    replay.reason = None;
    *world.resource_mut::<RawHalOutcome>() = RawHalOutcome::Submitted;
    mark_submitted(world, sky);
    if let Some(profiler) = world.get_resource::<RuntimeStageProfiler>() {
        profiler.record_raw_hal_hit();
        profiler.record(
            RuntimeStage::RenderFrame,
            frame_started,
            frame_started.elapsed(),
        );
    }
    Some(())
}

/// Time only work executed in the tail, excluding the handoff.
fn timed<T>(
    profiler: Option<RuntimeStageProfiler>,
    stage: RuntimeStage,
    work: impl FnOnce() -> T,
) -> T {
    let Some(profiler) = profiler else {
        return work();
    };
    let start = Instant::now();
    let result = work();
    profiler.record(stage, start, start.elapsed());
    result
}
