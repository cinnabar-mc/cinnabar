use super::*;
use render_model::{UI_BLEND_ALPHA, UiScissor};

#[test]
fn only_inverts_before_the_alpha_layer_can_draw_in_place() {
    let batch = |blend| UiRenderBatch::new(0, UiScissor::new(0, 0, 64, 64), 0, 6, blend);
    let invert = || batch(UI_BLEND_INVERT);
    let alpha = || batch(UI_BLEND_ALPHA);
    assert_eq!(screen_layer(&[]), Some(false));
    assert_eq!(screen_layer(&[invert()]), Some(false));
    assert_eq!(screen_layer(&[invert(), alpha(), alpha()]), Some(true));
    assert_eq!(screen_layer(&[alpha(), invert()]), None);
    let mut world = alpha();
    world.world_projection = 1;
    assert_eq!(screen_layer(&[world, invert()]), Some(false));
    let usage = BatchUse::new(&[world, alpha()]);
    assert!(usage.projected && !usage.needs_depth);
    world.depth_test = 1;
    assert!(BatchUse::new(&[world]).needs_depth);
    world.depth_test = 0;
    world.depth_write = 1;
    assert!(BatchUse::new(&[world]).needs_depth);
    for blend in [
        render_model::UI_BLEND_BACKDROP,
        render_model::UI_BLEND_FILTER,
    ] {
        assert_eq!(screen_layer(&[batch(blend)]), None);
    }
}

#[test]
fn seven_of_twenty_occupied_tiles_is_the_sparse_limit() {
    let mut tiles = UiTiles::EMPTY;
    tiles.mark(UiScissor::new(0, 0, 7 * 64, 64));
    assert_eq!(tiles.sparse_spans([640, 128]), Some(vec![[0, 7, 0, 0]]));
    assert_eq!(
        tiles.direct_spans([640, 128]),
        tiles.sparse_spans([640, 128])
    );
    tiles.mark(UiScissor::new(0, 64, 1, 1));
    assert_eq!(tiles.sparse_spans([640, 128]), None);
    assert_eq!(
        tiles.direct_spans([640, 128]).unwrap(),
        [[0, 10, 0, 0], [0, 10, 1, 0]]
    );
}

#[test]
fn adjacent_tiles_across_the_word_boundary_share_a_span_without_bridging_gaps() {
    let mut tiles = UiTiles::EMPTY;
    tiles.mark(UiScissor::new(31 * 64, 0, 3 * 64, 64));
    tiles.mark(UiScissor::new(63 * 64, 0, 1, 1));
    tiles.mark(UiScissor::new(0, 64, 4096, 1));
    assert_eq!(
        tiles.sparse_spans([4096, 256]).unwrap(),
        [[31, 34, 0, 0], [63, 64, 0, 0], [0, 64, 1, 0]]
    );
}

#[test]
fn zero_occupancy_skips_the_draw_only_for_supported_extents() {
    assert_eq!(UiTiles::EMPTY.sparse_spans([4096; 2]), Some(vec![]));
    for size in [[0, 1], [1, 0], [4097, 1], [1, 4097]] {
        assert_eq!(UiTiles::EMPTY.sparse_spans(size), None);
        assert_eq!(UiTiles::FULL.direct_spans(size), None);
    }
    assert_eq!(UiTiles::FULL.sparse_spans([4096; 2]), None);
}

