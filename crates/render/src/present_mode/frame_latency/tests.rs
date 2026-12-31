use super::*;
use crate::present_mode::{PresentModePolicy, PresentModePolicyPlugin};
use bevy::{
    camera::{CameraMainTextureUsages, RenderTarget},
    ecs::system::RunSystemOnce,
    prelude::*,
    render::{
        ExtractSchedule, MainWorld, Render, RenderApp,
        renderer::{RenderAdapter, RenderDevice, RenderInstance},
        sync_world::MainEntity,
        texture::{OutputColorAttachment, TextureCache},
        view::{
            ExtractedView, RetainedViewEntity, ViewTarget, ViewTargetAttachments,
            prepare_view_targets, window::ExtractedWindow,
        },
    },
    window::{PresentMode, WindowOccluded, WindowRef},
};

/// Creates a render app on the NOOP device with the policy's production systems installed.
fn policy_app() -> App {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::NOOP,
        backend_options: wgpu::BackendOptions {
            noop: wgpu::NoopBackendOptions {
                enable: true,
                ..default()
            },
            ..default()
        },
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter =
        bevy::tasks::block_on(instance.request_adapter(&default())).expect("enabled NOOP adapter");
    let (device, _) =
        bevy::tasks::block_on(adapter.request_device(&default())).expect("NOOP device");
    let mut render_app = SubApp::new();
    render_app
        .insert_resource(RenderInstance::new(instance))
        .insert_resource(RenderAdapter::new(adapter))
        .insert_resource(RenderDevice::from(device))
        .init_resource::<TextureCache>()
        .init_resource::<ClearColor>()
        .init_resource::<ViewTargetAttachments>()
        .add_schedule(Schedule::new(ExtractSchedule))
        .add_schedule(Render::base_schedule());
    let mut app = App::new();
    app.insert_sub_app(RenderApp, render_app);
    app.add_plugins(PresentModePolicyPlugin::new(PresentModePolicy::default()));
    app
}

/// Spawns a camera whose view target outputs to `window`.
fn spawn_view_target(world: &mut World, window: Entity) -> Entity {
    let target = RenderTarget::Window(WindowRef::Entity(window))
        .normalize(None)
        .unwrap();
    let texture = world
        .resource::<RenderDevice>()
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("retained window output"),
            size: wgpu::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: render_scene::SCENE_COLOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            texture_binding_view_dimension: None,
            view_formats: &[],
        });
    world.resource_mut::<ViewTargetAttachments>().insert(
        target.clone(),
        OutputColorAttachment::new(texture.create_view(&default()), texture.format()),
    );
    let mut camera = crate::render_test_support::camera(false);
    camera.target = Some(target);
    camera.physical_target_size = Some(UVec2::splat(4));
    let entity = world
        .spawn((
            camera,
            ExtractedView {
                retained_view_entity: RetainedViewEntity::new(window.into(), None, 0),
                clip_from_view: Mat4::IDENTITY,
                world_from_view: GlobalTransform::default(),
                clip_from_world: None,
                target_format: render_scene::SCENE_COLOR_FORMAT,
                viewport: UVec4::new(0, 0, 4, 4),
                color_grading: default(),
                invert_culling: false,
            },
            CameraMainTextureUsages::default(),
            Msaa::Off,
        ))
        .id();
    world.run_system_once(prepare_view_targets).unwrap();
    entity
}

/// Only a drawable held by presentation reserves a second VSync frame; other paths keep one.
#[test]
fn vsync_reserves_a_slot_only_for_a_drawable_held_by_presentation() {
    assert_eq!(frame_latency(true, false).get(), 1);
    assert_eq!(frame_latency(true, true).get(), 2);
    assert_eq!(frame_latency(false, false).get(), 2);
    assert_eq!(frame_latency(false, true).get(), 2);
}

