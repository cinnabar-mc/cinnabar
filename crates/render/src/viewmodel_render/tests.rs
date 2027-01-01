use super::*;
use render_scene::{ViewmodelCompletionGate, ViewmodelScene, ViewmodelToken};

fn empty_hand_world() -> World {
    use std::{
        future::Future,
        pin::pin,
        task::{Context, Poll, Waker},
    };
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
    let mut context = Context::from_waker(Waker::noop());
    let Poll::Ready(Ok(adapter)) =
        pin!(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).poll(&mut context)
    else {
        panic!("noop adapter must be immediate");
    };
    let Poll::Ready(Ok((device, queue))) =
        pin!(adapter.request_device(&wgpu::DeviceDescriptor::default())).poll(&mut context)
    else {
        panic!("noop device must be immediate");
    };
    hand_world(adapter, device, queue)
}

/// Real capability checks need a native adapter: Noop reports no texture format support.
#[allow(clippy::print_stderr, reason = "names the missing native GPU fixture")]
fn native_hand_world() -> Option<World> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = match bevy::tasks::block_on(instance.request_adapter(&default())) {
        Ok(adapter) if adapter.get_info().backend != wgpu::Backend::Noop => adapter,
        Ok(_) | Err(wgpu::RequestAdapterError::NotFound { .. }) => {
            eprintln!("skipping neutral hand depth allocation: missing native GPU adapter fixture");
            return None;
        }
        Err(error) => panic!("neutral hand depth allocation adapter: {error}"),
    };
    let (device, queue) = bevy::tasks::block_on(
        adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: wgpu::Limits {
                max_inter_stage_shader_variables: wgpu::Limits::default()
                    .max_inter_stage_shader_variables
                    .min(adapter.limits().max_inter_stage_shader_variables),
                ..wgpu::Limits::default().using_resolution(adapter.limits())
            },
            ..default()
        }),
    )
    .expect("neutral hand depth allocation device");
    Some(hand_world(adapter, device, queue))
}

/// Starts the actual hand owner on the fixture's matching adapter, device and queue.
fn hand_world(adapter: wgpu::Adapter, device: wgpu::Device, queue: wgpu::Queue) -> World {
    use bevy::ecs::system::RunSystemOnce;
    let device = RenderDevice::from(device);
    let adapter = RenderAdapter::new(adapter);
    let mut world = World::new();
    world.insert_resource(PipelineCache::new(device.clone(), true));
    world.insert_resource(device);
    world.insert_resource(adapter);
    world.insert_resource(RenderQueue::new(queue));
    world.init_resource::<ViewmodelCompletionGate>();
    world.init_resource::<ViewmodelScene>();
    world.init_resource::<HandDrawn>();
    world.init_resource::<crate::ui_render::UiHandCoverage>();
    world.run_system_once(init_gpu).unwrap();
    world
}

#[test]
fn every_empty_prepare_observes_device_replacement_and_refuses_until_actual_startup() {
    use bevy::ecs::system::RunSystemOnce;
    for clone_replacement in [false, true] {
        let mut world = empty_hand_world();
        world.resource_mut::<HandGpu>().pipeline_variants[0] =
            Some(CachedRenderPipelineId::INVALID);
        world.run_system_once(prepare).unwrap();
        assert!(
            world.resource::<HandGpu>().pipeline_variants[0].is_some(),
            "unchanged empty preparation preserves bounded cache"
        );
        let old_device = world.resource::<RenderDevice>().clone();
        let replacement = if clone_replacement {
            old_device
        } else {
            RenderDevice::from(wgpu::Device::noop(&wgpu::DeviceDescriptor::default()).0)
        };
        world.increment_change_tick();
        world.insert_resource(replacement);
        world.run_system_once(prepare).unwrap();
        assert!(
            world
                .resource::<HandGpu>()
                .pipeline_variants
                .iter()
                .all(Option::is_none)
        );
        for _ in 0..3 {
            world.resource_mut::<HandGpu>().pipeline_variants[0] =
                Some(CachedRenderPipelineId::INVALID);
            world.run_system_once(prepare).unwrap();
            let gpu = world.resource::<HandGpu>();
            assert!(gpu.pipeline_variants.iter().all(Option::is_none));
            assert!(
                gpu.token.is_none()
                    && gpu.vertices.is_none()
                    && gpu.skin.is_none()
                    && gpu.depth.is_none()
                    && gpu.bind_group.is_none()
                    && gpu.pipeline.is_none()
            );
        }
        world.run_system_once(init_gpu).unwrap();
        world.resource_mut::<HandGpu>().pipeline_variants[0] =
            Some(CachedRenderPipelineId::INVALID);
        world.run_system_once(prepare).unwrap();
        assert!(
            world.resource::<HandGpu>().pipeline_variants[0].is_some(),
            "only actual startup resets the observed refusal"
        );
    }
}

