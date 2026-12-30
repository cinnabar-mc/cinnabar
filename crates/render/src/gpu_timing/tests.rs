use super::*;
use crate::render_test_support::record;
use bevy::prelude::Component;
use bevy::{ecs::system::RunSystemOnce, render::renderer::PendingCommandBuffers};
use render_scene::RuntimeStage;

/// Bevy tonemaps an SDR image target in a separate pass, which the marker gate must not drop.
#[test]
fn post_process_markers_follow_each_views_prepared_passes() {
    use bevy::{
        anti_alias::fxaa::Fxaa,
        camera::{Hdr, RenderTarget},
        prelude::*,
        render::{camera::ExtractedCamera, renderer::CurrentView, view::Tonemapping},
    };
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_plugins(bevy::window::WindowPlugin {
            primary_window: None,
            ..default()
        })
        .add_plugins((bevy::asset::AssetPlugin::default(), TransformPlugin))
        .add_plugins(crate::chunk::noop_render_plugin(wgpu::Features::empty()))
        .add_plugins((
            bevy::image::ImagePlugin::default(),
            bevy::mesh::MeshPlugin,
            bevy::camera::CameraPlugin,
            bevy::core_pipeline::CorePipelinePlugin,
        ));
    let target = Image::new_target_texture(8, 8, wgpu::TextureFormat::Rgba8Unorm, None);
    let target = app.world_mut().resource_mut::<Assets<Image>>().add(target);
    let camera = app
        .world_mut()
        .spawn((Camera3d::default(), RenderTarget::Image(target.into())))
        .id();
    app.finish();
    app.cleanup();
    for (hdr, method, fxaa, expected) in [
        (false, Tonemapping::Linear, None, (true, false)),
        (false, Tonemapping::None, Some(true), (false, true)),
        (true, Tonemapping::Linear, Some(false), (true, false)),
        (true, Tonemapping::None, None, (false, false)),
    ] {
        let mut settings = app.world_mut().entity_mut(camera);
        settings.insert(method).remove::<Hdr>();
        if hdr {
            settings.insert(Hdr);
        }
        // The first frame prepares the target image.
        app.update();
        app.update();
        let world = app.sub_app_mut(RenderApp).world_mut();
        let view = world
            .query_filtered::<Entity, With<ExtractedCamera>>()
            .single(world)
            .unwrap();
        world.insert_resource(CurrentView(view));
        world.entity_mut(view).remove::<Fxaa>();
        if let Some(enabled) = fxaa {
            world.entity_mut(view).insert(Fxaa {
                enabled,
                ..default()
            });
        }
        assert_eq!(
            (
                world.run_system_once(separate_tonemapping).unwrap(),
                world.run_system_once(fxaa_enabled).unwrap(),
            ),
            expected,
            "HDR {hdr}, {method:?}"
        );
    }
}

#[test]
fn readback_covers_only_the_used_timestamp_prefix() {
    let pair = 2 * TIMESTAMP_BYTES;
    assert_eq!(readback_bytes(0, 0), 0);
    assert_eq!(readback_bytes(1, 0), pair);
    assert_eq!(readback_bytes(PASS_SPANS, 0), u64::from(PASS_SPANS) * pair);
    assert_eq!(readback_bytes(0, 1), u64::from(PASS_SPANS + 1) * pair);
    assert_eq!(readback_bytes(2, DRAW_SPANS), SLOT_BYTES);
}

/// A claimed slot alone is not GPU work and must not create a command buffer.
#[test]
fn an_empty_readback_needs_no_encoder_and_releases_its_slot() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut timestamps = GpuTimestamps::new(&device, &queue, true).unwrap();
    timestamps.begin(1, |_, _, _| unreachable!());
    let mut world = World::new();
    world.insert_resource(timestamps);
    assert!(run_readback(&mut world, &device).is_empty());
    let mut timestamps = world.remove_resource::<GpuTimestamps>().unwrap();
    timestamps.request_readback(&crate::device_poll::FrameWork::immediate(queue));
    assert!(timestamps.ring.oldest_in_flight().is_none());
}

/// An untimed system does not need a render device or pending command buffers.
#[cfg(not(feature = "tracy"))]
#[test]
fn an_unlabelled_system_needs_no_timing_context() {
    let mut world = World::new();
    let calls = Arc::new(AtomicU32::new(0));
    let seen = calls.clone();
    let mut schedule = bevy::ecs::schedule::Schedule::default();
    schedule.add_systems(profiled(
        move || {
            seen.fetch_add(1, Ordering::Relaxed);
        },
        None,
        "untimed",
    ));
    schedule.run(&mut world);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

/// Reusing the same system must never close the previous frame's detailed span.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_coarse_frame_between_detailed_frames_only_marks_the_root() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let (mut world, runs) = timed_world();
    world.schedule_scope(Core3d, |_, schedule| {
        schedule.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
    });
    world.insert_resource(GpuTimestamps::new(&device, &queue, false).unwrap());
    for (id, detail) in [true, false, true].into_iter().enumerate() {
        let mut timestamps = world.resource_mut::<GpuTimestamps>();
        timestamps.pass_detail = detail;
        timestamps.begin(id as u64, |_, _, _| {});
        MARKER_PASSES.with(|count| count.set(0));
        if !detail {
            world.run_system_once(begin_coarse_graph).unwrap();
        }
        queue.submit(run_opaque(&mut world, &device));
        assert_eq!(
            MARKER_PASSES.with(std::cell::Cell::get),
            if detail { 2 } else { 1 }
        );
        let mut timestamps = world.resource_mut::<GpuTimestamps>();
        finish_frame(&mut timestamps, &device, &queue);
        complete_readback(&mut timestamps, &device, &queue);
    }
    assert_eq!(runs.load(Ordering::Relaxed), 3);
}