/// Windows starts with overlap until headroom is measured; other platforms retain their default.
#[test]
fn vsync_latency_follows_the_backend_delivery_path() {
    let expected = if cfg!(target_os = "windows") || presentation_holds_a_drawable() {
        2
    } else {
        1
    };
    assert_eq!(frame_latency_for_vsync(true).get(), expected);
    assert_eq!(frame_latency_for_vsync(false).get(), 2);
    #[cfg(any(target_os = "ios", target_os = "android"))]
    assert!(presentation_holds_a_drawable());
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android")))]
    assert!(!presentation_holds_a_drawable());
}

/// Adaptive decisions cannot consume the slot reserved for prefetched Metal drawables.
#[test]
fn adaptive_feedback_preserves_display_link_and_unsynchronized_latency() {
    for measured in [1, 2] {
        assert_eq!(resolve_latency(true, false, measured).get(), measured);
        assert_eq!(resolve_latency(true, true, measured).get(), 2);
        assert_eq!(resolve_latency(false, false, measured).get(), 2);
        assert_eq!(resolve_latency(false, true, measured).get(), 2);
    }
}

#[test]
fn windows_immediate_keeps_two_frames_unless_explicitly_overridden() {
    let default_depth = Some(frame_latency_for_vsync(false));
    assert_eq!(default_depth, NonZeroU32::new(2));
    for backend in [wgpu::Backend::Vulkan, wgpu::Backend::Dx12] {
        assert_eq!(
            surface_latency(backend, PresentMode::Immediate, None),
            default_depth
        );
        for depth in [default_depth, NonZeroU32::new(1), NonZeroU32::new(3)] {
            assert_eq!(
                surface_latency(backend, PresentMode::Immediate, depth),
                depth
            );
        }
        for mode in [
            PresentMode::Fifo,
            PresentMode::Mailbox,
            PresentMode::AutoNoVsync,
        ] {
            assert_eq!(surface_latency(backend, mode, default_depth), default_depth);
        }
    }
    assert_eq!(
        surface_latency(wgpu::Backend::Gl, PresentMode::Immediate, default_depth),
        default_depth
    );
}

/// Bevy reconfigures the surface in place, so a live change must not cost any view target.
#[test]
fn a_live_frame_latency_change_keeps_view_targets() {
    for (initial, next) in [(1, 2), (2, 1)] {
        let (initial, next) = (NonZeroU32::new(initial), NonZeroU32::new(next));
        let mut main = MainWorld::default();
        main.init_resource::<Messages<WindowOccluded>>();
        let window = main
            .spawn(Window {
                desired_maximum_frame_latency: initial,
                ..default()
            })
            .id();
        let mut app = policy_app();
        let world = app.sub_app_mut(RenderApp).world_mut();
        world.insert_resource(main);
        let extracted = world
            .spawn((
                MainEntity::from(window),
                ExtractedWindow {
                    physical_width: 4,
                    physical_height: 4,
                    present_mode: PresentMode::Fifo,
                    desired_maximum_frame_latency: initial,
                    swap_chain_texture_view: None,
                    swap_chain_texture: None,
                    swap_chain_texture_format: None,
                    swap_chain_texture_view_format: None,
                    size_changed: false,
                    present_mode_changed: false,
                    transparent: false,
                    display_target: Default::default(),
                    color_space_request_changed: false,
                    resolved_color_space: None,
                    alpha_mode: default(),
                    needs_initial_present: false,
                },
            ))
            .id();
        let camera = spawn_view_target(world, window);
        let main_texture = world.get::<ViewTarget>(camera).unwrap().main_texture().id();

        world
            .resource_mut::<MainWorld>()
            .get_mut::<Window>(window)
            .unwrap()
            .desired_maximum_frame_latency = next;
        world.run_schedule(ExtractSchedule);
        // Bevy's own window extraction is not installed here.
        world
            .get_mut::<ExtractedWindow>(extracted)
            .unwrap()
            .desired_maximum_frame_latency = next;
        world.run_schedule(Render);

        let target = world
            .get::<ViewTarget>(camera)
            .expect("a latency change removed the view target");
        assert_eq!(target.main_texture().id(), main_texture);
        assert_eq!(world.resource::<ViewTargetAttachments>().len(), 1);
    }
}