#[test]
fn shared_hand_device_observation_handles_wrap_and_fail_closed_unknown_gap() {
    use bevy::ecs::change_detection::{MAX_CHANGE_AGE, Tick};
    let mut observation = DeviceObservation::new(Tick::new(u32::MAX - 2));
    assert!(observation.observe(Tick::new(u32::MAX - 3), Tick::new(1), true));
    assert!(observation.observe(Tick::new(u32::MAX - 3), Tick::new(2), true));
    assert!(!observation.observe(Tick::new(3), Tick::new(4), true));
    assert!(!observation.observe(Tick::new(3), Tick::new(5), true));
    let mut observation = DeviceObservation::new(Tick::new(10));
    assert!(!observation.observe(Tick::new(0), Tick::new(10 + MAX_CHANGE_AGE), true));
    assert!(!observation.observe(Tick::new(0), Tick::new(11 + MAX_CHANGE_AGE), true));
}

#[test]
fn neutral_shader_validates_and_has_private_projection_abi() {
    let module = naga::front::wgsl::parse_str(include_str!("../viewmodel.wgsl")).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
    assert_eq!(size_of::<HandVertex>(), 20);
    let descriptor = hand_pipeline_descriptor(hand_layout());
    assert_eq!(
        descriptor.depth_stencil.unwrap().depth_compare,
        Some(CompareFunction::GreaterEqual)
    );
    assert_eq!(descriptor.vertex.buffers[0].array_stride, 20);
    assert!(
        descriptor.fragment.unwrap().targets[0]
            .as_ref()
            .unwrap()
            .blend
            .is_none()
    );
}

#[test]
fn hand_attachment_specialization_matches_hdr_and_msaa_without_world_depth() {
    for samples in [1, 2, 4, 8] {
        for format in render_scene::SCENE_FORMATS {
            let pipeline = specialized_hand_pipeline(hand_layout(), samples, format);
            assert_eq!(pipeline.multisample.count, samples);
            assert_eq!(
                pipeline.fragment.unwrap().targets[0]
                    .as_ref()
                    .unwrap()
                    .format,
                format
            );
            let depth = pipeline.depth_stencil.unwrap();
            assert_eq!(depth.format, TextureFormat::Depth32Float);
            assert_eq!(depth.depth_write_enabled, Some(true));
        }
    }
}

#[test]
fn hand_pipeline_variants_are_bounded_across_toggles_and_disabled_frames() {
    let mut entries = [None; crate::scene_target::HAND_VARIANTS];
    let mut creations = 0u32;
    let mut expected = [[0u32; 4]; render_scene::SCENE_FORMATS.len()];
    for cycle in 0..16 {
        for (format_index, format) in render_scene::SCENE_FORMATS.into_iter().enumerate() {
            for (sample_index, samples) in [1, 2, 4, 8].into_iter().enumerate() {
                let id = memoized_hand_pipeline(&mut entries, samples, format, || {
                    creations += 1;
                    creations
                })
                .unwrap();
                if cycle == 0 {
                    expected[format_index][sample_index] = id;
                }
                assert_eq!(id, expected[format_index][sample_index]);
            }
        }
    }
    assert_eq!(creations as usize, entries.len());
    assert_eq!(
        entries.iter().filter(|entry| entry.is_some()).count(),
        entries.len()
    );
    for unsupported in [0, 3, 16, u32::MAX] {
        assert!(
            memoized_hand_pipeline(
                &mut entries,
                unsupported,
                render_scene::SCENE_COLOR_FORMAT,
                || { panic!("unsupported key created pipeline") }
            )
            .is_none()
        );
    }
    assert_eq!(creations as usize, entries.len());
}

