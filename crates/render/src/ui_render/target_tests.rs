//! Allocation lifetime and native-pixel raster checks for reduced-world composition.

use super::*;
use bevy::{
    asset::AssetPlugin,
    camera::{CameraMainTextureUsages, CameraPlugin, RenderTarget},
    core_pipeline::CorePipelinePlugin,
    ecs::system::RunSystemOnce,
    image::ImagePlugin,
    mesh::MeshPlugin,
    render::{
        RenderApp, RenderPlugin,
        camera::ExtractedCamera,
        renderer::{RenderInstance, RenderQueue},
        texture::{OutputColorAttachment, TextureCache},
        view::{ExtractedView, RetainedViewEntity, ViewTargetAttachments, prepare_view_targets},
    },
    window::WindowPlugin,
};

/// Starts only Bevy's core resources, with no camera or unrelated terrain pipeline warmup.
fn fixture(render: RenderPlugin) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_plugins(WindowPlugin {
            primary_window: None,
            ..default()
        })
        .add_plugins((AssetPlugin::default(), TransformPlugin))
        .add_plugins(render)
        .add_plugins((
            ImagePlugin::default(),
            MeshPlugin,
            CameraPlugin,
            CorePipelinePlugin,
        ));
    super::super::upscale::install(&mut app);
    app.finish();
    app.cleanup();
    app.update();
    let shaders = {
        let render = app.sub_app(RenderApp).world();
        let blit = render.resource::<BlitPipeline>();
        [
            blit.fullscreen_shader.shader(),
            blit.fragment_shader.clone(),
        ]
    };
    test_time::eventually("native UI fixture blit shaders", || {
        app.update();
        let assets = app.world().resource::<bevy::asset::AssetServer>();
        shaders
            .iter()
            .all(|shader| assets.is_loaded_with_dependencies(shader.id()))
    });
    app.update();
    app
}

/// Creates a validation device without depending on terrain test modules.
fn noop_renderer() -> RenderPlugin {
    use bevy::render::{
        renderer::{RenderAdapter, RenderAdapterInfo},
        settings::RenderCreation,
    };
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
    let info = adapter.get_info();
    let (device, queue) =
        bevy::tasks::block_on(adapter.request_device(&default())).expect("NOOP UI fixture device");
    RenderPlugin {
        render_creation: RenderCreation::manual(
            RenderDevice::from(device),
            RenderQueue::new(queue),
            RenderAdapterInfo::new(info),
            RenderAdapter::new(adapter),
            RenderInstance::new(instance),
        ),
        synchronous_pipeline_compilation: true,
        ..default()
    }
}

/// Attaches a real output while retaining independent low-resolution world metadata.
fn view(world: &mut World, output: [u32; 2], internal: [u32; 2]) -> Entity {
    let entity = view_target(world, output, internal);
    world.run_system_once(prepare_native_ui_targets).unwrap();
    entity
}

/// Builds the world/output pair without requesting any upscale pipeline.
fn view_target(world: &mut World, output: [u32; 2], internal: [u32; 2]) -> Entity {
    view_with_formats(world, output, internal, &[])
}

/// An alternate UNORM view lets the sparse HUD blend into the acquired image.
fn view_with_formats(
    world: &mut World,
    output: [u32; 2],
    internal: [u32; 2],
    view_formats: &[TextureFormat],
) -> Entity {
    let entity = world.spawn_empty().id();
    let target = RenderTarget::Window(bevy::window::WindowRef::Entity(entity))
        .normalize(None)
        .unwrap();
    let device = world.resource::<RenderDevice>();
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("native UI fixture output"),
        size: Extent3d {
            width: output[0],
            height: output[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: render_scene::SCENE_COLOR_FORMAT,
        // Deliberately not sampleable: the production path must never read its output.
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        texture_binding_view_dimension: None,
        view_formats,
    });
    world.init_resource::<ViewTargetAttachments>();
    world.resource_mut::<ViewTargetAttachments>().insert(
        target.clone(),
        OutputColorAttachment::new(texture.create_view(&default()), texture.format()),
    );
    world.init_resource::<TextureCache>();
    world.init_resource::<ClearColor>();
    let mut camera = crate::render_test_support::camera(false);
    camera.target = Some(target);
    camera.physical_target_size = Some(UVec2::from_array(internal));
    camera.physical_viewport_size = camera.physical_target_size;
    world.entity_mut(entity).insert((
        camera,
        ExtractedView {
            retained_view_entity: RetainedViewEntity::new(entity.into(), None, 0),
            clip_from_view: Mat4::IDENTITY,
            world_from_view: GlobalTransform::default(),
            clip_from_world: None,
            target_format: render_scene::SCENE_COLOR_FORMAT,
            viewport: UVec4::new(0, 0, internal[0], internal[1]),
            color_grading: default(),
            invert_culling: false,
        },
        CameraMainTextureUsages(
            TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_DST,
        ),
        Msaa::Off,
        crate::render_scale::RenderScaleOutput(UVec2::from_array(output)),
    ));
    world.run_system_once(prepare_view_targets).unwrap();
    entity
}