#[test]
fn shaderpack_owned_query_policy_claims_only_detailed_owned_passes() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    for detailed in [false, true] {
        for owned_passes in [false, true] {
            let mut timestamps = GpuTimestamps::new(&device, &queue, detailed).unwrap();
            timestamps.begin(0, |_, _, _| unreachable!("first frame has no readback"));
            let span =
                timestamps.shaderpack_owned_span(RuntimeStage::GpuShaderpackOpaque, owned_passes);
            assert_eq!(span.is_some(), detailed && owned_passes);
            if let Some(span) = span {
                assert!(std::ptr::eq(span.queries, &timestamps.queries));
                assert_eq!(span.begin, 0);
            }
        }
    }
}

#[test]
fn shaderpack_owned_pass_queries_follow_frame_detail() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    for detailed in [false, true] {
        let mut timestamps = GpuTimestamps::new(&device, &queue, detailed).unwrap();
        timestamps.begin(0, |_, _, _| unreachable!("first frame has no readback"));
        let expected = detailed && cfg!(target_os = "macos");
        let stages = [
            RuntimeStage::GpuShaderpackOpaque,
            RuntimeStage::GpuShaderpackDeferred,
            RuntimeStage::GpuShaderpackComposite,
        ];
        for stage in stages {
            let render = timestamps.shaderpack_render_pass(stage);
            let compute = timestamps.shaderpack_compute_pass(stage);
            assert_eq!(render.is_some(), expected);
            assert_eq!(compute.is_some(), expected);
            if let (Some(render), Some(compute)) = (render, compute) {
                assert!(std::ptr::eq(render.query_set, &timestamps.queries));
                assert!(std::ptr::eq(compute.query_set, &timestamps.queries));
                assert_eq!(
                    render.end_of_pass_write_index,
                    render.beginning_of_pass_write_index.map(|index| index + 1)
                );
                assert_eq!(
                    compute.beginning_of_pass_write_index,
                    render.end_of_pass_write_index.map(|index| index + 1)
                );
            }
        }
        assert_eq!(
            timestamps.frame.passes.load(Ordering::Relaxed),
            if expected { stages.len() as u32 * 2 } else { 0 }
        );
    }
}

thread_local! {
    /// Timestamp-only marker passes recorded on this thread.
    pub(super) static MARKER_PASSES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// With encoder timestamps the whole-frame bracket records no timestamp-only pass and still
/// reads back as complete whole-frame evidence; without them it falls back to two marker passes.
#[test]
#[cfg(not(target_os = "macos"))]
fn encoder_timestamps_bracket_the_frame_without_marker_passes() {
    for (features, marker_passes) in [
        (wgpu::Features::empty(), 2),
        (wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS, 0),
    ] {
        let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY | features);
        let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
        timestamps.begin(1, |_, _, _| unreachable!("no readback yet"));
        let mut world = World::new();
        world.insert_resource(timestamps);
        world.insert_resource(device.clone());
        world.init_resource::<PendingCommandBuffers>();
        MARKER_PASSES.with(|passes| passes.set(0));
        world.run_system_once(begin_coarse_graph).unwrap();
        world.run_system_once(encode_readback).unwrap();
        assert_eq!(MARKER_PASSES.with(std::cell::Cell::get), marker_passes);
        queue.submit(
            world
                .resource_mut::<PendingCommandBuffers>()
                .finish()
                .collect::<Vec<_>>(),
        );
        let mut timestamps = world.remove_resource::<GpuTimestamps>().unwrap();
        timestamps.request_readback(&crate::device_poll::FrameWork::immediate(queue.clone()));
        complete_readback(&mut timestamps, &device, &queue);
        let mut whole_frames = 0;
        timestamps.begin(2, |id, _, whole_frame| {
            assert_eq!(id, 1);
            assert!(whole_frame);
            whole_frames += 1;
        });
        assert_eq!(whole_frames, 1);
    }
}

/// Creates a validation device with the requested timestamp capabilities.
pub(crate) fn noop_device(features: wgpu::Features) -> (RenderDevice, RenderQueue) {
    bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::NOOP,
        backend_options: wgpu::BackendOptions {
            noop: wgpu::NoopBackendOptions {
                enable: true,
                ..Default::default()
            },
            ..Default::default()
        },
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter =
        bevy::tasks::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let (device, queue) = bevy::tasks::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        ..Default::default()
    }))
    .unwrap();
    (RenderDevice::from(device), RenderQueue::new(queue))
}

/// Records one frame and returns the GPU stages attributed to its draw commands.
pub(crate) fn draw_stages(world: &mut World, draw: impl FnOnce(&mut World)) -> Vec<RuntimeStage> {
    let mut timestamps = GpuTimestamps::new(
        world.resource::<RenderDevice>(),
        world.resource::<RenderQueue>(),
        true,
    )
    .unwrap();
    timestamps.begin(0, |_, _, _| unreachable!("first frame has no readback"));
    world.insert_resource(timestamps);
    draw(world);
    let timestamps = world.remove_resource::<GpuTimestamps>().unwrap();
    (0..timestamps.frame.draws.load(Ordering::Relaxed))
        .map(|index| {
            RuntimeStage::ALL[timestamps.frame.stages[(PASS_SPANS + index) as usize]
                .load(Ordering::Relaxed) as usize]
        })
        .collect()
}