#[test]
fn actual_empty_hand_deactivation_preserves_variants_for_reenable() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.init_resource::<ViewmodelCompletionGate>();
    world.init_resource::<HandDrawn>();
    world.run_system_once(init_gpu).unwrap();
    let mut gpu = world.resource_mut::<HandGpu>();
    let mut creations = 0;
    for _ in 0..8 {
        for (samples, format) in [
            (1, render_scene::SCENE_COLOR_FORMAT),
            (4, render_scene::SCENE_HDR_FORMAT),
            (1, render_scene::SCENE_COLOR_FORMAT),
        ] {
            let selected =
                memoized_hand_pipeline(&mut gpu.pipeline_variants, samples, format, || {
                    creations += 1;
                    CachedRenderPipelineId::INVALID
                });
            assert!(selected.is_some());
            gpu.pipeline = selected;
            let before = gpu.pipeline_variants;
            deactivate_hand(&mut gpu);
            assert!(gpu.token.is_none());
            assert!(gpu.depth.is_none());
            assert_eq!(gpu.pipeline_variants, before);
        }
    }
    assert_eq!(creations, 2);
    assert_eq!(
        gpu.pipeline_variants
            .iter()
            .filter(|entry| entry.is_some())
            .count(),
        2
    );
}

#[test]
fn actual_missing_current_view_coverage_revokes_prior_completion() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.insert_resource(RenderQueue::new(queue));
    world.init_resource::<HandDrawn>();
    let gate = ViewmodelCompletionGate::default();
    let token = test_token();
    gate.select(Some(token));
    assert!(gate.complete(gate.reserve(token).unwrap()));
    world.insert_resource(gate.clone());
    let coverage = crate::ui_render::UiHandCoverage::default();
    coverage.clear();
    let batch = render_model::UiRenderBatch::new(
        0,
        render_model::UiScissor::new(0, 0, 640, 480),
        0,
        6,
        render_model::UI_BLEND_ALPHA,
    );
    let render_view = Entity::from_raw_u32(1).unwrap();
    gate.select(None);
    gate.select(Some(token));
    node::record_overlay_coverage(&coverage, &gate, token, render_view, token.owner, (7, 0, 0));
    assert!(
        coverage
            .range(render_view, token.owner, Some(7), &[batch], 6)
            .is_none()
    );
    assert!(gate.complete(gate.reserve(token).unwrap()));
    node::record_overlay_coverage(&coverage, &gate, token, render_view, token.owner, (7, 0, 0));
    assert_eq!(
        coverage.range(render_view, token.owner, Some(7), &[batch], 6),
        Some(0..6)
    );
    coverage.clear();
    assert!(
        coverage
            .range(render_view, token.owner, Some(7), &[batch], 6)
            .is_none()
    );
    world.run_system_once(init_gpu).unwrap();
    // Renderer recreation intentionally removed the earlier completion. This
    // witness then selects a fresh lifetime before testing missing node coverage.
    gate.select(Some(token));
    assert!(gate.complete(gate.reserve(token).unwrap()));
    world.resource_mut::<HandGpu>().token = Some(token);
    // No node recorded this intended view this frame: readiness and yesterday's
    // completion are insufficient, including a pipeline/resource-loss frame.
    world.run_system_once(submit_completion).unwrap();
    assert!(!gate.completed(token));
    assert!(gate.rejected(token));
}

