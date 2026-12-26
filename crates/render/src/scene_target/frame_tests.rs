use super::*;
use crate::render_test_support::camera;
use crate::ui_render::composite::output::UiPresentInstalled;
use bevy::anti_alias::fxaa::Fxaa;

#[test]
fn surface_requires_both_views_and_only_render_attachment_usage() {
    use wgpu::{Backend, DownlevelFlags as Flags};
    let flags = Flags::VIEW_FORMATS | Flags::SURFACE_VIEW_FORMATS;
    for backend in [Backend::Vulkan, Backend::Dx12, Backend::BrowserWebGpu] {
        assert!(compatible(backend, flags));
        assert!(!compatible(backend, Flags::VIEW_FORMATS));
        assert!(!compatible(backend, Flags::SURFACE_VIEW_FORMATS));
    }
    for backend in [Backend::Metal, Backend::Gl, Backend::Noop] {
        assert!(!compatible(backend, flags));
    }
    let raw = SCENE_COLOR_FORMAT.remove_srgb_suffix();
    let srgb = Some(SCENE_COLOR_FORMAT);
    let render = TextureUsages::RENDER_ATTACHMENT;
    assert!(output_pair(raw, srgb, render));
    assert!(!output_pair(raw, None, render));
    assert!(!output_pair(raw, Some(raw), render));
    assert!(!output_pair(SCENE_COLOR_FORMAT, srgb, render));
    assert!(!output_pair(TextureFormat::Bgra8Unorm, srgb, render));
    assert!(!output_pair(raw, srgb, TextureUsages::TEXTURE_BINDING));
    assert!(!output_pair(
        raw,
        srgb,
        render | TextureUsages::TRANSIENT_ATTACHMENT
    ));
}

#[test]
fn plain_sdr_requires_one_sample_or_supported_linear_two_sample_resolve() {
    let mut world = World::new();
    let view = world.spawn(camera(false)).id();
    assert!(!direct_view(&world, view, 1));
    world.insert_resource(UiPresentInstalled);
    assert!(direct_view(&world, view, 1));
    assert!(!direct_view(&world, view, 2));
    let (device, _) = wgpu::Device::noop(&default());
    let scene = SceneTarget::new(
        &RenderDevice::from(device),
        Extent3d::default(),
        SCENE_COLOR_FORMAT,
        1,
    )
    .unwrap();
    world.insert_resource(resolve_lut::ResolveLut { view: scene.linear });
    assert!(direct_view(&world, view, 2));
    assert!(!direct_view(&world, view, 4));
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
            assert!(!direct_view(&world, entity, samples));
        }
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
        assert!(!direct_view(&world, view, 1));
    }
    world.remove_resource::<ScreenOverlayScene>();
    assert!(direct_view(&world, view, 1));
    let mut mods = ModRenderScene::default();
    mods.passes.push(::mod_render::Pass {
        name: String::new(),
        order: 0,
        depth: true,
        masks: vec![],
        source: "".into(),
        shader: "".into(),
        revision: 1,
        enabled: true,
        params: default(),
    });
    world.insert_resource(mods);
    assert!(!direct_view(&world, view, 1));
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
        output: None,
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