/// Applies the same ordered view-target and native-target preparation as the UI plugin.
fn prepare(world: &mut World) {
    world.run_system_once(prepare_view_targets).unwrap();
    world.run_system_once(prepare_native_ui_targets).unwrap();
}

/// Display encoding can change while the output format and native textures stay the same.
#[test]
fn native_presentation_follows_the_display_color_space() {
    let mut app = fixture(noop_renderer());
    let world = app.sub_app_mut(RenderApp).world_mut();
    let entity = view(world, [32, 32], [16, 16]);
    let native = world.get::<NativeUiTarget>(entity).unwrap();
    let original = native.textures[0].id();
    let sdr = native.present_pipeline;
    for space in [SurfaceColorSpace::Pq, SurfaceColorSpace::Srgb] {
        let display = bevy::window::DisplayTarget::default().resolve(space);
        world.entity_mut(entity).insert(ViewDisplayTarget(display));
        world.run_system_once(prepare_native_ui_targets).unwrap();
        ready_pipelines(world);
        let native = world.get::<NativeUiTarget>(entity).unwrap();
        assert_eq!(native.textures[0].id(), original);
        assert_eq!(native.present_pipeline != sdr, space.is_hdr());
        let pipeline = world
            .resource::<PipelineCache>()
            .get_render_pipeline_descriptor(native.present_pipeline);
        let layout = &world.resource::<BlitPipeline>().display_target_layout;
        assert_eq!(pipeline.layout.contains(layout), space.is_hdr());
    }
}

#[test]
fn native_ui_pair_keeps_output_pixels_and_reuses_across_world_scale_changes() {
    let mut app = fixture(noop_renderer());
    let world = app.sub_app_mut(RenderApp).world_mut();
    let entity = view(world, [81, 61], [8, 6]);
    ready_pipelines(world);
    let original = world
        .get::<NativeUiTarget>(entity)
        .unwrap()
        .textures
        .each_ref()
        .map(Texture::id);
    for internal in [[8, 6], [40, 30], [54, 41], [8, 6]] {
        let mut camera = world.get_mut::<ExtractedCamera>(entity).unwrap();
        camera.physical_target_size = Some(UVec2::from_array(internal));
        camera.physical_viewport_size = camera.physical_target_size;
        prepare(world);
        let target = world.get::<ViewTarget>(entity).unwrap();
        let native = world.get::<NativeUiTarget>(entity).unwrap();
        assert_eq!(native.textures.each_ref().map(Texture::id), original);
        assert_eq!(native.extent(), [81, 61]);
        assert!(!native.is_ready() && !native.was_presented());
        native.mark_presented();
        assert!(
            !native.was_presented(),
            "unseeded UI cannot suppress the fallback blit"
        );
        let low = target.main_texture().id();
        assert_eq!(
            [
                target.main_texture().width(),
                target.main_texture().height()
            ],
            internal
        );
        let ui = UiTarget::new(target, Some(native));
        assert!(ui.is_native());
        assert_eq!(
            [ui.main_texture().width(), ui.main_texture().height()],
            [81, 61]
        );
        assert_eq!(ui.main_texture_other().id(), native.textures[1].id());
        let a = ui.main_texture_view().id();
        let b = ui.main_texture_other_view().id();
        let write = ui.post_process_write();
        assert_eq!((write.source.id(), write.destination.id()), (a, b));
        assert_eq!(ui.main_texture_view().id(), b);
        assert_eq!(
            target.main_texture().id(),
            low,
            "UI ping-pong never flips world history"
        );
        native.ready.store(true, Ordering::Relaxed);
        native.mark_presented();
        assert!(native.was_presented());
    }
    prepare(world);
    let native = world.get::<NativeUiTarget>(entity).unwrap();
    assert!(!native.is_ready() && !native.was_presented());
    world
        .entity_mut(entity)
        .remove::<crate::render_scale::RenderScaleOutput>();
    world.run_system_once(prepare_native_ui_targets).unwrap();
    assert!(world.get::<NativeUiTarget>(entity).is_none());
}