#[test]
fn hand_completion_follows_the_frame_without_a_submit_of_its_own() {
    use bevy::{ecs::system::RunSystemOnce, render::render_resource::PollType};
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let queue = RenderQueue::new(queue);
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.insert_resource(queue.clone());
    world.init_resource::<HandDrawn>();
    let gate = ViewmodelCompletionGate::default();
    world.insert_resource(gate.clone());
    world.run_system_once(init_gpu).unwrap();
    let token = test_token();
    gate.select(Some(token));
    world.resource_mut::<HandGpu>().token = Some(token);
    *world.resource::<HandDrawn>().0.lock().unwrap() = Some(token);

    let baseline = crate::device_poll::submission_marker(&queue);
    queue.on_submitted_work_done(|| {});
    let callback_delta = crate::device_poll::submission_marker(&queue) - baseline;
    let before = crate::device_poll::submission_marker(&queue);
    world.run_system_once(submit_completion).unwrap();
    assert_eq!(
        crate::device_poll::submission_marker(&queue) - before,
        callback_delta,
        "hand completion only registers the frame callback"
    );
    world
        .resource::<RenderDevice>()
        .poll(PollType::wait_indefinitely())
        .unwrap();
    assert!(
        gate.completed(token),
        "the frame's completion publishes the hand"
    );
}

#[test]
fn an_unprepared_hand_submits_nothing_after_repeated_installation() {
    let mut world = crate::render_test_support::empty_render_world();
    crate::ui_render::install_overlay_graph(&mut world);
    world.insert_resource(Installed);
    install_hand_graph(&mut world);
    install_hand_graph(&mut world);
    crate::ui_render::install_overlay_graph(&mut world);
    crate::render_test_support::assert_empty_render(&mut world);
}

#[test]
fn both_plugin_orders_submit_nothing_without_a_prepared_view() {
    use bevy::{app::SubApp, ecs::schedule::Schedule, render::ExtractSchedule};
    for hand_first in [false, true] {
        let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let mut render_app = SubApp::new();
        render_app
            .insert_resource(RenderDevice::from(device))
            .insert_resource(RenderQueue::new(queue))
            .add_schedule(Core3d::base_schedule())
            .add_schedule(Schedule::new(RenderStartup))
            .add_schedule(Render::base_schedule())
            .add_schedule(Schedule::new(ExtractSchedule));
        let mut app = App::new();
        app.insert_resource(Assets::<Shader>::default())
            .insert_sub_app(RenderApp, render_app);
        if hand_first {
            app.add_plugins((
                ViewmodelRenderPlugin,
                crate::HandRigRenderPlugin,
                crate::ui_render::UiRenderPlugin,
            ));
        } else {
            app.add_plugins((
                crate::ui_render::UiRenderPlugin,
                crate::HandRigRenderPlugin,
                ViewmodelRenderPlugin,
            ));
        }
        app.finish();
        install_hand_graph(app.sub_app_mut(RenderApp).world_mut());
        let world = app.sub_app_mut(RenderApp).world_mut();
        world.init_resource::<bevy::render::renderer::PendingCommandBuffers>();
        crate::render_test_support::assert_empty_render(world);
    }
}

/// Identifies the renderer lifecycle fixture without depending on CPU geometry admission.
fn test_token() -> ViewmodelToken {
    ViewmodelToken {
        session: 1,
        actor_session: 2,
        dimension: 0,
        runtime: 3,
        spawn: 4,
        owner: Entity::from_raw_u32(0).unwrap(),
        viewport: [640, 480],
        samples: 1,
        hdr: false,
        skin: [5; 32],
        geometry: [6; 32],
        revision: 1,
    }
}