/// Resolves submitted frame spans and requests their asynchronous readback.
pub(super) fn finish_frame(
    timestamps: &mut GpuTimestamps,
    device: &RenderDevice,
    queue: &RenderQueue,
) {
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    timestamps.encode_readback(&mut encoder);
    queue.submit([encoder.finish()]);
    timestamps.request_readback(&crate::device_poll::FrameWork::immediate(queue.clone()));
}

/// Completes pending samples and their readback copies before inspecting decoded frames.
pub(super) fn complete_readback(
    timestamps: &mut GpuTimestamps,
    device: &RenderDevice,
    queue: &RenderQueue,
) {
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    if cfg!(target_os = "macos") {
        finish_frame(timestamps, device, queue);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }
}

#[test]
#[cfg(not(target_os = "macos"))]
fn latency_review_coarse_span_is_open_before_upload_prefix() {
    use bevy::render::renderer::{RenderGraph, RenderGraphSystems};
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
    timestamps.begin(1, |_, _, _| unreachable!("no readback yet"));
    let mut world = World::new();
    world.insert_resource(device.clone());
    world.insert_resource(timestamps);
    world.init_resource::<PendingCommandBuffers>();
    let mut graph = RenderGraph::base_schedule();
    graph.add_systems(
        (|world: &World| {
            let timestamps = world.resource::<GpuTimestamps>();
            assert_ne!(
                timestamps.frame.open_frame.load(Ordering::Acquire),
                NO_SPAN,
                "upload-prefix execution must be covered before camera work starts"
            );
        })
        .in_set(RenderGraphSystems::Render),
    );
    world.add_schedule(graph);
    install_readback(&mut world);
    world.run_schedule(RenderGraph);
    queue.submit(
        world
            .resource_mut::<PendingCommandBuffers>()
            .finish()
            .collect::<Vec<_>>(),
    );
    let mut timestamps = world.remove_resource::<GpuTimestamps>().unwrap();
    timestamps.request_readback(&crate::device_poll::FrameWork::immediate(queue.clone()));
    complete_readback(&mut timestamps, &device, &queue);
    let mut read = false;
    timestamps.begin(2, |id, _, complete| {
        assert_eq!(id, 1);
        assert!(
            complete,
            "the complete root-graph bracket is valid controller evidence"
        );
        read = true;
    });
    assert!(read);
}

#[test]
fn latency_review_camera_only_span_cannot_prove_complete_gpu_coverage() {
    if cfg!(target_os = "macos") {
        return;
    }
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
    timestamps.begin(1, |_, _, _| unreachable!("no readback yet"));
    let mut world = World::new();
    world.insert_resource(timestamps);
    let (_, buffers) = record(&mut world, &device, |world, context| {
        timed(world, context, RuntimeStage::GpuOpaque, |_| {});
    });
    queue.submit(buffers);
    let mut timestamps = world.remove_resource::<GpuTimestamps>().unwrap();
    finish_frame(&mut timestamps, &device, &queue);
    complete_readback(&mut timestamps, &device, &queue);
    let mut read = false;
    timestamps.begin(2, |id, _, complete| {
        assert_eq!(id, 1);
        assert!(
            !complete,
            "a camera-only span omits uploads before the camera"
        );
        read = true;
    });
    assert!(read);
}

#[test]
#[cfg(not(target_os = "macos"))]
fn latency_cadence_full_query_ring_keeps_the_current_depth() {
    use crate::present_mode::{PresentModePolicy, frame_latency::adaptive::AdaptiveFrameLatency};
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
    for _ in 0..SLOTS {
        let slot = timestamps.ring.acquire().unwrap();
        timestamps.ring.submit(slot);
    }
    let policy = PresentModePolicy::default();
    policy.publish_frame_latency(std::num::NonZeroU32::MIN);
    let depth = policy.frame_latency_for_vsync(true);
    let mut world = World::new();
    world.insert_resource(timestamps);
    world.insert_resource(policy.clone());
    world.insert_resource(AdaptiveFrameLatency::default());
    world.insert_resource(RuntimeStageProfiler::default());
    world.run_system_once(begin_gpu_frame).unwrap();
    assert_eq!(policy.frame_latency_for_vsync(true), depth);
}

#[cfg(target_os = "macos")]
#[test]
fn completed_metal_samples_drain_when_every_readback_slot_is_occupied() {
    bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
    for _ in 0..SLOTS {
        let index = timestamps.ring.acquire().unwrap();
        timestamps.slots[index].passes = 1;
        timestamps.slots[index].stages[0] = RuntimeStage::GpuOpaque;
        timestamps.slots[index]
            .state
            .store(WRITTEN, Ordering::Release);
        timestamps.ring.submit(index);
    }
    timestamps.begin(0, |_, _, _| {
        panic!("completed samples still need a readback copy")
    });
    assert!(timestamps.open_pass(RuntimeStage::GpuUi).is_none());
    let mut world = World::new();
    world.insert_resource(timestamps);
    let submissions = crate::device_poll::submission_marker(&queue);
    let buffers = run_readback(&mut world, &device);
    assert_eq!(
        crate::device_poll::submission_marker(&queue),
        submissions + 1
    );
    queue.submit(buffers);
    let mut timestamps = world.remove_resource::<GpuTimestamps>().unwrap();
    timestamps.request_readback(&crate::device_poll::FrameWork::immediate(queue.clone()));
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let mut frames = Vec::new();
    timestamps.begin(0, |_, frame, _| frames.push(*frame));
    assert_eq!(frames.len(), SLOTS);
    assert!(timestamps.ring.oldest_in_flight().is_none());
    assert!(timestamps.open_pass(RuntimeStage::GpuUi).is_some());
}

