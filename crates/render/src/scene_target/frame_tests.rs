use super::*;
use crate::render_test_support::camera;
use crate::ui_render::composite::output::UiPresentInstalled;
use bevy::anti_alias::fxaa::Fxaa;

#[test]
fn surface_requires_both_views_and_only_render_attachment_usage() {
    use wgpu::{Backend, DownlevelFlags as Flags};
    let flags = Flags::VIEW_FORMATS | Flags::SURFACE_VIEW_FORMATS;
    for backend in [Backend::Vulkan, Backend::Dx12] {
        for format in [SCENE_COLOR_FORMAT, SCENE_BGRA_FORMAT] {
            assert_eq!(surface_format(backend, flags, format), Some(format));
            assert!(pipeline_formats(backend).any(|f| f == format));
        }
        assert_eq!(
            surface_format(backend, flags, render_scene::SCENE_HDR_FORMAT),
            None
        );
    }
    for backend in [Backend::Metal, Backend::Vulkan, Backend::Dx12] {
        assert_eq!(
            surface_format(backend, Flags::VIEW_FORMATS, SCENE_BGRA_FORMAT),
            None
        );
        assert_eq!(
            surface_format(backend, Flags::SURFACE_VIEW_FORMATS, SCENE_BGRA_FORMAT),
            None
        );
    }
    for backend in [Backend::Gl, Backend::Noop] {
        for format in [SCENE_COLOR_FORMAT, SCENE_BGRA_FORMAT] {
            assert_eq!(surface_format(backend, flags, format), None);
        }
    }
    let raw = SCENE_COLOR_FORMAT.remove_srgb_suffix();
    let srgb = Some(SCENE_COLOR_FORMAT);
    let render = TextureUsages::RENDER_ATTACHMENT;
    assert!(output_pair(SCENE_COLOR_FORMAT, raw, srgb, render));
    assert!(!output_pair(
        SCENE_COLOR_FORMAT,
        raw,
        srgb,
        render | TextureUsages::COPY_SRC
    ));
    assert!(!output_pair(SCENE_COLOR_FORMAT, raw, None, render));
    assert!(!output_pair(SCENE_COLOR_FORMAT, raw, Some(raw), render));
    assert!(!output_pair(
        SCENE_COLOR_FORMAT,
        SCENE_COLOR_FORMAT,
        srgb,
        render
    ));
    assert!(!output_pair(
        SCENE_COLOR_FORMAT,
        TextureFormat::Bgra8Unorm,
        srgb,
        render
    ));
    assert!(!output_pair(
        SCENE_COLOR_FORMAT,
        raw,
        srgb,
        TextureUsages::TEXTURE_BINDING
    ));
    assert!(!output_pair(
        SCENE_COLOR_FORMAT,
        raw,
        srgb,
        render | TextureUsages::TRANSIENT_ATTACHMENT
    ));
}

#[test]
fn vulkan_two_sample_resolves_need_native_srgb_storage() {
    use wgpu::Backend;
    for format in [SCENE_COLOR_FORMAT, SCENE_BGRA_FORMAT] {
        let raw = format.remove_srgb_suffix();
        assert!(!direct_resolve_supported(Backend::Vulkan, 2, raw));
        assert!(direct_resolve_supported(Backend::Vulkan, 2, format));
        assert!(direct_resolve_supported(Backend::Vulkan, 1, raw));
        assert!(direct_resolve_supported(Backend::Dx12, 2, raw));
    }
}

/// Bevy already provides the sRGB view of a raw RGBA canvas.
#[test]
fn browser_direct_output_uses_only_the_existing_rgba_pair() {
    let backend = wgpu::Backend::BrowserWebGpu;
    let flags = wgpu::DownlevelFlags::all();
    let scene = surface_format(backend, flags, SCENE_COLOR_FORMAT).unwrap();
    assert!(pipeline_formats(backend).any(|format| format == scene));
    assert_eq!(surface_format(backend, flags, SCENE_BGRA_FORMAT), None);
    assert_eq!(
        surface_format(backend, flags, TextureFormat::Rgba8Unorm),
        None
    );
    assert!(output_pair(
        scene,
        TextureFormat::Rgba8Unorm,
        Some(scene),
        TextureUsages::RENDER_ATTACHMENT,
    ));
}