/// A failed skin replacement keeps the previous view reusable without admitting stale pixels.
#[test]
fn failed_skin_upload_preserves_the_previous_skin_until_retry() {
    let mut world = empty_hand_world();
    let mut gpu = world.remove_resource::<HandGpu>().unwrap();
    let device = world.resource::<RenderDevice>();
    let queue = world.resource::<RenderQueue>();
    let token = test_token();
    let skin = |value, identity| {
        render_model::ViewmodelSkin::new(
            vec![value; render_model::viewmodel::VIEWMODEL_TEXTURE_BYTES].into(),
            identity,
        )
        .unwrap()
    };
    let previous = skin(255, token.skin);
    assert!(ensure_skin(&mut gpu, device, queue, token, &previous));
    let view = gpu.skin.as_ref().unwrap().view.id();
    let next = ViewmodelToken {
        skin: [7; 32],
        ..token
    };
    let replacement = skin(0, next.skin);
    {
        let _failure =
            crate::gpu_allocation::inject(|label, _| label == "validated neutral hand skin");
        assert!(!ensure_skin(&mut gpu, device, queue, next, &replacement));
        assert!(ensure_skin(&mut gpu, device, queue, token, &previous));
        assert_eq!(gpu.skin.as_ref().unwrap().view.id(), view);
    }
    assert!(ensure_skin(&mut gpu, device, queue, next, &replacement));
    let skin = gpu.skin.as_ref().unwrap();
    assert_eq!(skin.identity, next.skin);
    assert_ne!(skin.view.id(), view);
}

/// Neutral-hand depth backs off and retries changed requests without retaining stale targets.
#[test]
fn neutral_depth_allocation_failure_backs_off_then_recovers() {
    let mut world = empty_hand_world();
    let device = world.resource::<RenderDevice>().clone();
    let mut gpu = world.remove_resource::<HandGpu>().unwrap();
    let mut token = test_token();
    let attempts = std::rc::Rc::new(std::cell::Cell::new(0));
    let failure = crate::gpu_allocation::inject({
        let attempts = attempts.clone();
        move |label, _| {
            if label != "bounded private hand reverse-Z depth" {
                return false;
            }
            attempts.set(attempts.get() + 1);
            true
        }
    });
    for _ in 0..3 {
        assert!(!ensure_depth(
            &mut gpu,
            &device,
            token.owner,
            token.viewport,
            token.samples
        ));
        assert!(gpu.depth.is_none());
    }
    assert_eq!(attempts.get(), 1);
    drop(failure);
    assert!(ensure_depth(
        &mut gpu,
        &device,
        token.owner,
        token.viewport,
        token.samples
    ));
    let depth = gpu.depth.as_ref().unwrap().view.id();
    assert!(ensure_depth(
        &mut gpu,
        &device,
        token.owner,
        token.viewport,
        token.samples
    ));
    assert_eq!(gpu.depth.as_ref().unwrap().view.id(), depth);
    {
        let _failure = crate::gpu_allocation::inject(|_, _| true);
        token.viewport[0] *= 2;
        assert!(!ensure_depth(
            &mut gpu,
            &device,
            token.owner,
            token.viewport,
            token.samples
        ));
        assert!(gpu.depth.is_none());
    }
    token.viewport[1] *= 2;
    assert!(ensure_depth(
        &mut gpu,
        &device,
        token.owner,
        token.viewport,
        token.samples
    ));
    assert_eq!(gpu.depth.as_ref().unwrap().size, token.viewport);
}