/// Runs the production readback system after all drawing commands have been recorded.
pub(super) fn run_readback(world: &mut World, device: &RenderDevice) -> Vec<wgpu::CommandBuffer> {
    world.insert_resource(device.clone());
    world.init_resource::<PendingCommandBuffers>();
    world.run_system_once(encode_readback).unwrap();
    world
        .resource_mut::<PendingCommandBuffers>()
        .finish()
        .collect::<Vec<_>>()
}

/// Deferred passes and draws belong to the same readback as synchronously recorded work.
#[test]
fn readback_includes_queries_allocated_by_parallel_recording() {
    let pool = bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    let features = wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    let (device, queue) = noop_device(features);
    for synchronous in [false, true] {
        let mut timestamps = GpuTimestamps::new(&device, &queue, true).unwrap();
        timestamps.begin(0, |_, _, _| unreachable!("first frame has no readback"));
        let mut world = World::new();
        world.insert_resource(timestamps);
        let (_, mut buffers) = record(&mut world, &device, |world, context| {
            let timestamps = world.resource::<GpuTimestamps>();
            if synchronous {
                let span = timestamps.open_pass(RuntimeStage::GpuUi).unwrap();
                context
                    .command_encoder()
                    .write_timestamp(span.queries, span.begin);
                context
                    .command_encoder()
                    .write_timestamp(span.queries, span.begin + 1);
            }
            let generated = pool.scope(|scope| {
                scope.spawn(async {
                    let mut encoder = device.create_command_encoder(&Default::default());
                    for span in [
                        timestamps.open_pass(RuntimeStage::GpuOpaque).unwrap(),
                        timestamps.open_draw(RuntimeStage::GpuActors).unwrap(),
                    ] {
                        encoder.write_timestamp(span.queries, span.begin);
                        encoder.write_timestamp(span.queries, span.begin + 1);
                    }
                    encoder.finish()
                });
            });
            for buffer in generated {
                context.add_command_buffer(buffer);
            }
        });
        buffers.extend(run_readback(&mut world, &device));
        queue.submit(buffers);
        let mut timestamps = world.remove_resource::<GpuTimestamps>().unwrap();
        timestamps.request_readback(&crate::device_poll::FrameWork::immediate(queue.clone()));
        let slot = &timestamps.slots[timestamps.ring.oldest_in_flight().unwrap()];
        let expected = if synchronous {
            vec![RuntimeStage::GpuUi, RuntimeStage::GpuOpaque]
        } else {
            vec![RuntimeStage::GpuOpaque]
        };
        assert_eq!(slot.stages[..slot.passes as usize], expected);
        assert_eq!(slot.draws, 1);
        assert_eq!(slot.stages[PASS_SPANS as usize], RuntimeStage::GpuActors);
        complete_readback(&mut timestamps, &device, &queue);
        let mut readbacks = 0;
        timestamps.begin(0, |_, _, _| readbacks += 1);
        assert_eq!(readbacks, 1);
    }
}

/// A render schedule whose timed opaque system counts executions.
fn timed_world() -> (World, Arc<AtomicU32>) {
    let runs = Arc::new(AtomicU32::new(0));
    let counter = runs.clone();
    let mut world = World::new();
    let mut schedule = bevy::ecs::schedule::Schedule::new(Core3d);
    schedule.add_systems(profiled(
        move || {
            counter.fetch_add(1, Ordering::Relaxed);
        },
        Some(RuntimeStage::GpuOpaque),
        "fixture opaque",
    ));
    world.add_schedule(schedule);
    (world, runs)
}

/// Runs the timed opaque system and returns its deferred command buffers.
fn run_opaque(world: &mut World, device: &RenderDevice) -> Vec<wgpu::CommandBuffer> {
    world.insert_resource(device.clone());
    world.init_resource::<PendingCommandBuffers>();
    world.run_schedule(Core3d);
    world
        .resource_mut::<PendingCommandBuffers>()
        .finish()
        .collect::<Vec<_>>()
}

#[test]
fn missing_timestamp_feature_runs_nodes_untimed() {
    let (device, queue) = noop_device(wgpu::Features::empty());
    assert!(GpuTimestamps::new(&device, &queue, true).is_none());
    let (mut world, runs) = timed_world();
    assert!(run_opaque(&mut world, &device).is_empty());
    assert_eq!(runs.load(Ordering::Relaxed), 1);
}

#[test]
fn timed_frame_is_read_back_on_a_later_frame_without_waiting() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let (mut world, runs) = timed_world();
    let mut timestamps = GpuTimestamps::new(&device, &queue, true).unwrap();
    assert!(!timestamps.draw_spans);
    let mut frames = Vec::new();
    timestamps.begin(42, |_, frame, _| frames.push(*frame));
    world.insert_resource(timestamps);

    let mut buffers = run_opaque(&mut world, &device);
    if cfg!(target_os = "macos") {
        let (_, encoded) = record(&mut world, &device, |world, context| {
            let writes = render_pass_timestamps(world, RuntimeStage::GpuOpaque).unwrap();
            context
                .command_encoder()
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("NOOP readback lifecycle"),
                    timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                        query_set: writes.query_set,
                        beginning_of_pass_write_index: writes.beginning_of_pass_write_index,
                        end_of_pass_write_index: writes.end_of_pass_write_index,
                    }),
                });
        });
        buffers.extend(encoded);
    }
    assert!(!buffers.is_empty());
    queue.submit(buffers);
    let mut timestamps = world.remove_resource::<GpuTimestamps>().unwrap();
    assert_eq!(timestamps.frame.passes.load(Ordering::Relaxed), 1);
    finish_frame(&mut timestamps, &device, &queue);
    assert!(timestamps.ring.oldest_in_flight().is_some());
    assert!(frames.is_empty());

    complete_readback(&mut timestamps, &device, &queue);
    timestamps.begin(43, |id, frame, whole_frame| {
        assert_eq!(id, 42, "readback retains the recording frame's identity");
        assert!(
            !whole_frame,
            "a detailed pass is not complete coarse coverage"
        );
        frames.push(*frame);
    });
    assert_eq!(runs.load(Ordering::Relaxed), 1);
    assert_eq!(frames.len(), 1);
    // The NOOP backend writes no ticks, so the frame decodes to no durations.
    assert_eq!(frames[0].iter().count(), 0);
    assert!(timestamps.ring.oldest_in_flight().is_none());
}

