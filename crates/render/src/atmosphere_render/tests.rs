use bevy::ecs::system::RunSystemOnce;
use sha2::Digest;
use std::sync::Arc;

use assets::{
    AtmosphereRole, AtmosphereTexture, CompiledAtmosphereAssets, RuntimeAtmosphereAssets,
    encode_atmosphere_blob,
};
use bevy::{
    app::SubApp,
    asset::Assets,
    core_pipeline::core_3d::{Opaque3d, Transparent3d},
    ecs::schedule::Schedule,
    prelude::{App, Shader},
    render::{
        ExtractSchedule, Render, RenderApp, RenderStartup,
        render_phase::DrawFunctions,
        renderer::{RenderAdapter, RenderAdapterInfo, RenderDevice, RenderQueue},
    },
};
use sha2::Sha256;

use super::{AtmosphereGpu, AtmosphereRenderInstalled, prepare_atmosphere_textures};
use {
    crate::ChunkRenderPlugin,
    render_scene::{AtmosphereTextureAssets, RuntimeStageProfiler},
};

#[test]
fn star_specialization_uses_native_colour_blend_and_never_writes_alpha() {
    use bevy::render::render_resource::{
        ColorTargetState, FragmentState, RenderPipelineDescriptor, Specializer,
    };
    for stars in [false, true] {
        let mut descriptor = RenderPipelineDescriptor {
            fragment: Some(FragmentState {
                targets: vec![Some(ColorTargetState {
                    format: render_scene::SCENE_COLOR_FORMAT,
                    blend: None,
                    write_mask: super::ColorWrites::ALL,
                })],
                ..Default::default()
            }),
            ..Default::default()
        };
        super::AtmospherePipelineSpecializer
            .specialize(
                super::AtmospherePipelineKey {
                    msaa: super::Msaa::Sample4,
                    format: render_scene::SCENE_COLOR_FORMAT,
                    stars,
                    skybox: false,
                    opaque_alpha: false,
                },
                &mut descriptor,
            )
            .unwrap();
        let target = descriptor.fragment.unwrap().targets.remove(0).unwrap();
        assert_eq!(target.blend, stars.then(super::native_star_blend));
        assert_eq!(
            target.write_mask,
            super::ColorWrites::RED | super::ColorWrites::GREEN | super::ColorWrites::BLUE
        );
        assert_eq!(descriptor.multisample.count, 4);
    }
}