/// Recovery can reset one surface to Bevy's original descriptor without changing its size.
#[test]
fn only_the_reset_surface_reapplies_its_raw_view() {
    use crate::swap_chain::tests::surface::open_window;
    let mut world = World::new();
    for _ in 0..2 {
        let entity = world.spawn_empty().id();
        open_window(&mut world, entity, [32, 32], || {});
    }
    let mut query = world.query::<&SurfaceData>();
    let mut windows = query.iter(&world);
    let first = windows.next().unwrap();
    let second = windows.next().unwrap();
    let device = world.resource::<RenderDevice>();
    let apply = |data: &SurfaceData| {
        let surface = data.surface().unwrap();
        let mut count = 0;
        configure_views(
            surface.get_configuration().unwrap(),
            wgpu::Backend::Vulkan,
            wgpu::DownlevelFlags::all(),
            |config| {
                count += 1;
                device.configure_surface(surface, config);
            },
            |_| unreachable!(),
        );
        count
    };
    assert_eq!((apply(first), apply(second)), (1, 1));
    device.configure_surface(second.surface().unwrap(), second.configuration());
    assert_eq!((apply(first), apply(second)), (0, 1));
    assert_eq!((apply(first), apply(second)), (0, 0));
}

/// Rebuilding a Metal mailbox can fail even when the first configuration had a live pool.
#[test]
fn metal_fallback_restores_the_drawable_before_acquisition() {
    let mut world = World::new();
    crate::swap_chain::tests::surface::open_window(
        &mut world,
        Entity::PLACEHOLDER,
        [32, 32],
        || {},
    );
    let data = world.query::<&SurfaceData>().single(&world).unwrap();
    let mut config = data.configuration().clone();
    config.format = SCENE_BGRA_FORMAT;
    config.present_mode = wgpu::PresentMode::Immediate;
    let raw = TextureFormat::Bgra8Unorm;
    for (initial, pooled, expected) in [
        (false, None, vec![]),
        (true, None, vec![vec![raw]]),
        (true, Some(true), vec![vec![raw]]),
        (true, Some(false), vec![vec![raw], vec![]]),
    ] {
        let mut applied = Vec::new();
        configure_views(
            config.clone(),
            wgpu::Backend::Metal,
            wgpu::DownlevelFlags::all(),
            |config| applied.push(config.view_formats.clone()),
            |alternate| {
                if !alternate {
                    return initial;
                }
                let frame = match pooled {
                    Some(_) => data.surface().unwrap().get_current_texture(),
                    None => wgpu::CurrentSurfaceTexture::Occluded,
                };
                keep_mailbox_view(frame, |_| pooled.unwrap())
            },
        );
        assert_eq!(applied, expected);
    }
}

/// A native sRGB image can blend encoded bytes only with an explicit raw view.
#[test]
fn acquired_image_must_expose_the_encoded_view() {
    let (device, _) = wgpu::Device::noop(&default());
    for format in [SCENE_COLOR_FORMAT, SCENE_BGRA_FORMAT] {
        let raw = format.remove_srgb_suffix();
        for (base, alternate, expected) in [
            (format, None, None),
            (format, Some(raw), Some(raw)),
            (raw, Some(format), Some(raw)),
        ] {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: Extent3d::default(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: base,
                usage: TextureUsages::RENDER_ATTACHMENT,
                texture_binding_view_dimension: None,
                view_formats: alternate.as_slice(),
            });
            assert_eq!(encoded_format(&texture), expected);
        }
    }
}

#[test]
fn metal_mailbox_requires_a_live_pool_and_matching_bgra_views() {
    use wgpu::{Backend, DownlevelFlags as Flags, PresentMode};
    let format = surface_format(
        Backend::Metal,
        Flags::VIEW_FORMATS | Flags::SURFACE_VIEW_FORMATS,
        SCENE_BGRA_FORMAT,
    )
    .unwrap();
    assert_eq!(format, TextureFormat::Bgra8UnormSrgb);
    assert!(pipeline_formats(Backend::Metal).eq(render_scene::SCENE_FORMATS));
    for mode in [PresentMode::Immediate, PresentMode::Mailbox] {
        assert!(mailbox(mode, false));
        assert!(!mailbox(mode, true));
    }
    for mode in [
        PresentMode::Fifo,
        PresentMode::FifoRelaxed,
        PresentMode::AutoVsync,
        PresentMode::AutoNoVsync,
    ] {
        assert!(!mailbox(mode, true));
        assert!(!mailbox(mode, false));
    }
    let raw = TextureFormat::Bgra8Unorm;
    let render = TextureUsages::RENDER_ATTACHMENT;
    assert!(output_pair(format, raw, Some(format), render));
    assert!(!output_pair(format, raw, Some(SCENE_COLOR_FORMAT), render));
    assert!(!output_pair(
        format,
        TextureFormat::Rgba8Unorm,
        Some(format),
        render
    ));
    assert!(!output_pair(format, format, Some(format), render));

    let mut world = World::new();
    let view = world.spawn(camera(false)).id();
    world.insert_resource(UiPresentInstalled);
    assert!(direct_view(&world, view, 1, format).is_ok());
    assert!(direct_view(&world, view, 2, format).is_err());
    let (device, _) = wgpu::Device::noop(&default());
    for color in [SCENE_COLOR_FORMAT, format] {
        let table = device.create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d::default(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: color,
            usage: TextureUsages::TEXTURE_BINDING,
            texture_binding_view_dimension: None,
            view_formats: &[],
        });
        world.insert_resource(resolve_lut::ResolveLut(vec![
            table.create_view(&default()).into(),
        ]));
        assert_eq!(
            direct_view(&world, view, 2, format).is_ok(),
            color == format
        );
    }
}