#[test]
fn metal_wrappers_encode_no_synthetic_passes() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let (mut world, runs) = timed_world();
    let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
    timestamps.begin(0, |_, _, _| unreachable!("first frame has no readback"));
    world.insert_resource(timestamps);
    assert!(run_opaque(&mut world, &device).is_empty());
    let (_, buffers) = record(&mut world, &device, |world, context| {
        timed(world, context, RuntimeStage::GpuUi, |_| {})
    });
    assert!(buffers.is_empty());
    assert_eq!(runs.load(Ordering::Relaxed), 1);
    let timestamps = world.resource::<GpuTimestamps>();
    assert_eq!(timestamps.frame.passes.load(Ordering::Relaxed), 0);
    assert_eq!(timestamps.frame.draws.load(Ordering::Relaxed), 0);
}

/// Ordinary frames are timed whole, by Metal's frame markers or the graph's bracket, so their
/// passes must not pay for queries.
#[test]
fn owned_pass_queries_follow_frame_detail() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    for detailed in [false, true] {
        let mut timestamps = GpuTimestamps::new(&device, &queue, detailed).unwrap();
        timestamps.begin(0, |_, _, _| unreachable!("first frame has no readback"));
        let mut world = World::new();
        world.insert_resource(timestamps);
        let expected = detailed && cfg!(target_os = "macos");
        for stage in [RuntimeStage::GpuTransparent, RuntimeStage::GpuUi] {
            assert_eq!(render_pass_timestamps(&world, stage).is_some(), expected);
        }
        let timestamps = world.resource::<GpuTimestamps>();
        assert_eq!(
            timestamps.frame.passes.load(Ordering::Relaxed),
            if expected { 2 } else { 0 }
        );
    }
}

#[test]
fn metal_owned_pass_queries_reuse_bounded_storage() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut timestamps = GpuTimestamps::new(&device, &queue, true).unwrap();
    timestamps.begin(0, |_, _, _| unreachable!("first frame has no readback"));
    let mut world = World::new();
    world.insert_resource(timestamps);
    if !cfg!(target_os = "macos") {
        assert!(render_pass_timestamps(&world, RuntimeStage::GpuUi).is_none());
        assert_eq!(
            world
                .resource::<GpuTimestamps>()
                .frame
                .passes
                .load(Ordering::Relaxed),
            0
        );
        return;
    }
    for index in 0..PASS_SPANS {
        let writes = render_pass_timestamps(&world, RuntimeStage::GpuUi).unwrap();
        assert!(std::ptr::eq(
            writes.query_set,
            &world.resource::<GpuTimestamps>().queries
        ));
        assert_eq!(writes.beginning_of_pass_write_index, Some(index * 2));
        assert_eq!(writes.end_of_pass_write_index, Some(index * 2 + 1));
    }
    assert!(render_pass_timestamps(&world, RuntimeStage::GpuUi).is_none());
    assert_eq!(world.resource::<GpuTimestamps>().slots.len(), SLOTS);
}

/// Late terrain uses its owned pass only in detailed frames, without changing Metal timing.
#[test]
fn late_terrain_pass_queries_follow_frame_detail() {
    let stage = RuntimeStage::GPU
        .into_iter()
        .find(|stage| stage.name() == "gpu_terrain_late")
        .expect("late terrain has an ordinary GPU stage");
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    for detailed in [false, true] {
        let mut timestamps = GpuTimestamps::new(&device, &queue, detailed).unwrap();
        timestamps.begin(0, |_, _, _| unreachable!("first frame has no readback"));
        let mut world = World::new();
        world.insert_resource(timestamps);
        let writes = render_pass_timestamps(&world, stage);
        let expected = detailed && !cfg!(target_os = "macos");
        assert_eq!(writes.is_some(), expected);
        if let Some(writes) = writes {
            assert_eq!(writes.beginning_of_pass_write_index, Some(0));
            assert_eq!(writes.end_of_pass_write_index, Some(1));
        }
        assert_eq!(
            world
                .resource::<GpuTimestamps>()
                .frame
                .passes
                .load(Ordering::Relaxed),
            u32::from(expected)
        );
    }
}