#[test]
fn actual_renderer_startup_revokes_pending_callback_and_equal_token_publish_recovers() {
    use bevy::{
        app::SubApp,
        ecs::schedule::Schedule,
        render::{ExtractSchedule, Render, RenderApp, RenderStartup},
    };
    let (device, _) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let mut render_app = SubApp::new();
    render_app
        .insert_resource(bevy::render::renderer::RenderDevice::from(device))
        .add_schedule(Schedule::new(RenderStartup))
        .add_schedule(Render::base_schedule())
        .add_schedule(Schedule::new(ExtractSchedule));
    let mut app = App::new();
    app.insert_resource(Assets::<Shader>::default())
        .insert_sub_app(RenderApp, render_app);
    app.add_plugins(crate::viewmodel_render::ViewmodelRenderPlugin);
    app.finish();
    let gate = app.world().resource::<ViewmodelCompletionGate>().clone();
    let token = test_token();
    let skin = render_model::ViewmodelSkin::new(
        vec![255; render_model::viewmodel::VIEWMODEL_TEXTURE_BYTES].into(),
        token.skin,
    )
    .unwrap();
    let geometry = render_model::ViewmodelGeometry {
        vertices: std::sync::Arc::from([]),
        identity: token.geometry,
        allowed_rigs: std::sync::Arc::from([]),
        cube_origin: false,
    };
    let mut scene = ViewmodelScene::default();
    assert!(scene.publish(token, &skin, &geometry, &gate));
    let old = gate.reserve(token).unwrap();
    app.sub_app_mut(RenderApp)
        .world_mut()
        .run_schedule(RenderStartup);
    assert!(!gate.complete(old));
    assert!(gate.reserve(token).is_none());
    assert!(!gate.completed(token));
    let frame = scene.frame.as_ref().unwrap().clone();
    assert!(scene.publish(token, &frame.skin, &frame.geometry, &gate));
    assert!(!gate.complete(old));
    let fresh = gate.reserve(token).unwrap();
    assert!(!gate.complete(old));
    assert!(gate.complete(fresh));
    assert!(gate.completed(token));
}

#[test]
fn scaled_hand_keeps_output_identity_and_refuses_unregistered_or_stale_extents() {
    let token = test_token();
    for main in [[640, 480], [320, 240], [427, 321], [1, 1]] {
        assert_eq!(
            hand_render_extent(
                token,
                UVec4::new(0, 0, main[0], main[1]),
                Some(token.viewport),
                Some(token.viewport),
                main,
            ),
            Some(main),
        );
    }
    for (viewport, output, scaled, main) in [
        (
            UVec4::new(0, 0, 320, 240),
            Some(token.viewport),
            None,
            [320, 240],
        ),
        (
            UVec4::new(0, 0, 320, 240),
            Some([800, 600]),
            Some(token.viewport),
            [320, 240],
        ),
        (
            UVec4::new(0, 0, 320, 240),
            Some(token.viewport),
            Some([800, 600]),
            [320, 240],
        ),
        (
            UVec4::new(0, 0, 640, 480),
            Some(token.viewport),
            Some(token.viewport),
            [320, 240],
        ),
        (
            UVec4::new(1, 0, 320, 240),
            Some(token.viewport),
            Some(token.viewport),
            [320, 240],
        ),
        (
            UVec4::new(0, 0, 641, 480),
            Some(token.viewport),
            Some(token.viewport),
            [641, 480],
        ),
        (
            UVec4::ZERO,
            Some(token.viewport),
            Some(token.viewport),
            [0, 0],
        ),
    ] {
        assert_eq!(
            hand_render_extent(token, viewport, output, scaled, main),
            None
        );
    }
    assert_eq!(
        hand_render_extent(
            token,
            UVec4::new(0, 0, 640, 480),
            None,
            None,
            token.viewport
        ),
        Some(token.viewport),
        "unchanged offscreen full-resolution hand admission remains available",
    );
}