#[test]
fn plain_sdr_requires_one_sample_or_supported_linear_two_sample_resolve() {
    let mut world = World::new();
    let view = world.spawn(camera(false)).id();
    assert!(direct_view(&world, view, 1, SCENE_COLOR_FORMAT).is_err());
    world.insert_resource(UiPresentInstalled);
    assert!(direct_view(&world, view, 1, SCENE_COLOR_FORMAT).is_ok());
    assert!(direct_view(&world, view, 2, SCENE_COLOR_FORMAT).is_err());
    let (device, _) = wgpu::Device::noop(&default());
    let table = device.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d::default(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: SCENE_COLOR_FORMAT,
        usage: TextureUsages::TEXTURE_BINDING,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    world.insert_resource(resolve_lut::ResolveLut(vec![
        table.create_view(&default()).into(),
    ]));
    assert!(direct_view(&world, view, 2, SCENE_COLOR_FORMAT).is_ok());
    assert!(direct_view(&world, view, 4, SCENE_COLOR_FORMAT).is_err());
    for entity in [
        world.spawn(camera(true)).id(),
        world
            .spawn((
                camera(false),
                ResolvedCompositingSpace(Some(bevy::camera::CompositingSpace::Srgb)),
            ))
            .id(),
        world.spawn((camera(false), Fxaa::default())).id(),
        world.spawn((camera(false), Smaa::default())).id(),
        world.spawn((camera(false), ShaderPackRendering)).id(),
        world
            .spawn((
                camera(false),
                crate::render_scale::RenderScaleOutput(UVec2::ONE),
            ))
            .id(),
        world
            .spawn((
                camera(false),
                CameraMotionBlur {
                    exposure_seconds: 0.01,
                    samples: 2,
                    reset_epoch: 0,
                    delta_seconds: 0.01,
                },
            ))
            .id(),
    ] {
        for samples in [1, 2] {
            assert!(direct_view(&world, entity, samples, SCENE_COLOR_FORMAT).is_err());
        }
    }
}

#[test]
fn only_the_matching_single_sample_sdr_upscale_can_write_the_window() {
    let mut world = World::new();
    world.insert_resource(UiPresentInstalled);
    let output = [1366, 768];
    let scale = RenderScaleOutput(UVec2::from_array(output));
    let view = world.spawn((camera(false), scale)).id();
    assert!(direct_upscale(&world, view, 1, output));
    assert!(direct_view(&world, view, 1, SCENE_BGRA_FORMAT).is_err());
    assert!(!direct_upscale(&world, view, 1, [1365, 768]));
    for samples in [2, 4, 8] {
        assert!(!direct_upscale(&world, view, samples, output));
    }
    for other in [
        world.spawn(camera(false)).id(),
        world.spawn((camera(true), scale)).id(),
        world.spawn((camera(false), scale, Fxaa::default())).id(),
        world.spawn((camera(false), scale, Smaa::default())).id(),
        world
            .spawn((camera(false), scale, ShaderPackRendering))
            .id(),
        world
            .spawn((camera(false), scale, MainPassResolutionOverride(UVec2::ONE)))
            .id(),
    ] {
        assert!(!direct_upscale(&world, other, 1, output));
    }
}

#[test]
fn overlays_and_scene_reading_passes_keep_the_offscreen_scene() {
    use render_scene::{ScreenOverlayKind, ScreenOverlayLayer, ScreenOverlayScene};
    let mut world = World::new();
    world.insert_resource(UiPresentInstalled);
    let view = world.spawn(camera(false)).id();
    for kind in [ScreenOverlayKind::Flat, ScreenOverlayKind::Portal] {
        let mut overlay = ScreenOverlayScene::default();
        overlay.layers.push(ScreenOverlayLayer {
            kind,
            rgb: [1.; 3],
            alpha: 1.,
        });
        world.insert_resource(overlay);
        assert_eq!(
            direct_view(&world, view, 1, SCENE_COLOR_FORMAT),
            Err(Skip::DirectOverlay)
        );
    }
    world.remove_resource::<ScreenOverlayScene>();
    assert!(direct_view(&world, view, 1, SCENE_COLOR_FORMAT).is_ok());
    let mut mods = ModRenderScene::default();
    mods.passes = [::mod_render::Pass {
        name: String::new(),
        order: 0,
        depth: true,
        masks: vec![],
        source: "".into(),
        shader: "".into(),
        revision: 1,
        enabled: true,
        params: default(),
    }]
    .into();
    world.insert_resource(mods);
    assert_eq!(
        direct_view(&world, view, 1, SCENE_COLOR_FORMAT),
        Err(Skip::DirectModColor)
    );
    let mut mods = world.resource_mut::<ModRenderScene>();
    std::sync::Arc::make_mut(&mut mods.passes)[0].enabled = false;
    assert!(direct_view(&world, view, 1, SCENE_COLOR_FORMAT).is_ok());
}

/// With the acquired sRGB/raw pair both world paths target one image and need no end blit.
#[test]
fn direct_single_sample_skips_finish_until_the_output_is_released() {
    use crate::ui_render::{
        UiRenderPlugin,
        composite::{UiLayerStore, prepare_ui_layers},
    };
    use bevy::{
        ecs::system::RunSystemOnce,
        render::renderer::{CurrentView, RenderQueue},
    };
    let (mut world, entity, mut schedule, _) = super::super::tests::view_fixture();
    world.entity_mut(entity).insert(Msaa::Off);
    schedule.run(&mut world);
    let device = world.resource::<RenderDevice>().clone();
    let queue = world.resource::<RenderQueue>().clone().into_inner();
    let app = crate::render_test_support::owner_app(device.clone(), queue, UiRenderPlugin);
    let ui = BatchUse::current(app.sub_app(RenderApp).world());
    world.init_resource::<UiLayerStore>();
    world.run_system_once(prepare_ui_layers).unwrap();
    world.insert_resource(CurrentView(entity));
    world.insert_resource(UiPresentInstalled);
    let scene = world.get::<SceneTarget>(entity).unwrap();
    let format = scene.format();
    let texture = device.create_texture(&TextureDescriptor {
        label: None,
        size: scene.texture.size(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: format.remove_srgb_suffix(),
        usage: TextureUsages::RENDER_ATTACHMENT,
        texture_binding_view_dimension: None,
        view_formats: &[format],
    });
    let view = texture.create_view(&TextureViewDescriptor {
        format: Some(format),
        ..default()
    });
    let route = |world: &World| route_output(world, entity, world.get(entity).unwrap(), ui, &view);
    let output = route(&world);
    world.get_mut::<SceneTarget>(entity).unwrap().frame.output = output;
    let scene = world.get::<SceneTarget>(entity).unwrap();
    assert!(scene.direct_output().is_some());
    assert_eq!(scene.color_view(false).id(), view.id());
    assert_eq!(scene.color_view(true).texture(), view.texture());
    assert!(!world.run_system_once(nodes::needs_finish).unwrap());
    world.run_system_once(release).unwrap();
    assert!(world.run_system_once(nodes::needs_finish).unwrap());
    world.entity_mut(entity).insert(ShaderPackRendering);
    assert!(route(&world).is_err());
    world
        .entity_mut(entity)
        .remove::<ShaderPackRendering>()
        .insert(RenderScaleOutput(UVec2::splat(4)));
    assert!(route(&world).is_err());
    world
        .entity_mut(entity)
        .remove::<RenderScaleOutput>()
        .insert(Msaa::Sample4);
    schedule.run(&mut world);
    assert!(route(&world).is_err());
}

#[test]
fn each_later_depth_consumer_preserves_opaque_depth() {
    let consumers: [fn(&mut DepthUsers); 12] = [
        |u| u.blur = true,
        |u| u.smaa = true,
        |u| u.pack = true,
        |u| u.mods = true,
        |u| u.viewmodel = true,
        |u| u.direct_cull = true,
        |u| u.blocks = true,
        |u| u.projected_ui = true,
        |u| u.transparent = true,
        |u| u.shadows = true,
        |u| u.far = true,
        |u| u.late_cull = true,
    ];
    let (mut world, entity, mut schedule, _) = super::super::tests::view_fixture();
    schedule.run(&mut world);
    let mut scene = world.get_mut::<SceneTarget>(entity).unwrap();
    assert_eq!(scene.depth_store(WorldPass::Opaque), StoreOp::Store);
    scene.frame.depth = DepthUsers::default().last_writer();
    assert_eq!(scene.depth_store(WorldPass::Opaque), StoreOp::Discard);
    for enable in consumers {
        let mut users = DepthUsers::default();
        enable(&mut users);
        scene.frame.depth = users.last_writer();
        assert_eq!(scene.depth_store(WorldPass::Opaque), StoreOp::Store);
    }
}

#[test]
fn depth_lasts_through_the_final_attachment_or_sampled_reader() {
    let mut users = DepthUsers {
        late_cull: true,
        ..default()
    };
    assert_eq!(users.last_writer(), Some(WorldPass::LateCull));
    users.far = true;
    assert_eq!(users.last_writer(), Some(WorldPass::Far));
    users.shadows = true;
    assert_eq!(users.last_writer(), None);
    users.transparent = true;
    assert_eq!(users.last_writer(), Some(WorldPass::Transparent));
    users.projected_ui = true;
    assert_eq!(users.last_writer(), Some(WorldPass::WorldUi));
    users.direct_cull = true;
    assert_eq!(users.last_writer(), None);
}

/// A stacked camera or a request to load depth must not inherit a previous discard.
#[test]
fn depth_policy_is_rebuilt_for_each_view_and_released_after_encoding() {
    use bevy::ecs::system::RunSystemOnce;
    let (mut world, entity, mut schedule, _) = super::super::tests::view_fixture();
    schedule.run(&mut world);
    world
        .run_system_once(bevy::core_pipeline::core_3d::prepare_core_3d_depth_textures)
        .unwrap();
    world.insert_resource(PassesInstalled);
    let store = |world: &World| {
        world
            .get::<SceneTarget>(entity)
            .unwrap()
            .depth_store(WorldPass::Opaque)
    };
    world.run_system_once(plan).unwrap();
    assert_eq!(store(&world), StoreOp::Discard);
    world.run_system_once(release).unwrap();
    assert_eq!(store(&world), StoreOp::Store);
    let other = world.spawn(camera(false)).id();
    world.run_system_once(plan).unwrap();
    assert_eq!(store(&world), StoreOp::Store);
    assert!(matches!(
        world.get::<SceneTarget>(entity).unwrap().planned_output(),
        Err(Skip::DirectCameraCount)
    ));
    world.despawn(other);
    world.get_mut::<Camera3d>(entity).unwrap().depth_load_op = Camera3dDepthLoadOp::Load;
    world.run_system_once(plan).unwrap();
    assert_eq!(store(&world), StoreOp::Store);
}

#[test]
fn only_the_final_linear_attachment_resolves_and_discards_samples() {
    use bevy::ecs::system::RunSystemOnce;
    let (mut world, entity, mut schedule, _) = super::super::tests::view_fixture();
    schedule.run(&mut world);
    world
        .run_system_once(bevy::core_pipeline::core_3d::prepare_core_3d_depth_textures)
        .unwrap();
    let last = WorldPass::Transparent;
    world.get_mut::<SceneTarget>(entity).unwrap().frame = Frame {
        depth: Some(last),
        resolve: Some(last),
        output: Err(render_scene::RawHalMiss::NotDirectOutput),
    };
    let scene = world.get::<SceneTarget>(entity).unwrap();
    let target = world.get::<ViewTarget>(entity).unwrap();
    let depth = world.get::<ViewDepthStencilTexture>(entity).unwrap();
    for (stage, gamma, resolve) in [
        (WorldPass::Intermediate, false, false),
        (last, true, false),
        (last, false, true),
    ] {
        let (color, depth) = scene.world_attachments(target, depth, gamma, stage);
        assert_eq!(color.resolve_target.is_some(), resolve);
        assert_eq!(color.ops.store == StoreOp::Discard, resolve);
        assert_eq!(
            depth.depth_ops.unwrap().store == StoreOp::Discard,
            stage == last
        );
    }
}