/// Compute timing uses one pair per existing pass, with no queries in ordinary or Metal frames.
#[test]
fn cull_compute_pass_queries_follow_frame_detail() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let stages = [
        RuntimeStage::GpuCullEarly,
        RuntimeStage::GpuCullHiz,
        RuntimeStage::GpuCullLate,
    ];
    for detailed in [false, true] {
        let mut timestamps = GpuTimestamps::new(&device, &queue, detailed).unwrap();
        timestamps.begin(0, |_, _, _| unreachable!("first frame has no readback"));
        let mut world = World::new();
        world.insert_resource(timestamps);
        let expected = detailed && !cfg!(target_os = "macos");
        let submissions = crate::device_poll::submission_marker(&queue);
        let (_, buffers) = record(&mut world, &device, |world, context| {
            for (index, stage) in stages.into_iter().enumerate() {
                let writes = compute_pass_timestamps(world, stage);
                assert_eq!(writes.is_some(), expected);
                if let Some(writes) = &writes {
                    assert_eq!(writes.beginning_of_pass_write_index, Some(index as u32 * 2));
                    assert_eq!(writes.end_of_pass_write_index, Some(index as u32 * 2 + 1));
                }
                context
                    .command_encoder()
                    .begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("cull timestamp regression"),
                        timestamp_writes: writes,
                    });
            }
        });
        assert_eq!(
            crate::device_poll::submission_marker(&queue),
            submissions + 1
        );
        assert_eq!(buffers.len(), 1);
        let timestamps = world.resource::<GpuTimestamps>();
        assert_eq!(
            timestamps.frame.passes.load(Ordering::Relaxed),
            if expected { stages.len() as u32 } else { 0 }
        );
        if expected {
            for (index, stage) in stages.into_iter().enumerate() {
                assert_eq!(
                    timestamps.frame.stages[index].load(Ordering::Relaxed),
                    stage as u8
                );
            }
        }
    }
}

#[test]
fn frame_without_spans_releases_its_slot() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
    for _ in 0..SLOTS * 2 {
        timestamps.begin(0, |_, _, _| unreachable!("no frame was submitted"));
        finish_frame(&mut timestamps, &device, &queue);
        assert!(timestamps.ring.oldest_in_flight().is_none());
    }
}

#[test]
fn ui_pass_categories_are_opt_in_and_do_not_duplicate_parent_spans() {
    bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    for enabled in [false, true] {
        let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
        timestamps.ui_categories = enabled;
        timestamps.begin(0, |_, _, _| unreachable!("first frame has no readback"));
        let mut world = World::new();
        world.insert_resource(timestamps);
        let (_, buffers) = record(&mut world, &device, |world, context| {
            timed(world, context, RuntimeStage::GpuUi, |_| {})
        });
        let parent_span = !cfg!(target_os = "macos") && !enabled;
        assert_eq!(buffers.is_empty(), !parent_span);
        let timestamps = world.resource::<GpuTimestamps>();
        assert_eq!(
            timestamps.frame.passes.load(Ordering::Relaxed),
            u32::from(parent_span)
        );
        for category in RuntimeStage::GPU_UI {
            let writes = ui_pass_timestamps(&world, category);
            if enabled {
                let writes = writes.expect("owned UI passes use timestamp-capable adapters");
                let span = writes.beginning_of_pass_write_index.unwrap() / 2;
                let stage = timestamps.frame.stages[span as usize].load(Ordering::Relaxed);
                assert_eq!(RuntimeStage::ALL[stage as usize], category);
                assert_eq!(writes.end_of_pass_write_index, Some(span * 2 + 1));
            } else {
                assert!(writes.is_none(), "ordinary rendering times whole frames");
            }
        }
        assert_eq!(
            timestamps.frame.passes.load(Ordering::Relaxed),
            if enabled {
                RuntimeStage::GPU_UI.len() as u32
            } else {
                u32::from(parent_span)
            }
        );
    }
}

/// Frames nothing inspects pass by pass open one whole-frame span, which the readback closes.
#[test]
fn unprofiled_frames_time_only_the_whole_frame() {
    if cfg!(target_os = "macos") {
        return;
    }
    bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let stages = [
        RuntimeStage::GpuOpaque,
        RuntimeStage::GpuTransparent,
        RuntimeStage::GpuBlit,
    ];
    for detail in [false, true] {
        let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
        timestamps.pass_detail = detail;
        timestamps.begin(0, |_, _, _| unreachable!("first frame has no readback"));
        let mut world = World::new();
        world.insert_resource(timestamps);
        let (_, buffers) = record(&mut world, &device, |world, context| {
            for stage in stages {
                timed(world, context, stage, |_| {});
            }
        });
        queue.submit(buffers);
        let mut timestamps = world.remove_resource::<GpuTimestamps>().unwrap();
        finish_frame(&mut timestamps, &device, &queue);
        let slot = &timestamps.slots[timestamps.ring.oldest_in_flight().unwrap()];
        let recorded = &slot.stages[..slot.passes as usize];
        if detail {
            assert_eq!(recorded, stages);
        } else {
            assert_eq!(recorded, [RuntimeStage::GpuFrame]);
        }
    }
}

/// The stage profiler or an explicit request, such as the F3 overlay's, times every pass.
#[test]
fn profiling_or_a_detail_request_times_every_pass() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    for (profiling, requested, detail) in [
        (false, false, false),
        (true, false, true),
        (false, true, true),
    ] {
        let mut world = World::new();
        world.insert_resource(GpuTimestamps::new(&device, &queue, false).unwrap());
        world.insert_resource(RuntimeStageProfiler::new(profiling));
        world.insert_resource(DetailedGpuTiming(requested));
        world.run_system_once(begin_gpu_frame).unwrap();
        assert_eq!(world.resource::<GpuTimestamps>().pass_detail, detail);
    }
}