/// Only the stock sky writes alpha, and only in its opaque-alpha variant; stars and the pack
/// skybox keep their colour-only masks.
#[test]
fn only_the_opaque_alpha_stock_sky_writes_alpha() {
    use bevy::render::render_resource::{
        ColorTargetState, FragmentState, RenderPipelineDescriptor, Specializer,
    };
    for (stars, skybox, opaque_alpha) in [
        (false, false, false),
        (false, false, true),
        (true, false, true),
        (false, true, true),
    ] {
        let mut descriptor = RenderPipelineDescriptor {
            fragment: Some(FragmentState {
                targets: vec![Some(ColorTargetState {
                    format: render_scene::SCENE_COLOR_FORMAT,
                    blend: None,
                    write_mask: super::ColorWrites::ALL,
                })],
                ..Default::default()
            }),
            depth_stencil: Some(bevy::render::render_resource::DepthStencilState {
                format: bevy::core_pipeline::core_3d::CORE_3D_DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(bevy::render::render_resource::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            ..Default::default()
        };
        super::AtmospherePipelineSpecializer
            .specialize(
                super::AtmospherePipelineKey {
                    msaa: super::Msaa::Sample4,
                    format: render_scene::SCENE_COLOR_FORMAT,
                    stars,
                    skybox,
                    opaque_alpha,
                },
                &mut descriptor,
            )
            .unwrap();
        let target = descriptor.fragment.unwrap().targets.remove(0).unwrap();
        let expected = if opaque_alpha && !stars && !skybox {
            super::ColorWrites::ALL
        } else {
            super::ColorWrites::COLOR
        };
        assert_eq!(
            target.write_mask, expected,
            "{stars} {skybox} {opaque_alpha}"
        );
        if !stars && !skybox {
            assert_eq!(target.blend, None);
        }
    }
}

/// Creates the minimal render app needed to verify resource installation.
fn app_with_noop_render_sub_app() -> App {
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
            .expect("the NOOP adapter is built in");
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let mut render_app = SubApp::new();
    render_app
        .insert_resource(RenderDevice::from(device))
        .insert_resource(RenderQueue::new(queue))
        .insert_resource(RenderAdapterInfo::new(adapter.get_info()))
        .insert_resource(RenderAdapter::new(adapter))
        .insert_resource(DrawFunctions::<Opaque3d>::default())
        .insert_resource(DrawFunctions::<Transparent3d>::default())
        .add_schedule(Schedule::new(RenderStartup))
        .add_schedule(Render::base_schedule())
        .add_schedule(Schedule::new(ExtractSchedule));

    let mut app = App::new();
    app.insert_resource(Assets::<Shader>::default())
        .insert_sub_app(RenderApp, render_app);
    app
}

/// Supplies original carrier pixels without requiring installed game fixtures.
pub(super) fn synthetic_runtime(seed: u8) -> Arc<RuntimeAtmosphereAssets> {
    let textures = [
        (AtmosphereRole::Sun, "textures/environment/sun.png", 32, 32),
        (
            AtmosphereRole::MoonPhases,
            "textures/environment/moon_phases.png",
            128,
            64,
        ),
        (
            AtmosphereRole::Clouds,
            "textures/environment/clouds.png",
            256,
            256,
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (role, source_path, width, height))| {
        let rgba8 = vec![seed.wrapping_add(index as u8); (width * height * 4) as usize];
        AtmosphereTexture {
            role,
            source_path: source_path.into(),
            source_bytes: 1,
            source_sha256: [index as u8 + 1; 32],
            pixels_sha256: Sha256::digest(&rgba8).into(),
            width,
            height,
            rgba8: rgba8.into_boxed_slice(),
        }
    })
    .collect::<Vec<_>>()
    .into_boxed_slice();
    let blob = encode_atmosphere_blob(&CompiledAtmosphereAssets {
        source_manifest_sha256: [0x66; 32],
        textures,
        biome_profiles: Box::new([]),
        fog_profiles: Box::new([]),
    })
    .unwrap();
    Arc::new(RuntimeAtmosphereAssets::decode(&blob).unwrap())
}

#[test]
fn standalone_chunk_renderer_installs_and_starts_atmosphere_gpu_resources() {
    let mut app = app_with_noop_render_sub_app();
    app.add_plugins(ChunkRenderPlugin::new(1));
    app.finish();

    assert!(!app.world().contains_resource::<RuntimeStageProfiler>());
    let render_app = app.sub_app_mut(RenderApp);
    assert!(
        render_app
            .world()
            .contains_resource::<AtmosphereRenderInstalled>()
    );
    assert!(
        !render_app
            .world()
            .contains_resource::<RuntimeStageProfiler>()
    );
    render_app.world_mut().run_schedule(RenderStartup);
    assert!(render_app.world().contains_resource::<AtmosphereGpu>());
}

#[test]
fn enabled_stage_profiler_is_shared_with_the_render_world() {
    let mut app = app_with_noop_render_sub_app();
    app.insert_resource(RuntimeStageProfiler::new(true));
    app.add_plugins(ChunkRenderPlugin::new(1));

    assert!(
        app.sub_app(RenderApp)
            .world()
            .contains_resource::<RuntimeStageProfiler>()
    );
}

#[test]
fn gameplay_profiler_is_shared_without_enabling_aggregate_snapshots() {
    let mut app = app_with_noop_render_sub_app();
    app.insert_resource(RuntimeStageProfiler::for_gameplay(false, None));
    app.add_plugins(ChunkRenderPlugin::new(1));
    let profiler = app
        .sub_app(RenderApp)
        .world()
        .resource::<RuntimeStageProfiler>();
    assert!(!profiler.enabled());
    assert!(
        profiler
            .take_snapshot_if_due(std::time::Duration::ZERO)
            .is_none()
    );
}

#[test]
fn gpu_preparation_uploads_once_per_stable_asset_identity() {
    let mut app = app_with_noop_render_sub_app();
    app.add_plugins(ChunkRenderPlugin::new(1));
    app.finish();

    let render_app = app.sub_app_mut(RenderApp);
    render_app.world_mut().run_schedule(RenderStartup);
    let identity = [0x31; 32];
    render_app
        .world_mut()
        .insert_resource(AtmosphereTextureAssets::new(
            synthetic_runtime(0x10),
            identity,
        ));
    render_app
        .world_mut()
        .run_system_once(prepare_atmosphere_textures)
        .unwrap();
    assert_eq!(
        render_app.world().resource::<AtmosphereGpu>().upload_count,
        1
    );

    render_app
        .world_mut()
        .insert_resource(AtmosphereTextureAssets::new(
            synthetic_runtime(0x20),
            identity,
        ));
    render_app
        .world_mut()
        .run_system_once(prepare_atmosphere_textures)
        .unwrap();
    assert_eq!(
        render_app.world().resource::<AtmosphereGpu>().upload_count,
        1
    );

    render_app
        .world_mut()
        .insert_resource(AtmosphereTextureAssets::new(
            synthetic_runtime(0x20),
            [0x32; 32],
        ));
    render_app
        .world_mut()
        .run_system_once(prepare_atmosphere_textures)
        .unwrap();
    assert_eq!(
        render_app.world().resource::<AtmosphereGpu>().upload_count,
        2
    );
    for (kind, expected_uploads) in [
        (render_scene::SkyKind::End, 3),
        (render_scene::SkyKind::End, 3),
        (render_scene::SkyKind::Overworld, 4),
    ] {
        render_app
            .world_mut()
            .insert_resource(render_scene::AtmosphereFrame::default().with_sky_kind(kind));
        render_app
            .world_mut()
            .run_system_once(prepare_atmosphere_textures)
            .unwrap();
        assert_eq!(
            render_app.world().resource::<AtmosphereGpu>().upload_count,
            expected_uploads
        );
    }
}

/// Runs uniform preparation once and returns the cumulative frame and skybox writes.
fn prepare_uniforms(world: &mut bevy::prelude::World) -> [u32; 2] {
    world
        .run_system_once(super::prepare_atmosphere_uniform)
        .unwrap();
    world.resource::<AtmosphereGpu>().uniform_writes
}

#[test]
fn sky_queue_reuses_a_resized_target_and_replaces_hdr_and_msaa_keys() {
    use bevy::prelude::{DetectChanges, Entity, Msaa};
    use bevy::render::view::ExtractedView;
    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<super::AtmospherePipeline>();
    world.run_system_once(super::init_atmosphere_gpu).unwrap();
    let mut queue = Schedule::default();
    queue.add_systems(super::queue_atmosphere);
    let entity = world
        .query::<(Entity, &ExtractedView)>()
        .single(world)
        .unwrap()
        .0;
    queue.run(world);
    let original = world.resource::<AtmosphereGpu>().pipelines.clone();
    assert_eq!(original.len(), super::SKY_VARIANTS.len());
    world.clear_trackers();
    world.get_mut::<ExtractedView>(entity).unwrap().viewport.z += 32;
    queue.run(world);
    assert!(!world.resource_ref::<AtmosphereGpu>().is_changed());
    assert!(world.resource::<AtmosphereGpu>().pipelines == original);
    for (msaa, format) in [
        (Msaa::Off, render_scene::SCENE_COLOR_FORMAT),
        (Msaa::Off, render_scene::SCENE_HDR_FORMAT),
        (Msaa::Sample4, render_scene::SCENE_HDR_FORMAT),
    ] {
        *world.get_mut::<Msaa>(entity).unwrap() = msaa;
        world
            .get_mut::<ExtractedView>(entity)
            .unwrap()
            .target_format = format;
        queue.run(world);
        let pipelines = &world.resource::<AtmosphereGpu>().pipelines;
        assert_eq!(pipelines.len(), super::SKY_VARIANTS.len());
        assert!(
            pipelines
                .keys()
                .all(|key| key.msaa == msaa && key.format == format)
        );
    }
    world.entity_mut(entity).remove::<ExtractedView>();
    queue.run(world);
    assert!(world.resource::<AtmosphereGpu>().pipelines.is_empty());
}

#[test]
fn uniform_preparation_writes_only_changed_bytes() {
    use bevy::prelude::DetectChanges;
    let mut app = app_with_noop_render_sub_app();
    app.add_plugins(ChunkRenderPlugin::new(1));
    app.finish();
    let world = app.sub_app_mut(RenderApp).world_mut();
    world.run_schedule(RenderStartup);
    world.insert_resource(AtmosphereTextureAssets::new(
        synthetic_runtime(0x10),
        [0x31; 32],
    ));
    let settings = render_scene::SkyboxSettings::default();
    world.insert_resource(settings);
    world.insert_resource(render_scene::AtmosphereFrame::default());
    let mut schedule = Schedule::default();
    schedule.add_systems(super::prepare_atmosphere_uniform);
    schedule.run(world);
    assert_eq!(world.resource::<AtmosphereGpu>().uniform_writes, [1, 1]);
    world.clear_trackers();
    schedule.run(world);
    assert!(!world.resource_ref::<AtmosphereGpu>().is_changed());
    world.insert_resource(settings);
    schedule.run(world);
    assert!(!world.resource_ref::<AtmosphereGpu>().is_changed());
    assert_eq!(prepare_uniforms(world), [1, 1]);

    world.insert_resource(
        render_scene::AtmosphereFrame::default().with_sky_kind(render_scene::SkyKind::End),
    );
    assert_eq!(prepare_uniforms(world), [2, 2]);
    assert_eq!(prepare_uniforms(world), [2, 2]);

    world.insert_resource(render_scene::SkyboxSettings {
        visible: !settings.visible,
        ..settings
    });
    assert_eq!(prepare_uniforms(world), [2, 3]);

    // A recreated GPU resource starts from its initial buffer contents and must write again.
    schedule.run(world);
    world.run_system_once(super::init_atmosphere_gpu).unwrap();
    schedule.run(world);
    assert_eq!(world.resource::<AtmosphereGpu>().uniform_writes, [1, 1]);
}