/// A swap chain acquired after preparation must not cost the native pair, or the HUD blurs.
#[test]
fn a_deferred_swap_chain_keeps_the_native_pair() {
    use crate::swap_chain::tests::surface;
    let mut app = fixture(noop_renderer());
    let world = app.sub_app_mut(RenderApp).world_mut();
    let output = [81, 61];
    let entity = view_target(world, output, [8, 6]);
    surface::open_window(world, entity, output, || {});
    world.init_resource::<bevy::render::view::window::DeferSwapChainAcquisition>();
    let mut pair = None;
    for _ in 0..2 {
        surface::prepare_views(world);
        world.run_system_once(prepare_native_ui_targets).unwrap();
        let target = world.get::<ViewTarget>(entity).unwrap();
        assert!(target.out_texture().is_none(), "nothing is acquired yet");
        let native = world
            .get::<NativeUiTarget>(entity)
            .expect("the output's size and format are already known");
        assert_eq!(native.extent(), output);
        let ids = native.textures.each_ref().map(Texture::id);
        assert_eq!(*pair.get_or_insert(ids), ids, "the pair is reused");
    }
}

/// Leaving full size must reuse warm textures and pipelines, so the HUD never blurs.
#[test]
fn a_reserve_warms_the_native_pair_that_the_first_reduced_frame_uses() {
    let mut app = fixture(noop_renderer());
    let world = app.sub_app_mut(RenderApp).world_mut();
    let output = [81, 61];
    let entity = view_target(world, output, output);
    world.entity_mut(entity).remove::<RenderScaleOutput>();
    prepare(world);
    assert!(
        world.get::<NativeUiTarget>(entity).is_none(),
        "nothing is allocated without a reserve"
    );
    let reserve = RenderScaleReserve(UVec2::from_array(output));
    world.entity_mut(entity).insert(reserve);
    prepare(world);
    ready_pipelines(world);
    let warm = world
        .get::<NativeUiTarget>(entity)
        .unwrap()
        .textures
        .each_ref()
        .map(Texture::id);
    let resize = |world: &mut World, size: [u32; 2]| {
        let mut camera = world.get_mut::<ExtractedCamera>(entity).unwrap();
        camera.physical_target_size = Some(UVec2::from_array(size));
        camera.physical_viewport_size = camera.physical_target_size;
        let mut view = world.entity_mut(entity);
        if size == output {
            view.remove::<RenderScaleOutput>().insert(reserve);
        } else {
            view.remove::<RenderScaleReserve>()
                .insert(RenderScaleOutput(UVec2::from_array(output)));
        }
        prepare(world);
    };
    for size in [output, [69, 52], [61, 46], output] {
        resize(world, size);
        let target = world.get::<ViewTarget>(entity).unwrap();
        let native = world.get::<NativeUiTarget>(entity).unwrap();
        assert_eq!(native.textures.each_ref().map(Texture::id), warm);
        let reduced = size != output;
        assert_eq!(native.is_available(), reduced, "{size:?}");
        let ui = UiTarget::new(target, Some(native));
        assert_eq!(ui.is_native(), reduced, "{size:?}");
        assert_eq!(
            [ui.main_texture().width(), ui.main_texture().height()],
            output,
            "the HUD keeps output pixels at {size:?}"
        );
    }
}

/// Resolving for a target that is only warm would cost a pass on every full-size frame.
#[test]
fn a_reserved_target_leaves_the_lazy_scene_resolve_pending() {
    use crate::scene_target::{MultisampleFallback, SceneTarget, prepare_scene_targets};
    use bevy::render::{
        renderer::{CurrentView, RenderAdapter},
        sync_world::MainEntity,
    };
    let Some(mut app) = raster_fixture() else {
        return;
    };
    let world = app.sub_app_mut(RenderApp).world_mut();
    if !world
        .resource::<RenderAdapter>()
        .get_texture_format_features(render_scene::SCENE_COLOR_FORMAT)
        .flags
        .sample_count_supported(2)
    {
        eprintln!("missing fixture: 2x MSAA scene format support");
        return;
    }
    let entity = view_target(world, [16, 16], [16, 16]);
    world.init_resource::<MultisampleFallback>();
    world.insert_resource(CurrentView(entity));
    world
        .entity_mut(entity)
        .remove::<RenderScaleOutput>()
        .insert((
            RenderScaleReserve(UVec2::splat(16)),
            Camera3d::default(),
            Msaa::Sample2,
            MainEntity::from(entity),
        ));
    prepare(world);
    ready_pipelines(world);
    let device = world.resource::<RenderDevice>().clone();
    for reserved in [true, false] {
        if !reserved {
            world
                .entity_mut(entity)
                .insert(RenderScaleOutput(UVec2::splat(16)));
        }
        prepare(world);
        world.run_system_once(prepare_scene_targets).unwrap();
        crate::render_test_support::record(world, &device, |world, context| {
            let target = world.get::<ViewTarget>(entity).unwrap();
            let scene = world.get::<SceneTarget>(entity).unwrap();
            scene.finish_lazily(context, world, target, true);
            assert!(scene.pending_samples().is_some());
        });
        world
            .run_system_once::<_, (), _>(super::super::overlay::ui_overlay)
            .unwrap();
        let scene = world.get::<SceneTarget>(entity).unwrap();
        assert_eq!(scene.pending_samples().is_some(), reserved);
    }
}