/// The frame's own graph closes and copies its spans; a frame whose graph never resolved them
/// gives its slot back instead of mapping stale storage.
#[test]
fn spans_are_read_back_only_after_the_frame_graph_resolves_them() {
    if cfg!(target_os = "macos") {
        return;
    }
    bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
    timestamps.begin(0, |_, _, _| unreachable!("first frame has no readback"));
    let mut world = World::new();
    world.insert_resource(timestamps);
    let (_, buffers) = record(&mut world, &device, |world, context| {
        timed(world, context, RuntimeStage::GpuOpaque, |_| {})
    });
    queue.submit(buffers);
    let mut timestamps = world.remove_resource::<GpuTimestamps>().unwrap();
    timestamps.request_readback(&crate::device_poll::FrameWork::immediate(queue.clone()));
    assert!(
        timestamps.ring.oldest_in_flight().is_none(),
        "an unresolved frame maps nothing"
    );

    timestamps.begin(0, |_, _, _| unreachable!("nothing was read back"));
    world.insert_resource(timestamps);
    let (_, mut buffers) = record(&mut world, &device, |world, context| {
        timed(world, context, RuntimeStage::GpuOpaque, |_| {})
    });
    assert_ne!(
        world
            .resource::<GpuTimestamps>()
            .frame
            .open_frame
            .load(Ordering::Relaxed),
        NO_SPAN
    );
    buffers.extend(run_readback(&mut world, &device));
    assert_eq!(
        world
            .resource::<GpuTimestamps>()
            .frame
            .open_frame
            .load(Ordering::Relaxed),
        NO_SPAN
    );
    queue.submit(buffers);
    let mut timestamps = world.remove_resource::<GpuTimestamps>().unwrap();
    timestamps.request_readback(&crate::device_poll::FrameWork::immediate(queue.clone()));
    let slot = &timestamps.slots[timestamps.ring.oldest_in_flight().unwrap()];
    assert_eq!(
        slot.stages[..slot.passes as usize],
        [RuntimeStage::GpuFrame]
    );
}

#[test]
fn readback_includes_every_camera_in_submission_order() {
    use bevy::{
        core_pipeline::schedule::camera_driver,
        render::{
            camera::{SortedCamera, SortedCameras},
            renderer::{RenderGraph, ViewQuery},
        },
    };
    #[derive(Component)]
    struct CameraStage(RuntimeStage);
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut timestamps = GpuTimestamps::new(&device, &queue, true).unwrap();
    timestamps.begin(0, |_, _, _| unreachable!("first frame"));
    let mut world = World::new();
    world.insert_resource(device.clone());
    world.insert_resource(queue.clone());
    world.insert_resource(timestamps);
    world.init_resource::<PendingCommandBuffers>();
    let mut cameras = Vec::new();
    for (order, stage) in [RuntimeStage::GpuOpaque, RuntimeStage::GpuTransparent]
        .into_iter()
        .enumerate()
    {
        let camera = crate::render_test_support::camera(false);
        let output_mode = camera.output_mode;
        let entity = world.spawn((camera, CameraStage(stage))).id();
        cameras.push(SortedCamera {
            entity,
            order: order as isize,
            target: None,
            output_mode,
        });
    }
    world.insert_resource(SortedCameras(cameras));
    let mut views = bevy::ecs::schedule::Schedule::new(Core3d);
    views.add_systems(
        |world: &World, stage: ViewQuery<&CameraStage>, mut context: RenderContext| {
            let span = world
                .resource::<GpuTimestamps>()
                .open_pass(stage.into_inner().0)
                .unwrap();
            mark(
                context.command_encoder(),
                span.queries,
                span.begin,
                span.in_encoder,
            );
            mark(
                context.command_encoder(),
                span.queries,
                span.begin + 1,
                span.in_encoder,
            );
        },
    );
    world.add_schedule(views);
    let mut root = RenderGraph::base_schedule();
    root.add_systems(camera_driver.in_set(bevy::render::renderer::RenderGraphSystems::Render));
    world.add_schedule(root);
    install_readback(&mut world);
    world.run_schedule(RenderGraph);
    queue.submit(
        world
            .resource_mut::<PendingCommandBuffers>()
            .finish()
            .collect::<Vec<_>>(),
    );
    let mut timestamps = world.resource_mut::<GpuTimestamps>();
    timestamps.request_readback(&crate::device_poll::FrameWork::immediate(queue.clone()));
    let slot = &timestamps.slots[timestamps.ring.oldest_in_flight().unwrap()];
    assert_eq!(slot.passes, 2);
    assert_eq!(
        slot.stages[..2],
        [RuntimeStage::GpuOpaque, RuntimeStage::GpuTransparent]
    );
}

#[test]
fn draw_overflow_drops_categories_but_keeps_passes() {
    let features = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES;
    let (device, queue) = noop_device(features);
    assert!(
        !GpuTimestamps::new(&device, &queue, false)
            .unwrap()
            .draw_spans,
        "per-draw spans stay off without aggregate profiling"
    );
    let mut timestamps = GpuTimestamps::new(&device, &queue, true).unwrap();
    timestamps.begin(0, |_, _, _| {});
    assert!(timestamps.open_pass(RuntimeStage::GpuOpaque).is_some());
    let draws = (0..=DRAW_SPANS)
        .filter(|_| timestamps.open_draw(RuntimeStage::GpuActors).is_some())
        .count();
    assert_eq!(draws, DRAW_SPANS as usize);
    finish_frame(&mut timestamps, &device, &queue);
    let slot = timestamps.ring.oldest_in_flight().unwrap();
    assert_eq!(
        (timestamps.slots[slot].passes, timestamps.slots[slot].draws),
        (1, 0)
    );
    assert_eq!(timestamps.slots[slot].stages[0], RuntimeStage::GpuOpaque);
}

