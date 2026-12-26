use super::*;
use crate::gpu_snapshot::{Draw, Gpu, SNAPSHOT_SIDE};
use bevy::ecs::system::RunSystemOnce;

/// Equal samples must decode like the table diagonal, even under translucent UI.
#[test]
fn equal_samples_use_the_linear_view_and_empty_tiles_ignore_the_layer() {
    let feature = wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
    let Some((gpu, adapter)) = Gpu::for_fixture_with_adapter(
        "tiled two-sample composite",
        feature,
        wgpu::Limits::default(),
    ) else {
        return;
    };
    let srgb = TextureFormat::Rgba8UnormSrgb;
    if !gpu.device.features().contains(feature)
        || ![UI_LAYER_FORMAT, srgb].into_iter().all(|format| {
            let flags = adapter.get_texture_format_features(format).flags;
            flags.sample_count_supported(2)
                && flags.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE)
        })
    {
        eprintln!("missing fixture: two-sample HUD resolve");
        return;
    }
    let device = RenderDevice::from(gpu.device.clone());
    let table = crate::scene_target::resolve_lut::table(&device, &gpu.queue, srgb).unwrap();
    let texture = |sample_count| {
        gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: Extent3d {
                width: SNAPSHOT_SIDE,
                height: SNAPSHOT_SIDE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count,
            dimension: TextureDimension::D2,
            format: UI_LAYER_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            texture_binding_view_dimension: None,
            view_formats: &[srgb],
        })
    };
    let samples = texture(2);
    let raw = samples.create_view(&default());
    let linear = samples.create_view(&TextureViewDescriptor {
        format: Some(srgb),
        ..default()
    });
    let empty = texture(1).create_view(&default());
    let mut encoder = gpu.device.create_command_encoder(&default());
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &raw,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: LoadOp::Clear(wgpu::Color {
                    r: 0.125,
                    g: 0.5,
                    b: 0.875,
                    a: 0.25,
                }),
                store: StoreOp::Store,
            },
        })],
        ..default()
    });
    gpu.queue.submit([encoder.finish()]);
    for (tiles, reference_ui) in [(UiTiles::EMPTY, &empty), (UiTiles::FULL, &table)] {
        let uniform = gpu.words(bytemuck::cast_slice(tiles.bytes()), BufferUsages::UNIFORM);
        let draw = |fragment, bindings: &[_]| {
            gpu.render_srgb(
                include_str!("../../ui_composite.wgsl"),
                "composite_vertex",
                &[Draw {
                    fragment,
                    vertices: 0..3,
                    bindings,
                    blend: None,
                    write_depth: false,
                }],
            )
        };
        let reference = draw(
            "fused_composite_fragment",
            &BindGroupEntries::with_indices(((0, reference_ui), (3, &raw), (4, &table))),
        );
        // The table supplies nonzero UI even where the mask promises an empty tile.
        let tiled = draw(
            "tiled_fused_composite_fragment",
            &BindGroupEntries::with_indices((
                (0, &table),
                (3, &raw),
                (4, &table),
                (TILE_BINDING, uniform.as_entire_binding()),
                (6, &linear),
            )),
        );
        assert!(reference == tiled);
    }
}

/// An empty bind group from a headless device, or `None` without an adapter.
fn empty_group() -> Option<BindGroup> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = match bevy::tasks::block_on(instance.request_adapter(&Default::default())) {
        Ok(adapter) => adapter,
        Err(wgpu::RequestAdapterError::NotFound { .. }) => {
            eprintln!("missing fixture: headless GPU for fused composite binding tests");
            return None;
        }
        Err(error) => panic!("fused composite adapter: {error}"),
    };
    let (device, _) = bevy::tasks::block_on(adapter.request_device(&Default::default()))
        .expect("fused composite device");
    let device = RenderDevice::from(device);
    let layout = device.create_bind_group_layout(None, &[]);
    Some(device.create_bind_group(None, &layout, &[]))
}

#[test]
fn a_view_that_stops_fusing_releases_its_retired_targets() {
    let Some(group) = empty_group() else {
        return;
    };
    let mut world = World::new();
    world.init_resource::<FusedComposite>();
    let (drawn, idle) = (world.spawn_empty().id(), world.spawn_empty().id());
    {
        let fused = world.resource::<FusedComposite>();
        let mut bindings = fused.bindings.lock().unwrap();
        for view in [drawn, idle] {
            bindings.insert(
                view,
                FusedBinding {
                    targets: [TextureViewId::new(), TextureViewId::new()],
                    group: group.clone(),
                    used: true,
                },
            );
        }
    }
    world.run_system_once(retire_unused_bindings).unwrap();
    world
        .resource::<FusedComposite>()
        .bindings
        .lock()
        .unwrap()
        .get_mut(&drawn)
        .unwrap()
        .used = true;
    world.run_system_once(retire_unused_bindings).unwrap();
    let fused = world.resource::<FusedComposite>();
    let bindings = fused.bindings.lock().unwrap();
    assert!(
        bindings.contains_key(&drawn),
        "a binding drawn every frame stays cached"
    );
    assert!(
        !bindings.contains_key(&idle),
        "a binding no frame drew must release its layer and scene targets"
    );
}