/// A leading crosshair and full-screen vignette share the acquired image after compilation.
#[test]
fn dense_hud_queues_once_then_draws_one_span_per_row() {
    use crate::upload_staging::FrameUploads;
    use bevy::ecs::system::SystemState;

    let mut world = super::super::super::ordered_command_tests::binding_world();
    world.init_resource::<UiLayerStore>();
    world.init_resource::<UiCompositePipeline>();
    world.resource_mut::<PipelineCache>().set_shader(
        UI_COMPOSITE_SHADER_HANDLE.id(),
        crate::shader_safety::from_wgsl(
            include_str!("../../ui_composite.wgsl"),
            "ui_composite.wgsl",
        ),
    );
    let size = Extent3d {
        width: 1920,
        height: 1080,
        depth_or_array_layers: 1,
    };
    let spans = UiTiles::FULL
        .direct_spans([size.width, size.height])
        .unwrap();
    assert_eq!(spans, (0..17).map(|y| [0, 30, y, 0]).collect::<Vec<_>>());
    let device = world.resource::<RenderDevice>().clone();
    let mut retained = retained_layer(&device, size).unwrap();
    let mut uploads = SystemState::<FrameUploads>::new(&mut world);
    retained.upload_tiles(&UiTiles::FULL, &uploads.get(&world).unwrap(), None);
    let entity = world.spawn(frame_layer(&retained, true)).id();
    world
        .resource_mut::<UiLayerStore>()
        .views
        .insert(entity, vec![retained]);
    let format = render_scene::SCENE_COLOR_FORMAT;
    let texture = device.create_texture(&TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT,
        texture_binding_view_dimension: None,
        view_formats: &[format.remove_srgb_suffix()],
    });
    let view = texture.create_view(&default());
    let batch = |blend| UiRenderBatch::new(0, UiScissor::new(0, 0, 1920, 1080), 0, 6, blend);
    let reversed = BatchUse::new(&[batch(UI_BLEND_ALPHA), batch(UI_BLEND_INVERT)]);
    assert!(matches!(
        DirectOutput::try_prepare(&world, entity, &view, reversed),
        Err(Skip::UiScreenOrder)
    ));
    let ui = BatchUse::new(&[batch(UI_BLEND_INVERT), batch(UI_BLEND_ALPHA)]);
    assert!(matches!(
        DirectOutput::try_prepare(&world, entity, &view, ui),
        Err(Skip::UiPipelinePending)
    ));
    test_time::eventually("dense HUD pipeline", || {
        world.resource_mut::<PipelineCache>().process_queue();
        match DirectOutput::try_prepare(&world, entity, &view, ui) {
            Err(Skip::UiPipelinePending) => false,
            Err(reason) => panic!("dense HUD rejected: {reason:?}"),
            Ok(direct) => {
                assert_eq!(direct.encoded.texture(), view.texture());
                assert_eq!(direct.hud.unwrap().instances, spans.len() as u32);
                true
            }
        }
    });
}

#[test]
fn empty_hud_reuses_the_acquired_texture_without_a_pipeline() {
    for format in render_scene::SCENE_FORMATS
        .into_iter()
        .filter(TextureFormat::has_srgb_suffix)
    {
        let raw = format.remove_srgb_suffix();
        check_empty_hud(raw, format);
        check_empty_hud(format, raw);
    }
}

fn check_empty_hud(format: TextureFormat, alternate: TextureFormat) {
    let mut world = super::super::super::ordered_command_tests::binding_world();
    let device = world.resource::<RenderDevice>();
    let size = Extent3d {
        width: 128,
        height: 64,
        depth_or_array_layers: 1,
    };
    let retained = retained_layer(device, size).unwrap();
    let output = device.create_texture(&TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT,
        texture_binding_view_dimension: None,
        view_formats: &[alternate],
    });
    let view = output.create_view(&TextureViewDescriptor {
        format: Some(format.add_srgb_suffix()),
        ..default()
    });
    let entity = world.spawn(frame_layer(&retained, true)).id();
    let direct = DirectOutput::prepare(&world, entity, &view, BatchUse::current(&world)).unwrap();
    assert!(direct.hud.is_none());
    assert_eq!(direct.linear.id(), view.id());
    assert_eq!(direct.encoded.texture(), view.texture());
    world
        .entity_mut(entity)
        .insert(frame_layer(&retained, false));
    assert!(DirectOutput::prepare(&world, entity, &view, BatchUse::current(&world)).is_none());
}