/// Pipelined rendering removes the render app during cleanup, before later plugins' hooks.
#[test]
fn timing_starts_inside_the_render_app_under_pipelined_rendering() {
    use bevy::render::pipelined_rendering::{PipelinedRenderingPlugin, RenderAppChannels};
    bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut render_app = bevy::app::SubApp::new();
    render_app
        .add_schedule(bevy::ecs::schedule::Schedule::new(RenderStartup))
        .insert_resource(device)
        .insert_resource(queue);
    let mut app = App::new();
    app.insert_sub_app(RenderApp, render_app);
    app.insert_resource(RuntimeStageProfiler::new(false));
    app.add_plugins((PipelinedRenderingPlugin, GpuTimingPlugin));
    app.finish();
    app.cleanup();
    assert!(app.get_sub_app(RenderApp).is_none());
    let mut channels = app
        .world_mut()
        .remove_resource::<RenderAppChannels>()
        .unwrap();
    let mut render_app = bevy::tasks::block_on(channels.recv()).unwrap();
    render_app.world_mut().run_schedule(RenderStartup);
    assert!(render_app.world().contains_resource::<GpuTimestamps>());
}

/// Supplies deterministic mapped timestamps without running GPU commands.
fn mapped_frame(
    timestamps: &mut GpuTimestamps,
    device: &RenderDevice,
    first: u64,
    last: u64,
    coverage: bool,
) {
    let index = timestamps.frame.slot.load(Ordering::Acquire) as usize;
    let slot = &mut timestamps.slots[index];
    slot.buffer = device.wgpu_device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("synthetic timing readback"),
        size: SLOT_BYTES,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: true,
    });
    {
        let mut bytes = slot.buffer.slice(..).get_mapped_range_mut().unwrap();
        bytes.slice(..8).copy_from_slice(&first.to_le_bytes());
        bytes.slice(8..16).copy_from_slice(&last.to_le_bytes());
    }
    slot.buffer.unmap();
    slot.buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, Result::unwrap);
    device.poll(wgpu::PollType::Poll).unwrap();
    slot.passes = 1;
    slot.stages[0] = RuntimeStage::GpuFrame;
    slot.graph_coverage = coverage;
    slot.state.store(MAPPED, Ordering::Release);
    timestamps.ring.submit(index);
}

/// A lost device can destroy a readback after it maps; its frame reports no spans.
#[test]
fn destroyed_mapped_readbacks_count_as_failed() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
    timestamps.begin(42, |_, _, _| unreachable!("first frame has no readback"));
    mapped_frame(&mut timestamps, &device, 100, 160, true);
    let slot = timestamps.ring.oldest_in_flight().unwrap();
    timestamps.slots[slot].buffer.destroy();
    let mut frames = Vec::new();
    timestamps.begin(43, |id, frame, whole| frames.push((id, *frame, whole)));
    assert_eq!(frames, [(42, GpuFrameTimes::default(), false)]);
    assert_eq!(timestamps.ring.oldest_in_flight(), None);
}

#[test]
fn idle_pairing_preserves_recording_identity_and_coverage() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
    let period = timestamps.period_ns;
    let mut frames = Vec::new();
    timestamps.begin(42, |_, _, _| unreachable!("first frame has no readback"));
    mapped_frame(&mut timestamps, &device, 100, 160, true);
    timestamps.begin(99, |id, frame, whole| frames.push((id, *frame, whole)));
    mapped_frame(&mut timestamps, &device, 200, 240, false);
    timestamps.begin(99, |id, frame, whole| frames.push((id, *frame, whole)));
    mapped_frame(&mut timestamps, &device, 300, 330, true);
    timestamps.begin(100, |id, frame, whole| frames.push((id, *frame, whole)));
    assert_eq!(
        frames.iter().map(|(id, _, _)| *id).collect::<Vec<_>>(),
        [42, 99, 99]
    );
    assert_eq!(
        frames
            .iter()
            .map(|(_, _, whole)| *whole)
            .collect::<Vec<_>>(),
        [true, false, true]
    );
    assert_eq!(frames[0].1.get(RuntimeStage::GpuIdle), None);
    assert_eq!(
        frames[1].1.get(RuntimeStage::GpuIdle),
        Some(ticks_to_duration(40, period))
    );
    assert_eq!(
        frames[2].1.get(RuntimeStage::GpuIdle),
        Some(ticks_to_duration(60, period))
    );

    // A render frame with no recorded spans breaks the idle-time pair.
    finish_frame(&mut timestamps, &device, &queue);
    timestamps.begin(101, |_, _, _| {
        unreachable!("the preceding frame had no spans")
    });
    mapped_frame(&mut timestamps, &device, 400, 430, true);
    timestamps.begin(102, |id, frame, whole| {
        assert_eq!(id, 101);
        assert!(whole);
        assert_eq!(frame.get(RuntimeStage::GpuIdle), None);
    });
}

/// Raster profiling includes both the reset compute pass and the fragment box test.
#[test]
fn raster_pass_queries_include_compute_and_render_work_only_in_detailed_frames() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    for detailed in [false, true] {
        let mut timestamps = GpuTimestamps::new(&device, &queue, detailed).unwrap();
        timestamps.begin(0, |_, _, _| unreachable!("first frame has no readback"));
        let mut world = World::new();
        world.insert_resource(timestamps);
        let reset = compute_pass_timestamps(&world, RuntimeStage::GpuCullRaster);
        let draw = render_pass_timestamps(&world, RuntimeStage::GpuCullRaster);
        let expected = detailed && !cfg!(target_os = "macos");
        assert_eq!(reset.is_some(), expected);
        assert_eq!(
            draw.is_some(),
            expected,
            "box fragments must be included in the raster GPU span"
        );
        assert_eq!(
            world
                .resource::<GpuTimestamps>()
                .frame
                .passes
                .load(Ordering::Relaxed),
            if expected { 2 } else { 0 }
        );
    }
}