#[test]
fn native_ui_target_rejects_stale_output_and_releases_removed_views() {
    let mut app = fixture(noop_renderer());
    let world = app.sub_app_mut(RenderApp).world_mut();
    let entity = view(world, [81, 61], [8, 6]);
    world
        .entity_mut(entity)
        .insert(crate::render_scale::RenderScaleOutput(UVec2::new(80, 60)));
    world.run_system_once(prepare_native_ui_targets).unwrap();
    assert!(world.get::<NativeUiTarget>(entity).is_none());
    world
        .entity_mut(entity)
        .insert(crate::render_scale::RenderScaleOutput(UVec2::new(81, 61)));
    world.run_system_once(prepare_native_ui_targets).unwrap();
    assert!(world.get::<NativeUiTarget>(entity).is_some());
    world.entity_mut(entity).remove::<ViewTarget>();
    world.run_system_once(prepare_native_ui_targets).unwrap();
    assert!(world.get::<NativeUiTarget>(entity).is_none());
}

#[test]
fn screen_ui_layers_stay_native_at_ten_and_fifty_percent_and_follow_output_resize() {
    use super::super::composite::{UiLayerStore, UiLayerTexture, prepare_ui_layers};
    let mut app = fixture(noop_renderer());
    let world = app.sub_app_mut(RenderApp).world_mut();
    world.init_resource::<UiLayerStore>();
    let entity = view(world, [81, 61], [8, 6]);
    ready_pipelines(world);
    world.run_system_once(prepare_ui_layers).unwrap();
    let original_layer = world.get::<UiLayerTexture>(entity).unwrap().texture.id();
    let original_native = world.get::<NativeUiTarget>(entity).unwrap().textures[0].id();
    for internal in [[8, 6], [41, 31], [8, 6]] {
        let mut camera = world.get_mut::<ExtractedCamera>(entity).unwrap();
        camera.physical_target_size = Some(UVec2::from_array(internal));
        camera.physical_viewport_size = camera.physical_target_size;
        prepare(world);
        world.run_system_once(prepare_ui_layers).unwrap();
        let layer = world.get::<UiLayerTexture>(entity).unwrap();
        assert_eq!([layer.texture.width(), layer.texture.height()], [81, 61]);
        assert_eq!(
            layer.texture.id(),
            original_layer,
            "world scale must not reallocate native UI layers"
        );
        assert_eq!(
            world.get::<NativeUiTarget>(entity).unwrap().textures[0].id(),
            original_native
        );
    }
    let output = [121, 91];
    let texture = world
        .resource::<RenderDevice>()
        .create_texture(&TextureDescriptor {
            label: Some("resized native UI output"),
            size: Extent3d {
                width: output[0],
                height: output[1],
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
    let target = world
        .get::<ExtractedCamera>(entity)
        .unwrap()
        .target
        .clone()
        .unwrap();
    world.resource_mut::<ViewTargetAttachments>().insert(
        target,
        OutputColorAttachment::new(texture.create_view(&default()), texture.format()),
    );
    world
        .entity_mut(entity)
        .insert(crate::render_scale::RenderScaleOutput(UVec2::from_array(
            output,
        )));
    for internal in [[12, 9], [61, 46]] {
        let mut camera = world.get_mut::<ExtractedCamera>(entity).unwrap();
        camera.physical_target_size = Some(UVec2::from_array(internal));
        camera.physical_viewport_size = camera.physical_target_size;
        prepare(world);
        world.run_system_once(prepare_ui_layers).unwrap();
        let layer = world.get::<UiLayerTexture>(entity).unwrap();
        assert_eq!([layer.texture.width(), layer.texture.height()], output);
        assert_ne!(
            layer.texture.id(),
            original_layer,
            "native output resize replaces the UI raster"
        );
        assert_ne!(
            world.get::<NativeUiTarget>(entity).unwrap().textures[0].id(),
            original_native
        );
        let low = world.get::<ViewTarget>(entity).unwrap().main_texture();
        assert_eq!(
            [low.width(), low.height()],
            internal,
            "world keeps its independent render extent"
        );
    }
}

/// Reads output pixels using padded GPU copy rows, without another rendering update.
fn pixels(world: &World, entity: Entity) -> Vec<[u8; 4]> {
    let device = world.resource::<RenderDevice>();
    let queue = world.resource::<RenderQueue>();
    let target = world.get::<ViewTarget>(entity).unwrap();
    let output = target.out_texture().unwrap().texture();
    let row_bytes = (output.width() * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("native UI raster readback"),
        size: u64::from(row_bytes) * u64::from(output.height()),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&default());
    encoder.copy_texture_to_buffer(
        output.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_bytes),
                rows_per_image: Some(output.height()),
            },
        },
        output.size(),
    );
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    buffer
        .slice(..)
        .get_mapped_range()
        .unwrap()
        .chunks_exact(row_bytes as usize)
        .flat_map(|row| {
            row[..output.width() as usize * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
        })
        .collect()
}

#[test]
fn native_one_pixel_hud_survives_ten_percent_world_upscale_and_empty_next_frame() {
    for mode in UpscalingMode::ALL {
        native_one_pixel_hud(mode);
    }
}

/// Checks a filter through real GPU draws and output readback, including an empty next HUD.
fn native_one_pixel_hud(mode: UpscalingMode) {
    let Some(mut app) = raster_fixture() else {
        return;
    };
    let world = app.sub_app_mut(RenderApp).world_mut();
    world.insert_resource(RenderScaleUpscaling(mode));
    let entity = view(world, [40, 30], [4, 3]);
    ready_pipelines(world);
    let device = world.resource::<RenderDevice>().clone();
    {
        let adapter = bevy::tasks::block_on(
            world
                .resource::<RenderInstance>()
                .request_adapter(&default()),
        )
        .expect("replacement native UI fixture adapter");
        let (replacement, _queue) =
            bevy::tasks::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_limits: adapter.limits(),
                ..default()
            }))
            .expect("replacement native UI fixture device");
        let native = world.get::<NativeUiTarget>(entity).unwrap();
        let target = world.get::<ViewTarget>(entity).unwrap();
        assert!(native.matches(&device, target, [40, 30]));
        assert!(
            !native.matches(&RenderDevice::from(replacement), target, [40, 30]),
            "native UI resources cannot survive device replacement"
        );
    }
    let source: Vec<[u8; 4]> = (0..3)
        .flat_map(|y| (0..4).map(move |x| [20 + x * 50, 40 + y * 50, 60, 255]))
        .collect();
    let shader = device
        .wgpu_device()
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("one output pixel HUD witness"),
            source: wgpu::ShaderSource::Wgsl(
                r#"
@vertex fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4(vec2(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - vec2(1.0), 0.0, 1.0);
}
@fragment fn fragment() -> @location(0) vec4<f32> { return vec4(1.0); }
"#
                .into(),
            ),
        });
    let hud = device
        .wgpu_device()
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("one native HUD pixel"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: render_scene::SCENE_COLOR_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: default(),
            depth_stencil: None,
            multisample: default(),
            multiview_mask: None,
            cache: None,
        });
    let mut previous = None;
    for draw_hud in [true, false] {
        world.run_system_once(prepare_native_ui_targets).unwrap();
        let target = world.get::<ViewTarget>(entity).unwrap();
        let native = world.get::<NativeUiTarget>(entity).unwrap();
        assert!(!native.is_ready() && !native.was_presented());
        world.resource::<RenderQueue>().write_texture(
            target.main_texture().as_image_copy(),
            bytemuck::cast_slice(&source),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(16),
                rows_per_image: Some(3),
            },
            Extent3d {
                width: 4,
                height: 3,
                depth_or_array_layers: 1,
            },
        );
        let (_, commands) = crate::render_test_support::record(world, &device, |world, context| {
            let target = world.get::<ViewTarget>(entity).unwrap();
            let native = world.get::<NativeUiTarget>(entity).unwrap();
            assert!(!native.present(world, context, entity, target));
            assert!(native.seed(world, context, target, None));
            if draw_hud {
                let view = UiTarget::new(target, Some(native)).main_texture_view();
                let attachments = [Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })];
                let mut pass =
                    context
                        .command_encoder()
                        .begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("native one-pixel HUD"),
                            color_attachments: &attachments,
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                pass.set_pipeline(&hud);
                pass.set_scissor_rect(17, 3, 1, 1);
                pass.draw(0..3, 0..1);
            }
            assert!(native.present(world, context, entity, target));
            assert!(native.was_presented());
            assert!(
                target.needs_present(),
                "native output must pass Bevy's surface presentation gate"
            );
        });
        world.resource::<RenderQueue>().submit(commands);
        let actual = pixels(world, entity);
        if draw_hud {
            assert_eq!(actual[3 * 40 + 17], [255; 4]);
        }
        // The output gradient needs more colour steps than the input columns.
        let red_steps = |pixels: &[[u8; 4]]| {
            pixels
                .iter()
                .map(|pixel| pixel[0])
                .collect::<std::collections::BTreeSet<_>>()
                .len()
        };
        assert!(red_steps(&actual[10 * 40..11 * 40]) > red_steps(&source));
        for (index, pixel) in actual.iter().enumerate() {
            if draw_hud && index == 3 * 40 + 17 {
                continue;
            }
            assert!(
                pixel[2].abs_diff(60) <= 1,
                "uniform blue must survive filtering"
            );
            assert_eq!(pixel[3], 255);
            if index != 3 * 40 + 17
                && let Some(before) = &previous
            {
                let before: &Vec<[u8; 4]> = before;
                assert_eq!(*pixel, before[index], "only the HUD pixel may change");
            }
        }
        previous = Some(actual);
        assert_eq!(
            world
                .get::<NativeUiTarget>(entity)
                .unwrap()
                .seed_bindings
                .lock()
                .unwrap()
                .len(),
            1 + usize::from(mode == UpscalingMode::Fsr1Sharp),
            "only sharpening binds the second native texture"
        );
    }
}