/// The final one-pixel cell must blend once, with all unoccupied pixels left intact.
#[test]
fn occupied_tiles_blend_encoded_premultiplied_bytes_at_partial_edges() {
    let Some(gpu) = crate::gpu_snapshot::Gpu::for_fixture("occupied HUD tile blend") else {
        return;
    };
    for format in render_scene::SCENE_FORMATS
        .into_iter()
        .filter(TextureFormat::has_srgb_suffix)
    {
        for dense in [false, true] {
            check_occupied_tiles(&gpu, format.remove_srgb_suffix(), dense);
        }
    }
}

fn check_occupied_tiles(gpu: &crate::gpu_snapshot::Gpu, format: TextureFormat, dense: bool) {
    use wgpu::util::DeviceExt;
    let size = Extent3d {
        width: 193,
        height: 65,
        depth_or_array_layers: 1,
    };
    let texture = |mut color: [u8; 4], usage, format| {
        if format == TextureFormat::Bgra8Unorm {
            color.swap(0, 2);
        }

        gpu.device.create_texture_with_data(
            &gpu.queue,
            &TextureDescriptor {
                label: None,
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage,
                texture_binding_view_dimension: None,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &color.repeat((size.width * size.height) as usize),
        )
    };
    let background = [30, 60, 90, 150];
    let output = texture(
        background,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        format,
    );
    let raw = output.create_view(&default());
    let hud = texture(
        [40, 20, 90, 170],
        TextureUsages::TEXTURE_BINDING,
        UI_LAYER_FORMAT,
    );
    let layer = hud.create_view(&default());
    let mut tiles = UiTiles::EMPTY;
    tiles.mark(UiScissor::new(0, 0, 1, 1));
    tiles.mark(UiScissor::new(192, 64, 1, 1));
    if dense {
        tiles = UiTiles::FULL;
    }
    let spans = tiles.direct_spans([size.width, size.height]).unwrap();
    let instances = spans.len() as u32;
    let mut data = tiles.bytes().to_vec();
    data.extend_from_slice(bytemuck::cast_slice(&spans));
    let vertices = gpu
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &data,
            usage: BufferUsages::VERTEX | BufferUsages::UNIFORM,
        });
    let descriptor = tile_pipeline(BindGroupLayoutDescriptor::new("HUD", &[]), format);
    let fragment = descriptor.fragment.unwrap();
    let module = gpu
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(include_str!("../../ui_composite.wgsl").into()),
        });
    let pipeline = gpu
        .device
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: descriptor.vertex.entry_point.as_deref(),
                compilation_options: default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: descriptor.vertex.buffers[0].array_stride,
                    step_mode: descriptor.vertex.buffers[0].step_mode,
                    attributes: &descriptor.vertex.buffers[0].attributes,
                })],
            },
            primitive: descriptor.primitive,
            depth_stencil: None,
            multisample: default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: fragment.entry_point.as_deref(),
                compilation_options: default(),
                targets: &fragment.targets,
            }),
            multiview_mask: None,
            cache: None,
        });
    let binding = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&layer),
        }],
    });
    let mut encoder = gpu.device.create_command_encoder(&default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &raw,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Store,
                },
            })],
            ..default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &binding, &[]);
        pass.set_vertex_buffer(0, vertices.slice(size_of::<UiTiles>() as u64..));
        pass.draw(0..4, 0..instances);
    }
    gpu.queue.submit([encoder.finish()]);
    let pixels = crate::render_test_support::read_rgba8_layer(
        &RenderDevice::from(gpu.device.clone()),
        &RenderQueue::new(gpu.queue.clone()),
        &output,
        0,
    );
    for (index, &pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        let x = index as u32 % size.width;
        let y = index as u32 / size.width;
        let covered = dense || (x < 64 && y < 64) || (x == 192 && y == 64);
        let expected = if covered {
            [50, 40, 120, 220]
        } else {
            background
        };
        assert_eq!(pixel, expected, "at ({x}, {y})");
    }
}
