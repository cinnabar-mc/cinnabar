use super::*;
use bevy::ecs::schedule::ScheduleLabel;

/// Requests a headless adapter and initializes the render task pool.
fn fixture() -> Option<(RenderDevice, wgpu::Queue, wgpu::Adapter)> {
    bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::new);
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = match bevy::tasks::block_on(instance.request_adapter(&Default::default())) {
        Ok(adapter) => adapter,
        Err(wgpu::RequestAdapterError::NotFound { .. }) => {
            eprintln!("missing fixture: headless GPU for shared scene attachment tests");
            return None;
        }
        Err(error) => panic!("shared scene adapter: {error}"),
    };
    let (device, queue) = bevy::tasks::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features()
            & wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES,
        ..Default::default()
    }))
    .expect("shared scene device");
    Some((RenderDevice::from(device), queue, adapter))
}

/// Keeps fixture readbacks bounded while exercising multiple fragments and samples.
fn size() -> Extent3d {
    Extent3d {
        width: 2,
        height: 2,
        depth_or_array_layers: 1,
    }
}

#[test]
fn shared_colour_retains_samples_until_one_discarding_resolve() {
    let Some((device, _, adapter)) = fixture() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    for samples in [1, 2, 4, 8] {
        if !adapter
            .get_texture_format_features(format)
            .flags
            .sample_count_supported(samples)
        {
            eprintln!("missing fixture: shared scene {samples}x MSAA format support");
            continue;
        }
        let scene = SceneTarget::new(&device, size(), format, samples).unwrap();
        let resolved = SceneTarget::new(&device, size(), format, 1).unwrap();
        let mut resolves = 0;
        for encoded in [false, true, false, true, false] {
            let attachment = scene.attachment(encoded, LoadOp::Load, None);
            assert!(attachment.resolve_target.is_none());
            assert_eq!(attachment.ops.store, StoreOp::Store);
            assert_eq!(scene.texture.sample_count(), samples);
            resolves += usize::from(attachment.resolve_target.is_some());
        }
        if samples > 1 {
            let final_attachment =
                scene.resolve_attachment(resolved.color_view(false), StoreOp::Discard);
            resolves += usize::from(final_attachment.resolve_target.is_some());
            assert_eq!(final_attachment.ops.store, StoreOp::Discard);
            assert_eq!(resolves, 1);
            // Two samples stay sampleable for the fused UI composite.
            assert_eq!(
                scene.texture.usage(),
                if samples == 2 {
                    TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING
                } else {
                    TextureUsages::RENDER_ATTACHMENT
                }
            );
            assert!(!scene.resolved.load(Ordering::Relaxed));
            let folded = scene.final_attachment(resolved.color_view(false));
            assert!(folded.resolve_target.is_some());
            assert_eq!(folded.ops.store, StoreOp::Discard);
            assert!(scene.resolved.load(Ordering::Relaxed));
            let identity = scene.texture.id();
            scene.begin_frame();
            assert!(!scene.resolved.load(Ordering::Relaxed));
            assert_eq!(scene.texture.id(), identity);
        } else {
            assert_eq!(resolves, 0);
            assert_eq!(
                scene.texture.usage(),
                TextureUsages::RENDER_ATTACHMENT
                    | TextureUsages::COPY_SRC
                    | TextureUsages::COPY_DST
            );
        }
        assert!(scene.matches(size(), format, samples));
        assert!(!scene.matches(size(), format, if samples == 1 { 4 } else { 1 }));
        assert!(!scene.matches(size(), TextureFormat::Rgba16Float, samples));
        assert!(!scene.matches(Extent3d { width: 4, ..size() }, format, samples));
    }
}

/// Uses different opaque sample colours and a hand covering one sample to expose flattening.
fn pipeline(
    device: &RenderDevice,
    shader: &wgpu::ShaderModule,
    format: TextureFormat,
    samples: u32,
    fragment: &str,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    device
        .wgpu_device()
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shared scene coverage fixture"),
            layout: None,
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some(fragment),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            multiview_mask: None,
            cache: None,
        })
}