#[test]
fn absent_blit_resources_still_release_unscaled_native_targets() {
    let mut app = fixture(noop_renderer());
    let world = app.sub_app_mut(RenderApp).world_mut();
    let entity = view(world, [81, 61], [8, 6]);
    world.remove_resource::<BlitPipeline>();
    world.remove_resource::<SpecializedRenderPipelines<BlitPipeline>>();
    world
        .entity_mut(entity)
        .remove::<crate::render_scale::RenderScaleOutput>();
    world.run_system_once(prepare_native_ui_targets).unwrap();
    assert!(world.get::<NativeUiTarget>(entity).is_none());
    world
        .entity_mut(entity)
        .insert(crate::render_scale::RenderScaleOutput(UVec2::new(81, 61)));
    world.run_system_once(prepare_native_ui_targets).unwrap();
    assert!(
        world.get::<NativeUiTarget>(entity).is_none(),
        "missing blit resources cannot admit an unseedable native scene"
    );
}

/// An allocation failure must not publish unusable textures or keep a stale native target.
#[test]
fn failed_native_ui_allocation_withholds_the_target() {
    let mut app = fixture(noop_renderer());
    let world = app.sub_app_mut(RenderApp).world_mut();
    let _failure = crate::gpu_allocation::inject(|label, _| label == "native-resolution UI scene");
    let entity = view(world, [81, 61], [8, 6]);
    assert!(world.get::<NativeUiTarget>(entity).is_none());
}