#[test]
fn same_hand_token_reallocates_only_private_depth_when_internal_resolution_changes() {
    use bevy::{
        camera::{CameraMainTextureUsages, RenderTarget},
        ecs::system::RunSystemOnce,
        prelude::{ClearColor, GlobalTransform, Mat4, UVec2},
        render::{
            camera::{CameraMainPassTextureFormats, ExtractedCamera},
            texture::{OutputColorAttachment, TextureCache},
            view::{RetainedViewEntity, ViewTargetAttachments, prepare_view_targets},
        },
    };
    let Some(mut world) = native_hand_world() else {
        return;
    };
    let token = test_token();
    let device = world.resource::<RenderDevice>().clone();
    let output = device.create_texture(&TextureDescriptor {
        label: Some("full-output neutral hand scale witness"),
        size: Extent3d {
            width: token.viewport[0],
            height: token.viewport[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: render_scene::SCENE_COLOR_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let target = RenderTarget::Window(bevy::window::WindowRef::Entity(token.owner))
        .normalize(None)
        .unwrap();
    let mut attachments = ViewTargetAttachments::default();
    attachments.insert(
        target.clone(),
        OutputColorAttachment::new(output.create_view(&default()), output.format()),
    );
    world.insert_resource(attachments);
    world.insert_resource(TextureCache::default());
    world.insert_resource(ClearColor::default());
    world.init_resource::<CameraMainPassTextureFormats>();
    let mut camera = crate::render_test_support::camera(false);
    camera.target = Some(target);
    let view = world
        .spawn((
            MainEntity::from(token.owner),
            camera,
            ExtractedView {
                retained_view_entity: RetainedViewEntity::new(token.owner.into(), None, 0),
                clip_from_view: Mat4::IDENTITY,
                world_from_view: GlobalTransform::default(),
                clip_from_world: None,
                target_format: render_scene::SCENE_COLOR_FORMAT,
                viewport: UVec4::ZERO,
                color_grading: default(),
                invert_culling: false,
            },
            CameraMainTextureUsages::default(),
            Msaa::Off,
        ))
        .id();
    let skin = render_model::ViewmodelSkin::new(
        vec![255; render_model::viewmodel::VIEWMODEL_TEXTURE_BYTES].into(),
        token.skin,
    )
    .unwrap();
    let geometry = render_model::ViewmodelGeometry {
        vertices: std::sync::Arc::from([]),
        identity: token.geometry,
        allowed_rigs: std::sync::Arc::from([]),
        cube_origin: false,
    };
    let gate = world.resource::<ViewmodelCompletionGate>().clone();
    assert!(
        world
            .resource_mut::<ViewmodelScene>()
            .publish(token, &skin, &geometry, &gate)
    );
    world
        .resource_mut::<ViewmodelScene>()
        .frame
        .as_mut()
        .unwrap()
        .fallback = Some((7, 0, 0));
    world.resource_mut::<HandGpu>().pipeline_variants[0] = Some(CachedRenderPipelineId::INVALID);
    let mut previous = None;
    for size in [[320, 240], [320, 240], [427, 321], token.viewport] {
        let mut entity = world.entity_mut(view);
        let mut camera = entity.get_mut::<ExtractedCamera>().unwrap();
        camera.physical_target_size = Some(UVec2::from_array(size));
        camera.physical_viewport_size = Some(UVec2::from_array(size));
        entity.get_mut::<ExtractedView>().unwrap().viewport = UVec4::new(0, 0, size[0], size[1]);
        if size == token.viewport {
            entity.remove::<crate::render_scale::RenderScaleOutput>();
        } else {
            entity.insert(crate::render_scale::RenderScaleOutput(UVec2::from_array(
                token.viewport,
            )));
        }
        world.run_system_once(prepare_view_targets).unwrap();
        world.run_system_once(prepare).unwrap();
        let gpu = world.resource::<HandGpu>();
        assert_eq!(
            gpu.token,
            Some(token),
            "render scale never changes output identity"
        );
        assert_eq!(
            gpu.projection_writes, 1,
            "internal scale keeps the same projection"
        );
        let depth = gpu.depth.as_ref().unwrap();
        assert_eq!(depth.size, size);
        if let Some((previous_size, previous_id)) = previous {
            assert_eq!(
                depth._texture.id() == previous_id,
                size == previous_size,
                "only unchanged internal depth is reusable"
            );
        }
        previous = Some((size, depth._texture.id()));
        assert!(
            !gate.rejected(token),
            "valid scale transitions keep GPU admission"
        );
    }
    // The output's size is checked even while its texture is not acquired yet.
    use crate::swap_chain::tests::surface;
    surface::open_window(&mut world, token.owner, [320, 240], || {});
    world.init_resource::<bevy::render::view::window::DeferSwapChainAcquisition>();
    surface::prepare_views(&mut world);
    world.run_system_once(prepare).unwrap();
    assert!(
        gate.rejected(token),
        "a hand published for another output size is refused"
    );
}