/// Reads the first resolved texel after all production-format attachment transitions.
fn read_pixel(
    device: &RenderDevice,
    queue: &wgpu::Queue,
    mut context: wgpu::CommandEncoder,
    texture: &Texture,
) -> [u8; 4] {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("shared scene coverage readback"),
        size: 512,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    context.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(2),
            },
        },
        size(),
    );
    queue.submit([context.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    buffer
        .slice(..)
        .get_mapped_range()
        .expect("readback buffer is mapped")[..4]
        .try_into()
        .unwrap()
}

/// Deliberately flattens the opaque samples so the differential fixture can detect lost coverage.
fn reconstruct_coverage(
    device: &RenderDevice,
    context: &mut wgpu::CommandEncoder,
    scene: &SceneTarget,
) {
    let format = TextureFormat::Rgba8UnormSrgb;
    let resolved = device.create_texture(&TextureDescriptor {
        label: Some("coverage reconstruction control"),
        size: size(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let view = resolved.create_view(&default());
    {
        let attachments = [Some(scene.resolve_attachment(&view, StoreOp::Store))];
        context.begin_render_pass(&RenderPassDescriptor {
            label: Some("coverage reconstruction control resolve"),
            color_attachments: &attachments,
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }
    let gpu = device.wgpu_device();
    let shader = gpu.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("coverage reconstruction control"),
        source: wgpu::ShaderSource::Wgsl(
            r#"
@group(0) @binding(0) var source: texture_2d<f32>;
@vertex fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(vec2f(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - vec2f(1.0), 0.0, 1.0);
}
@fragment fn copy(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return textureLoad(source, vec2i(position.xy), 0);
}
"#
            .into(),
        ),
    });
    let pipeline = pipeline(
        device,
        &shader,
        format,
        scene.texture.sample_count(),
        "copy",
        None,
    );
    let binding = gpu.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("coverage reconstruction control"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&view),
        }],
    });
    let attachments = [Some(scene.attachment(false, LoadOp::Load, None))];
    let mut pass = context.begin_render_pass(&RenderPassDescriptor {
        label: Some("coverage reconstruction control draw"),
        color_attachments: &attachments,
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&pipeline);
    pass.set_bind_group(0, &binding, &[]);
    pass.draw(0..3, 0..1);
}

/// Renders the same geometry with optional resolved-colour reconstruction as a differential control.
fn coverage_pixel(
    device: &RenderDevice,
    queue: &wgpu::Queue,
    samples: u32,
    reconstruct: bool,
) -> [u8; 4] {
    let format = TextureFormat::Rgba8UnormSrgb;
    let shader = device
        .wgpu_device()
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shared scene coverage fixture"),
            source: wgpu::ShaderSource::Wgsl(
                r#"
@vertex fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(vec2f(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - vec2f(1.0), 0.0, 1.0);
}
@fragment fn opaque(@builtin(sample_index) sample: u32) -> @location(0) vec4f {
    return select(vec4f(1.0, 0.0, 0.0, 1.0), vec4f(0.0, 0.0, 1.0, 1.0), sample == 0u);
}
@fragment fn transparent() -> @location(0) vec4f { return vec4f(0.0, 1.0, 0.0, 0.5); }
struct Hand { @location(0) colour: vec4f, @builtin(sample_mask) coverage: u32 }
@fragment fn hand() -> Hand { return Hand(vec4f(1.0), 1u); }
"#
                .into(),
            ),
        });
    let scene = SceneTarget::new(device, size(), format, samples).unwrap();
    let resolved = SceneTarget::new(device, size(), format, 1).unwrap();
    let opaque = pipeline(device, &shader, format, samples, "opaque", None);
    let transparent = pipeline(
        device,
        &shader,
        format.remove_srgb_suffix(),
        samples,
        "transparent",
        Some(wgpu::BlendState::ALPHA_BLENDING),
    );
    let hand = pipeline(device, &shader, format, samples, "hand", None);
    let mut context = device.create_command_encoder(&Default::default());
    for (index, (encoded, pipeline)) in [(false, &opaque), (true, &transparent), (false, &hand)]
        .into_iter()
        .enumerate()
    {
        if reconstruct && index == 1 && samples > 1 {
            reconstruct_coverage(device, &mut context, &scene);
        }
        let attachments = [Some(scene.attachment(encoded, LoadOp::Load, None))];
        let mut pass = context.begin_render_pass(&RenderPassDescriptor {
            label: Some("shared scene fixture geometry"),
            color_attachments: &attachments,
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.draw(0..3, 0..1);
    }
    let output = if samples > 1 {
        let attachments = [Some(
            scene.resolve_attachment(resolved.color_view(false), StoreOp::Discard),
        )];
        context.begin_render_pass(&RenderPassDescriptor {
            label: Some("shared scene fixture final resolve"),
            color_attachments: &attachments,
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        &resolved.texture
    } else {
        &scene.texture
    };
    read_pixel(device, queue, context, output)
}

#[test]
fn encoded_transparency_and_hand_preserve_individual_opaque_samples() {
    let Some((device, queue, adapter)) = fixture() else {
        return;
    };
    for samples in [1, 2, 4, 8] {
        if !adapter
            .get_texture_format_features(TextureFormat::Rgba8UnormSrgb)
            .flags
            .sample_count_supported(samples)
        {
            eprintln!("missing fixture: shared scene {samples}x MSAA format support");
            continue;
        }
        let pixel = coverage_pixel(&device, &queue, samples, false);
        if samples == 1 {
            assert_eq!(pixel, [255; 4]);
        } else {
            assert!(
                pixel[0].abs_diff(pixel[1]) <= 1,
                "sample coverage was flattened at {samples}x: {pixel:?}"
            );
            assert!(
                pixel[0] > pixel[2] && pixel[2] > 0,
                "hand coverage must affect exactly one sample: {pixel:?}"
            );
            assert_eq!(pixel[3], 255);
        }
    }
}

#[test]
fn coverage_fixture_detects_resolved_colour_reconstruction() {
    let Some((device, queue, adapter)) = fixture() else {
        return;
    };
    for samples in [2, 4, 8] {
        if !adapter
            .get_texture_format_features(TextureFormat::Rgba8UnormSrgb)
            .flags
            .sample_count_supported(samples)
        {
            eprintln!("missing fixture: reconstructed scene {samples}x MSAA format support");
            continue;
        }
        let pixel = coverage_pixel(&device, &queue, samples, true);
        assert!(
            pixel[0] + 1 < pixel[1],
            "fixture must distinguish flattened opaque samples: {pixel:?}"
        );
    }
}

#[test]
fn an_unprepared_view_submits_no_scene_work_after_repeated_installation() {
    let mut world = crate::render_test_support::empty_render_world();
    install_graph(&mut world);
    install_graph(&mut world);
    crate::render_test_support::assert_empty_render(&mut world);
}

/// As [`view_fixture`] in a world without a render adapter.
fn msaa_view_fixture() -> (World, Entity, Schedule) {
    let (world, view, schedule, _) = view_fixture();
    (world, view, schedule)
}

/// A noop-device MSAA camera with Bevy's view targets and the scene attachment systems, and the
/// adapter for tests that need its capabilities.
pub(super) fn view_fixture() -> (World, Entity, Schedule, RenderAdapter) {
    use bevy::{
        camera::{
            CameraOutputMode, ClearColorConfig, MsaaWriteback, NormalizedRenderTarget, RenderTarget,
        },
        render::{
            camera::ExtractedCamera,
            texture::{OutputColorAttachment, TextureCache},
            view::{
                ExtractedView, RetainedViewEntity, ViewTargetAttachments, prepare_view_targets,
            },
        },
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
    let adapter = bevy::tasks::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (device, queue) =
        bevy::tasks::block_on(adapter.request_device(&Default::default())).unwrap();
    let device = RenderDevice::from(device);
    let mut owned = World::new();
    let world = &mut owned;
    world.insert_resource(device.clone());
    world.insert_resource(bevy::render::renderer::RenderQueue::new(queue));
    let output = device.create_texture(&TextureDescriptor {
        label: Some("scene sample ownership output"),
        size: size(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Bgra8UnormSrgb,
        usage: TextureUsages::RENDER_ATTACHMENT,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let target: NormalizedRenderTarget =
        RenderTarget::Window(bevy::window::WindowRef::Entity(Entity::PLACEHOLDER))
            .normalize(None)
            .unwrap();
    let mut attachments = ViewTargetAttachments::default();
    attachments.insert(
        target.clone(),
        OutputColorAttachment::new(output.create_view(&Default::default()), output.format()),
    );
    world.insert_resource(attachments);
    world.insert_resource(TextureCache::default());
    world.insert_resource(ClearColor::default());
    world.init_resource::<WithheldSamples>();
    world.init_resource::<MultisampleFallback>();
    world.init_resource::<CameraMainPassTextureFormats>();
    let view = world
        .spawn((
            Camera3d::default(),
            ExtractedCamera {
                target: Some(target),
                physical_viewport_size: Some(UVec2::new(size().width, size().height)),
                physical_target_size: Some(UVec2::new(size().width, size().height)),
                viewport: None,
                schedule: Core3d.intern(),
                order: 0,
                output_mode: CameraOutputMode::default(),
                msaa_writeback: MsaaWriteback::default(),
                clear_color: ClearColorConfig::default(),
                sorted_camera_index_for_target: 0,
                exposure: 1.0,
                hdr: false,
                tonemap_in_shader: false,
            },
            ExtractedView {
                retained_view_entity: RetainedViewEntity::new(Entity::PLACEHOLDER.into(), None, 1),
                clip_from_view: Mat4::IDENTITY,
                world_from_view: GlobalTransform::default(),
                clip_from_world: None,
                target_format: output.format(),
                viewport: UVec4::new(0, 0, size().width, size().height),
                color_grading: Default::default(),
                invert_culling: false,
            },
            CameraMainTextureUsages::default(),
            Msaa::Sample4,
        ))
        .id();
    let mut schedule = Render::base_schedule();
    schedule.add_systems((
        prepare_scene_formats
            .in_set(RenderSystems::PrepareViews)
            .before(withhold_view_samples)
            .before(prepare_view_targets),
        prepare_view_targets.in_set(RenderSystems::PrepareViews),
        render_systems(),
    ));
    (owned, view, schedule, RenderAdapter::new(adapter))
}

/// Only HDR targets can run a separate tonemapping pass.
#[test]
fn scene_format_changes_keep_the_tonemapping_path_compatible() {
    use bevy::render::view::Tonemapping;
    let (mut world, view, mut schedule) = msaa_view_fixture();
    for (hdr, method, in_shader) in [
        (false, Tonemapping::Linear, true),
        (true, Tonemapping::Linear, false),
        (false, Tonemapping::None, false),
    ] {
        world.get_mut::<ExtractedCamera>(view).unwrap().hdr = hdr;
        world.entity_mut(view).insert(method);
        schedule.run(&mut world);
        assert_eq!(
            world
                .get::<ExtractedCamera>(view)
                .unwrap()
                .tonemap_in_shader,
            in_shader
        );
    }
}

/// Deferred acquisition still publishes the current window's negotiated channel order.
#[test]
fn native_sdr_scenes_follow_their_window_format() {
    use bevy::render::view::window::ExtractedWindow;
    use render_scene::{SCENE_BGRA_FORMAT, SCENE_COLOR_FORMAT, SCENE_HDR_FORMAT};

    let (mut world, view, mut schedule) = msaa_view_fixture();
    crate::swap_chain::tests::surface::open_window(
        &mut world,
        Entity::PLACEHOLDER,
        [32, 32],
        || {},
    );
    let mut windows = world.query::<&mut ExtractedWindow>();
    for backend in [wgpu::Backend::Vulkan, wgpu::Backend::Dx12] {
        world.insert_resource(BgraSceneSamples {
            backend,
            flags: wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4,
        });
        for (format, hdr, expected) in [
            (SCENE_BGRA_FORMAT, false, SCENE_BGRA_FORMAT),
            (SCENE_BGRA_FORMAT, true, SCENE_HDR_FORMAT),
            (SCENE_COLOR_FORMAT, false, SCENE_COLOR_FORMAT),
        ] {
            windows
                .single_mut(&mut world)
                .unwrap()
                .swap_chain_texture_view_format = Some(format);
            world.get_mut::<ExtractedCamera>(view).unwrap().hdr = hdr;
            schedule.run(&mut world);
            assert_eq!(world.get::<SceneTarget>(view).unwrap().format(), expected);
            assert_eq!(
                world.get::<ViewTarget>(view).unwrap().main_texture_format(),
                expected
            );
        }
    }
}

#[test]
fn metal_sdr_windows_keep_bgra_across_fifo_and_mailbox_switches() {
    use bevy::render::{texture::OutputColorAttachment, view::ViewTargetAttachments};
    use render_scene::{SCENE_BGRA_FORMAT, SCENE_COLOR_FORMAT, SCENE_HDR_FORMAT};

    let (mut world, view, mut schedule) = msaa_view_fixture();
    let window = world
        .get::<ExtractedCamera>(view)
        .unwrap()
        .target
        .clone()
        .unwrap();
    let fifo = world.resource::<ViewTargetAttachments>()[&window].clone();
    let pool = SceneTarget::new(world.resource(), size(), SCENE_BGRA_FORMAT, 1).unwrap();
    let mailbox = OutputColorAttachment::new(pool.linear, SCENE_BGRA_FORMAT);
    world.insert_resource(BgraSceneSamples {
        backend: wgpu::Backend::Metal,
        flags: wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4,
    });
    let mut check = |output: &OutputColorAttachment, msaa: Msaa, hdr, format: TextureFormat| {
        world
            .resource_mut::<ViewTargetAttachments>()
            .insert(window.clone(), output.clone());
        world.get_mut::<ExtractedCamera>(view).unwrap().hdr = hdr;
        world.entity_mut(view).insert(msaa);
        schedule.run(&mut world);
        let scene = world.get::<SceneTarget>(view).unwrap();
        let target = world.get::<ViewTarget>(view).unwrap();
        assert_eq!(
            world.get::<ExtractedView>(view).unwrap().target_format,
            format
        );
        assert_eq!(
            world.resource::<CameraMainPassTextureFormats>().get(&view),
            Some(&format)
        );
        assert_eq!(target.main_texture().format(), format);
        assert_eq!(target.main_texture_other().format(), format);
        assert_eq!(scene.format(), format);
        assert_eq!(scene.texture.format(), format.remove_srgb_suffix());
        let texture = target.out_texture().unwrap().texture();
        let paired = frame::output_pair(
            scene.format(),
            texture.format(),
            target.out_texture_view_format(),
            texture.usage(),
        );
        (scene.texture.id(), paired)
    };
    for msaa in [Msaa::Off, Msaa::Sample4] {
        let (scene, paired) = check(&fifo, msaa, false, SCENE_BGRA_FORMAT);
        assert!(!paired);
        assert_eq!(
            check(&mailbox, msaa, false, SCENE_BGRA_FORMAT),
            (scene, true)
        );
        assert_eq!(check(&fifo, msaa, false, SCENE_BGRA_FORMAT), (scene, false));
    }
    assert!(!check(&mailbox, Msaa::Sample4, true, SCENE_HDR_FORMAT).1);
    assert!(!check(&fifo, Msaa::Sample4, false, SCENE_BGRA_FORMAT).1);

    world.resource_mut::<BgraSceneSamples>().flags = wgpu::TextureFormatFeatureFlags::empty();
    schedule.run(&mut world);
    assert_eq!(
        world.get::<SceneTarget>(view).unwrap().format(),
        SCENE_COLOR_FORMAT
    );
}

/// An MSAA view keeps exactly one multisampled colour texture: the shared scene attachment.
#[test]
fn msaa_view_allocates_one_multisampled_colour_target() {
    use bevy::render::{camera::ExtractedCamera, view::ViewTarget};
    let (mut owned, view, mut schedule) = msaa_view_fixture();
    let world = &mut owned;
    schedule.run(world);
    let view = world.entity(view);
    assert_eq!(
        view.get::<ViewTarget>().unwrap().main_texture_format(),
        render_scene::SCENE_COLOR_FORMAT
    );
    assert_eq!(
        world
            .resource::<CameraMainPassTextureFormats>()
            .get(&view.id()),
        Some(&render_scene::SCENE_COLOR_FORMAT)
    );
    assert_eq!(view.get::<Msaa>(), Some(&Msaa::Sample4));
    assert!(
        view.get::<ViewTarget>()
            .unwrap()
            .sampled_main_texture()
            .is_none()
    );
    assert_eq!(view.get::<SceneTarget>().unwrap().texture.sample_count(), 4);
    let owner = view.id();
    world.init_resource::<crate::ui_render::composite::UiLayerStore>();
    schedule.add_systems(
        crate::ui_render::composite::prepare_ui_layers.in_set(RenderSystems::PrepareResources),
    );
    for [width, height] in [[352, 184], [254, 124], [1, 1]] {
        {
            let mut entity = world.entity_mut(owner);
            let mut camera = entity.get_mut::<ExtractedCamera>().unwrap();
            camera.physical_target_size = Some(UVec2::new(width, height));
            camera.physical_viewport_size = Some(UVec2::new(width, height));
        }
        schedule.run(world);
        let layer = world
            .entity(owner)
            .get::<crate::ui_render::composite::UiLayerTexture>()
            .unwrap();
        assert_eq!(
            [layer.texture.width(), layer.texture.height()],
            [width, height]
        );
        assert_eq!(
            world
                .entity(owner)
                .get::<SceneTarget>()
                .unwrap()
                .texture
                .size(),
            layer.texture.size()
        );
    }
    world.get_mut::<ExtractedCamera>(owner).unwrap().hdr = true;
    schedule.run(world);
    assert_eq!(
        world
            .get::<ViewTarget>(owner)
            .unwrap()
            .main_texture_format(),
        render_scene::SCENE_HDR_FORMAT
    );
}

/// Running out of memory for multisampled scene colour must not quit: the view skips its world
/// passes for that frame, renders single-sampled after, and retries MSAA on a resize.
#[test]
fn scene_colour_out_of_memory_falls_back_to_single_sample_until_resize() {
    use bevy::{ecs::schedule::SingleThreadedExecutor, render::camera::ExtractedCamera};
    let (mut owned, view, mut schedule) = msaa_view_fixture();
    schedule.set_executor(SingleThreadedExecutor::new());
    let world = &mut owned;
    {
        let _failure = crate::gpu_allocation::inject(|label, _| label == "shared main-pass colour");
        schedule.run(world);
    }
    assert!(world.get::<SceneTarget>(view).is_none());
    assert!(world.get::<SceneTargetUnavailable>(view).is_some());

    schedule.run(world);
    assert_eq!(world.get::<Msaa>(view), Some(&Msaa::Off));
    assert_eq!(
        world
            .get::<SceneTarget>(view)
            .unwrap()
            .texture
            .sample_count(),
        1
    );
    assert!(world.get::<SceneTargetUnavailable>(view).is_none());

    // Extraction restores the requested samples each frame; a new extent retries them.
    *world.get_mut::<Msaa>(view).unwrap() = Msaa::Sample4;
    world
        .get_mut::<ExtractedCamera>(view)
        .unwrap()
        .physical_target_size = Some(UVec2::new(3, 3));
    schedule.run(world);
    assert_eq!(
        world
            .get::<SceneTarget>(view)
            .unwrap()
            .texture
            .sample_count(),
        4
    );
}

/// A single-sample failure backs off instead of retrying every frame, then recovers.
#[test]
fn failed_scene_colour_backs_off_then_recovers() {
    use bevy::ecs::schedule::SingleThreadedExecutor;
    let (mut owned, view, mut schedule) = msaa_view_fixture();
    schedule.set_executor(SingleThreadedExecutor::new());
    let world = &mut owned;
    *world.get_mut::<Msaa>(view).unwrap() = Msaa::Off;
    let attempts = std::rc::Rc::new(std::cell::Cell::new(0));
    let failure = crate::gpu_allocation::inject({
        let attempts = attempts.clone();
        move |label, _| {
            let scene = label == "shared main-pass colour";
            attempts.set(attempts.get() + usize::from(scene));
            scene
        }
    });
    for _ in 0..3 {
        *world.get_mut::<Msaa>(view).unwrap() = Msaa::Off;
        schedule.run(world);
    }
    assert_eq!(attempts.get(), 1);
    assert!(world.get::<SceneTarget>(view).is_none());
    drop(failure);
    for _ in 0..8 {
        *world.get_mut::<Msaa>(view).unwrap() = Msaa::Off;
        schedule.run(world);
    }
    assert!(world.get::<SceneTarget>(view).is_some());
    assert!(world.get::<SceneTargetUnavailable>(view).is_none());
}

/// Applies a reduced size after extraction has republished native camera dimensions.
fn reduce_fallback_test_camera(mut views: Query<&mut ExtractedCamera>) {
    for mut camera in &mut views {
        camera.physical_target_size = camera.physical_target_size.map(|size| size / 2);
        camera.physical_viewport_size = camera.physical_target_size;
    }
}

#[test]
fn scaled_allocation_failure_keeps_msaa_disabled_until_the_scaled_size_changes() {
    let (mut owned, view, mut schedule) = msaa_view_fixture();
    let world = &mut owned;
    let native = UVec2::new(80, 60);
    let scaled = native / 2;
    world
        .resource_mut::<MultisampleFallback>()
        .0
        .insert(view, scaled);
    schedule.add_systems(
        reduce_fallback_test_camera
            .in_set(RenderSystems::CreateViews)
            .in_set(crate::render_scale::RenderScaleSystems),
    );
    for _ in 0..3 {
        world
            .get_mut::<ExtractedCamera>(view)
            .unwrap()
            .physical_target_size = Some(native);
        *world.get_mut::<Msaa>(view).unwrap() = Msaa::Sample4;
        schedule.run(world);
        assert_eq!(world.get::<Msaa>(view), Some(&Msaa::Off));
        assert_eq!(
            world.resource::<MultisampleFallback>().0.get(&view),
            Some(&scaled)
        );
    }
    world
        .get_mut::<ExtractedCamera>(view)
        .unwrap()
        .physical_target_size = Some(native * 2);
    *world.get_mut::<Msaa>(view).unwrap() = Msaa::Sample4;
    schedule.run(world);
    assert_eq!(world.get::<Msaa>(view), Some(&Msaa::Sample4));
    assert!(
        !world
            .resource::<MultisampleFallback>()
            .0
            .contains_key(&view)
    );
}

#[test]
fn retained_passes_refuse_fallback_colour_while_the_msaa_scene_is_unavailable() {
    let (mut world, view, mut schedule) = msaa_view_fixture();
    schedule.run(&mut world);
    assert_eq!(
        world
            .get::<SceneTarget>(view)
            .unwrap()
            .texture
            .sample_count(),
        4
    );
    for encoded in [false, true] {
        let target = world.get::<ViewTarget>(view).unwrap();
        let attachment = retained_color_attachment(&world, view, target, encoded).unwrap();
        assert!(std::ptr::eq(
            attachment.view,
            &**world.get::<SceneTarget>(view).unwrap().color_view(encoded)
        ));
    }
    world
        .entity_mut(view)
        .remove::<SceneTarget>()
        .insert(SceneTargetUnavailable);
    for encoded in [false, true] {
        assert!(
            retained_color_attachment(
                &world,
                view,
                world.get::<ViewTarget>(view).unwrap(),
                encoded
            )
            .is_none()
        );
    }
    world.entity_mut(view).remove::<SceneTargetUnavailable>();
    let target = world.get::<ViewTarget>(view).unwrap();
    let attachment = retained_color_attachment(&world, view, target, false).unwrap();
    assert!(std::ptr::eq(
        attachment.view,
        target.get_color_attachment().view
    ));
}

/// The final resolve waits only for views whose every pass after the scene finish can ask for it.
#[test]
fn only_plain_sdr_views_with_a_resolve_table_and_ui_output_resolve_lazily() {
    use bevy::prelude::World;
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
    let adapter = bevy::tasks::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (device, _) = bevy::tasks::block_on(adapter.request_device(&Default::default())).unwrap();
    let table = device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            texture_binding_view_dimension: None,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let mut world = World::new();
    let plain = world.spawn(crate::render_test_support::camera(false)).id();
    assert!(
        !super::nodes::resolves_lazily(&world, plain),
        "no table yet"
    );
    world.insert_resource(super::resolve_lut::ResolveLut(vec![table.into()]));
    assert!(
        !super::nodes::resolves_lazily(&world, plain),
        "no UI output pass"
    );
    world.insert_resource(crate::ui_render::composite::output::UiPresentInstalled);
    assert!(super::nodes::resolves_lazily(&world, plain));
    let reserved = world
        .spawn((
            crate::render_test_support::camera(false),
            crate::render_scale::RenderScaleReserve(bevy::math::UVec2::ONE),
        ))
        .id();
    assert!(
        super::nodes::resolves_lazily(&world, reserved),
        "a warm UI target must not cost a full-size view its lazy resolve"
    );
    let hdr = world.spawn(crate::render_test_support::camera(true)).id();
    let fxaa = world
        .spawn((
            crate::render_test_support::camera(false),
            bevy::anti_alias::fxaa::Fxaa::default(),
        ))
        .id();
    let pack = world
        .spawn((
            crate::render_test_support::camera(false),
            render_scene::shaderpack::ShaderPackRendering,
        ))
        .id();
    let scaled = world
        .spawn((
            crate::render_test_support::camera(false),
            crate::render_scale::RenderScaleOutput(bevy::math::UVec2::ONE),
        ))
        .id();
    for view in [hdr, fxaa, pack, scaled] {
        assert!(!super::nodes::resolves_lazily(&world, view));
    }
}