/// Native scene allocation retries after memory pressure without blocking every frame.
#[test]
fn native_ui_allocation_retries_after_backoff_and_recovers() {
    use std::{cell::Cell, rc::Rc};
    let mut app = fixture(noop_renderer());
    let world = app.sub_app_mut(RenderApp).world_mut();
    let entity = view(world, [81, 61], [8, 6]);
    world.entity_mut(entity).remove::<NativeUiTarget>();
    let attempts = Rc::new(Cell::new(0));
    let observed = Rc::clone(&attempts);
    let failure = crate::gpu_allocation::inject(move |label, _| {
        if label == "native-resolution UI scene" {
            observed.set(observed.get() + 1);
            true
        } else {
            false
        }
    });
    let mut system = IntoSystem::into_system(prepare_native_ui_targets);
    system.initialize(world);
    for expected in [1, 1, 1, 2] {
        system.run((), world).unwrap();
        assert_eq!(attempts.get(), expected);
        assert!(world.get::<NativeUiTarget>(entity).is_none());
    }
    drop(failure);
    for _ in 0..5 {
        system.run((), world).unwrap();
    }
    assert!(world.get::<NativeUiTarget>(entity).is_some());
}

/// HDR world targets keep their format while native UI retains the output's dimensions.
#[test]
fn native_ui_supports_scaled_hdr_views() {
    let Some(mut app) = raster_fixture() else {
        return;
    };
    let world = app.sub_app_mut(RenderApp).world_mut();
    let entity = view(world, [81, 61], [40, 30]);
    world.get_mut::<ExtractedCamera>(entity).unwrap().hdr = true;
    world
        .get_mut::<ExtractedView>(entity)
        .unwrap()
        .target_format = render_scene::SCENE_HDR_FORMAT;
    prepare(world);
    let native = world.get::<NativeUiTarget>(entity).unwrap();
    assert_eq!(native.extent(), [81, 61]);
    assert!(
        native
            .textures
            .iter()
            .all(|texture| texture.format() == render_scene::SCENE_HDR_FORMAT)
    );
    assert_eq!(
        world
            .get::<ViewTarget>(entity)
            .unwrap()
            .main_texture()
            .width(),
        40
    );
    ready_pipelines(world);
    let device = world.resource::<RenderDevice>().clone();
    for mode in UpscalingMode::ALL {
        world.insert_resource(RenderScaleUpscaling(mode));
        world.run_system_once(prepare_native_ui_targets).unwrap();
        let (_, commands) = crate::render_test_support::record(world, &device, |world, context| {
            let target = world.get::<ViewTarget>(entity).unwrap();
            let native = world.get::<NativeUiTarget>(entity).unwrap();
            {
                let attachments = [Some(wgpu::RenderPassColorAttachment {
                    view: target.main_texture_view(),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.25,
                            g: 0.5,
                            b: 0.75,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })];
                context
                    .command_encoder()
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("scaled HDR colour witness"),
                        color_attachments: &attachments,
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
            }
            assert!(native.seed(world, context, target, None));
            assert!(native.present(world, context, entity, target));
        });
        world.resource::<RenderQueue>().submit(commands);
        assert!(pixels(world, entity).iter().all(|pixel| {
            pixel
                .iter()
                .zip([137, 188, 225, 255])
                .all(|(actual, expected)| actual.abs_diff(expected) <= 1)
        }));
    }
}

/// Renders the production reconstruction path or a direct bilinear control into the same output.
fn reconstruct(world: &mut World, entity: Entity, bilinear: bool) -> Vec<[u8; 4]> {
    world.run_system_once(prepare_native_ui_targets).unwrap();
    let device = world.resource::<RenderDevice>().clone();
    let (_, commands) = crate::render_test_support::record(world, &device, |world, context| {
        let target = world.get::<ViewTarget>(entity).unwrap();
        let native = world.get::<NativeUiTarget>(entity).unwrap();
        if bilinear {
            let cache = world.resource::<PipelineCache>();
            let pipeline = cache
                .get_render_pipeline(native.seed_pipelines.bilinear)
                .unwrap();
            let binding = world.resource::<UpscalePipeline>().binding(
                &device,
                cache,
                target.main_texture_view(),
                &native.sampler,
                FsrConstants::new(
                    crate::render_bounds::extent(target.main_texture_view()),
                    native.extent(),
                    None,
                    false,
                ),
            );
            encode_blit(
                world,
                context,
                &native.views[0],
                pipeline,
                &binding,
                None,
                "bilinear control",
            );
            native.ready.store(true, Ordering::Relaxed);
        } else {
            assert!(native.seed(world, context, target, None));
        }
        assert!(native.present(world, context, entity, target));
    });
    world.resource::<RenderQueue>().submit(commands);
    pixels(world, entity)
}

/// Reads the acquired image without a presentation blit to catch a misdirected final stage.
fn reconstruct_direct(world: &mut World, entity: Entity) -> Vec<[u8; 4]> {
    world.run_system_once(prepare_native_ui_targets).unwrap();
    let device = world.resource::<RenderDevice>().clone();
    let (_, commands) = crate::render_test_support::record(world, &device, |world, context| {
        let target = world.get::<ViewTarget>(entity).unwrap();
        let native = world.get::<NativeUiTarget>(entity).unwrap();
        assert!(native.seed(world, context, target, target.out_texture()));
    });
    world.resource::<RenderQueue>().submit(commands);
    pixels(world, entity)
}

#[test]
fn fast_is_bilinear_easu_keeps_edges_sharper_and_rcas_changes_only_detail() {
    let Some(mut app) = raster_fixture() else {
        return;
    };
    let world = app.sub_app_mut(RenderApp).world_mut();
    let entity = view(world, [64, 64], [16, 16]);
    ready_pipelines(world);
    let source: Vec<[u8; 4]> = (0..16)
        .flat_map(|y| {
            (0..16).map(move |x| {
                let value = if x > y { 224 } else { 32 };
                [value, value, value, 255]
            })
        })
        .collect();
    world.resource::<RenderQueue>().write_texture(
        world
            .get::<ViewTarget>(entity)
            .unwrap()
            .main_texture()
            .as_image_copy(),
        bytemuck::cast_slice(&source),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(64),
            rows_per_image: Some(16),
        },
        Extent3d {
            width: 16,
            height: 16,
            depth_or_array_layers: 1,
        },
    );
    let bilinear = reconstruct(world, entity, true);
    assert_eq!(
        reconstruct(world, entity, false),
        bilinear,
        "an unset filter must stay bilinear while FSR is ready"
    );
    let mut upscaled = |mode| {
        world.insert_resource(RenderScaleUpscaling(mode));
        let direct = reconstruct_direct(world, entity);
        let composited = reconstruct(world, entity, false);
        assert_eq!(direct, composited, "{mode:?} must preserve output bytes");
        composited
    };
    let easu = upscaled(UpscalingMode::Fsr1);
    let rcas = upscaled(UpscalingMode::Fsr1Sharp);
    assert_eq!(
        upscaled(UpscalingMode::Fast),
        bilinear,
        "Fast must stay bilinear after FSR has drawn"
    );
    let changed = easu
        .iter()
        .zip(&bilinear)
        .filter(|(a, b)| a[0].abs_diff(b[0]) > 4)
        .count();
    assert!(
        changed > 64,
        "EASU must reconstruct differently from bilinear: {changed}"
    );
    let transition =
        |pixels: &Vec<[u8; 4]>| pixels.iter().filter(|p| (64..192).contains(&p[0])).count();
    assert!(
        transition(&easu) < transition(&bilinear),
        "EASU must narrow diagonal edge transitions: EASU {}, bilinear {}",
        transition(&easu),
        transition(&bilinear)
    );
    assert!(
        rcas.iter().zip(&easu).any(|(a, b)| a[0].abs_diff(b[0]) > 2),
        "RCAS must sharpen reconstructed detail"
    );
    for image in [&easu, &rcas] {
        for (x, y, value) in [(52, 8, 224u8), (8, 52, 32u8)] {
            assert!(
                image[y * 64 + x][0].abs_diff(value) <= 1,
                "flat areas must retain their colour"
            );
            assert_eq!(image[y * 64 + x][3], 255);
        }
        assert!(
            image
                .iter()
                .all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 255)
        );
    }
}

#[test]
fn fsr_preserves_solid_black_and_white_with_sharpening_enabled() {
    let Some(mut app) = raster_fixture() else {
        return;
    };
    let world = app.sub_app_mut(RenderApp).world_mut();
    let entity = view(world, [16, 16], [4, 4]);
    ready_pipelines(world);
    world.insert_resource(RenderScaleUpscaling(UpscalingMode::Fsr1Sharp));
    for value in [0, 255] {
        let source = [[value, value, value, 255]; 16];
        world.resource::<RenderQueue>().write_texture(
            world
                .get::<ViewTarget>(entity)
                .unwrap()
                .main_texture()
                .as_image_copy(),
            bytemuck::cast_slice(&source),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(16),
                rows_per_image: Some(4),
            },
            Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
        );
        assert!(
            reconstruct(world, entity, false)
                .iter()
                .all(|p| *p == [value, value, value, 255])
        );
    }
}

#[test]
fn a_failed_fsr_shader_still_reconstructs_with_the_independent_bilinear_fallback() {
    let Some(mut app) = raster_fixture() else {
        return;
    };
    *app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .get_mut(&super::super::upscale::SHADER)
        .unwrap() = crate::shader_safety::from_wgsl("invalid WGSL", "failed-fsr.wgsl");
    app.update();
    let world = app.sub_app_mut(RenderApp).world_mut();
    let entity = view(world, [16, 16], [4, 4]);
    let stages = world.get::<NativeUiTarget>(entity).unwrap().seed_pipelines;
    let present = world
        .get::<NativeUiTarget>(entity)
        .unwrap()
        .present_pipeline;
    test_time::eventually("failed FSR with a ready bilinear fallback", || {
        let mut cache = world.resource_mut::<PipelineCache>();
        cache.process_queue();
        cache.get_render_pipeline(stages.bilinear).is_some()
            && cache.get_render_pipeline(present).is_some()
            && [stages.easu, stages.rcas].iter().all(|&id| {
                matches!(
                    cache.get_render_pipeline_state(id),
                    CachedPipelineState::Err(error) if !matches!(error,
                        bevy::shader::ShaderCacheError::ShaderNotLoaded(_)
                        | bevy::shader::ShaderCacheError::ShaderImportNotYetAvailable)
                )
            })
    });
    let source = [[70u8, 120, 200, 255]; 16];
    world.resource::<RenderQueue>().write_texture(
        world
            .get::<ViewTarget>(entity)
            .unwrap()
            .main_texture()
            .as_image_copy(),
        bytemuck::cast_slice(&source),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(16),
            rows_per_image: Some(4),
        },
        Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
    );
    let control = reconstruct(world, entity, true);
    assert!(control.iter().all(|p| *p == source[0]));
    for mode in UpscalingMode::ALL {
        world.insert_resource(RenderScaleUpscaling(mode));
        assert_eq!(reconstruct(world, entity, false), control, "{mode:?}");
    }
}

/// Loads real GPU resources and the presentation shaders before offscreen comparisons.
fn raster_fixture() -> Option<App> {
    let renderer = crate::render_test_support::scene_raster::renderer()?;
    Some(fixture(renderer))
}

/// Waits for native reconstruction and presentation, reporting shader errors directly.
fn ready_pipelines(world: &mut World) {
    let ids: Vec<_> = world
        .query::<&NativeUiTarget>()
        .iter(world)
        .flat_map(|native| {
            native
                .seed_pipelines
                .ids()
                .into_iter()
                .chain([native.present_pipeline])
        })
        .collect();
    test_time::eventually("native UI reconstruction pipelines", || {
        let mut cache = world.resource_mut::<PipelineCache>();
        cache.process_queue();
        ids.iter()
            .all(|&id| match cache.get_render_pipeline_state(id) {
                CachedPipelineState::Ok(_) => true,
                CachedPipelineState::Err(error) => {
                    panic!("native reconstruction {id:?}: {error:?}")
                }
                _ => false,
            })
    });
    world.run_system_once(prepare_native_ui_targets).unwrap();
}

#[path = "fallback_tests.rs"]
mod fallback_tests;
