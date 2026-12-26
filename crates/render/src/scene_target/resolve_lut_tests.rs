use super::*;
use wgpu::util::DeviceExt;

const SIDE: u32 = 64;

/// Per-sample codes from a hash of pixel, sample and channel, covering every code pair over many
/// pixels, written through the UNORM view exactly as stored bytes.
const SCENE: &str = "
@vertex fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    return vec4(vec2(f32((index << 1u) & 2u), f32(index & 2u)) * 2.0 - 1.0, 0.0, 1.0);
}
fn hash(value: u32) -> u32 {
    var x = value * 747796405u + 2891336453u;
    x = ((x >> ((x >> 28u) + 4u)) ^ x) * 277803737u;
    return (x >> 22u) ^ x;
}
@fragment fn samples(@builtin(position) position: vec4<f32>, @builtin(sample_index) sample: u32)
    -> @location(0) vec4<f32> {
    let pixel = vec2<u32>(position.xy);
    let seed = (pixel.y * 64u + pixel.x) * 2u + sample;
    // Many pixels hold equal samples, as covered interiors do.
    let uniform_pixel = (hash(pixel.y * 64u + pixel.x) & 3u) == 0u;
    let key = select(seed, (pixel.y * 64u + pixel.x) * 2u, uniform_pixel);
    return vec4<f32>(vec4<u32>(hash(key) & 255u, hash(key + 9u) & 255u, hash(key + 17u) & 255u, hash(key + 31u) & 255u)) / 255.0;
}";

/// Two-sample scene contents and the device's render-pass resolve of them.
struct Scene {
    samples: wgpu::Texture,
    resolved: wgpu::Texture,
}

fn scene(gpu: &wgpu::Device, queue: &wgpu::Queue, format: TextureFormat) -> Scene {
    let size = wgpu::Extent3d {
        width: SIDE,
        height: SIDE,
        depth_or_array_layers: 1,
    };
    let samples = gpu.create_texture(&wgpu::TextureDescriptor {
        label: Some("random two-sample scene"),
        size,
        mip_level_count: 1,
        sample_count: 2,
        dimension: wgpu::TextureDimension::D2,
        format: format.remove_srgb_suffix(),
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        texture_binding_view_dimension: None,
        view_formats: &[format],
    });
    let resolved = gpu.create_texture(&wgpu::TextureDescriptor {
        label: Some("resolved scene"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let module = gpu.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(SCENE.into()),
    });
    let pipeline = gpu.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState {
            count: 2,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("samples"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: format.remove_srgb_suffix(),
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let encoded = samples.create_view(&Default::default());
    let linear = samples.create_view(&wgpu::TextureViewDescriptor {
        format: Some(format),
        ..Default::default()
    });
    let resolved_view = resolved.create_view(&Default::default());
    let mut encoder = gpu.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &encoded,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations::default(),
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.draw(0..3, 0..1);
    }
    // The scene's end-of-frame resolve, as `SceneTarget::finish` encodes it.
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &linear,
            depth_slice: None,
            resolve_target: Some(&resolved_view),
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    queue.submit([encoder.finish()]);
    Scene { samples, resolved }
}

/// Runs a production composite entry over `ui` into an sRGB target, binding `scene` as either
/// the resolved texture or the samples with the table.
fn composite(
    gpu: &wgpu::Device,
    queue: &wgpu::Queue,
    format: TextureFormat,
    entry: &str,
    ui: &wgpu::TextureView,
    scene: &[(u32, &wgpu::TextureView)],
) -> wgpu::Texture {
    let module = gpu.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("production UI composite"),
        source: wgpu::ShaderSource::Wgsl(include_str!("../ui_composite.wgsl").into()),
    });
    let pipeline = gpu.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("composite_vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let mut entries = vec![wgpu::BindGroupEntry {
        binding: 0,
        resource: wgpu::BindingResource::TextureView(ui),
    }];
    entries.extend(scene.iter().map(|(binding, view)| wgpu::BindGroupEntry {
        binding: *binding,
        resource: wgpu::BindingResource::TextureView(view),
    }));
    let group = gpu.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    let output = gpu.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: SIDE,
            height: SIDE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let view = output.create_view(&Default::default());
    let mut encoder = gpu.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations::default(),
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
    queue.submit([encoder.finish()]);
    output
}

/// A GPU fixture that can build the resolve table, or `None` after naming what is missing.
fn two_sample_fixture(name: &str, format: TextureFormat) -> Option<crate::gpu_snapshot::Gpu> {
    let (fixture, adapter) = crate::gpu_snapshot::Gpu::for_fixture_with_adapter(
        name,
        wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES,
        wgpu::Limits::default(),
    )?;
    if !fixture
        .device
        .features()
        .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
        || !resolve_flags(&adapter, format).sample_count_supported(2)
    {
        eprintln!("missing fixture: two-sample {format:?} render targets for the resolve table");
        return None;
    }
    Some(fixture)
}

#[test]
fn fused_composite_matches_resolving_then_compositing() {
    for format in render_scene::SCENE_FORMATS
        .into_iter()
        .filter(TextureFormat::has_srgb_suffix)
    {
        compare_resolve(format);
    }
}

/// Compares the real fixed-function resolve with the table for one channel layout.
fn compare_resolve(format: TextureFormat) {
    let Some(fixture) = two_sample_fixture("tabulated two-sample resolve", format) else {
        return;
    };
    let (gpu, queue) = (&fixture.device, &fixture.queue);
    let table = table(&RenderDevice::from(gpu.clone()), queue, format)
        .expect("the resolve table allocates");
    let scene = scene(gpu, queue, format);
    let ui_pixels: Vec<u8> = (0..SIDE * SIDE)
        .flat_map(|pixel| match pixel % 3 {
            0 => [0, 0, 0, 0],
            1 => [30, 70, 110, 140],
            _ => [210, 20, 90, 255],
        })
        .collect();
    let ui = gpu
        .create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: SIDE,
                    height: SIDE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: crate::ui_render::composite::UI_LAYER_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                texture_binding_view_dimension: None,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &ui_pixels,
        )
        .create_view(&Default::default());
    let resolved = scene.resolved.create_view(&Default::default());
    let samples = scene.samples.create_view(&Default::default());
    let ordered = composite(
        gpu,
        queue,
        format,
        "composite_fragment",
        &ui,
        &[(1, &resolved)],
    );
    let fused = composite(
        gpu,
        queue,
        format,
        "fused_composite_fragment",
        &ui,
        &[(3, &samples), (4, &table)],
    );
    let device = bevy::render::renderer::RenderDevice::from(gpu.clone());
    let queue = bevy::render::renderer::RenderQueue::new(queue.clone());
    let read = |texture: &wgpu::Texture| {
        crate::render_test_support::read_rgba8_layer(&device, &queue, texture, 0)
    };
    let (ordered, fused) = (read(&ordered), read(&fused));
    let differing = ordered
        .chunks(4)
        .zip(fused.chunks(4))
        .filter(|(ordered, fused)| ordered != fused)
        .count();
    assert_eq!(differing, 0, "of {} pixels", SIDE * SIDE);
    // The scene differs between pixels, so equal outputs are not a constant.
    assert!(
        ordered
            .chunks(4)
            .collect::<std::collections::HashSet<_>>()
            .len()
            > 1000
    );
}

/// A world that builds the table on `fixture`'s device, with one view at `msaa`.
fn build_world(fixture: &crate::gpu_snapshot::Gpu, msaa: Msaa) -> (World, Entity) {
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(fixture.device.clone()));
    world.insert_resource(RenderQueue::new(fixture.queue.clone()));
    world.insert_resource(ResolveLutBuilder {
        pending: vec![(render_scene::SCENE_COLOR_FORMAT, Pending::default())],
    });
    let view = world.spawn(msaa).id();
    (world, view)
}

/// Executes worker scopes on the fixture thread for thread-local GPU fault injection.
fn advance(
    pending: &mut Pending,
    device: &RenderDevice,
    queue: &wgpu::Queue,
) -> Option<wgpu::TextureView> {
    let pool = bevy::tasks::TaskPoolBuilder::new().num_threads(0).build();
    pending.advance(device, queue, || {
        let device = device.clone();
        let task =
            pool.spawn_local(async move { prepare(&device, render_scene::SCENE_COLOR_FORMAT) });
        pool.with_local_executor(|executor| assert!(executor.try_tick()));
        task
    })
}

#[test]
fn a_two_sample_view_is_required_and_pending_work_keeps_the_plain_resolve() {
    use bevy::ecs::system::RunSystemOnce;
    let Some(fixture) =
        two_sample_fixture("pending resolve table", render_scene::SCENE_COLOR_FORMAT)
    else {
        return;
    };
    let (mut world, view) = build_world(&fixture, Msaa::Off);
    world.run_system_once(build).unwrap();
    assert!(
        world.resource::<ResolveLutBuilder>().pending[0]
            .1
            .task
            .is_none()
    );
    let pool = bevy::tasks::TaskPoolBuilder::new().num_threads(0).build();
    world.resource_mut::<ResolveLutBuilder>().pending[0].1.task =
        Some(pool.spawn_local(async { None }));
    world.entity_mut(view).insert(Msaa::Sample2);
    world.run_system_once(build).unwrap();
    assert!(!world.contains_resource::<ResolveLut>());
    assert!(
        world.resource::<ResolveLutBuilder>().pending[0]
            .1
            .task
            .is_some()
    );
    pool.with_local_executor(|executor| assert!(executor.try_tick()));
    world.run_system_once(build).unwrap();
    assert!(world.resource::<ResolveLutBuilder>().pending[0].1.wait > 0);
}

/// The table allocates nothing until a two-sample view needs it, and a build or submission
/// whose error scopes report a failure leaves it absent, which keeps the plain resolve; the
/// build then retries with backoff instead of failing the renderer. A failed build submits
/// nothing.
#[test]
fn the_table_waits_for_a_two_sample_view_and_survives_a_failed_build_or_submission() {
    use std::{cell::Cell, rc::Rc};
    let Some(fixture) = two_sample_fixture(
        "lazily built two-sample resolve table",
        render_scene::SCENE_COLOR_FORMAT,
    ) else {
        return;
    };
    for failing in [BUILD_LABEL, SUBMIT_LABEL] {
        let device = RenderDevice::from(fixture.device.clone());
        let mut pending = Pending::default();
        let attempts = Rc::new(Cell::new(0));
        let counted = attempts.clone();
        let _failure = crate::gpu_allocation::inject(move |label, _| {
            let fails = label == failing;
            counted.set(counted.get() + usize::from(fails));
            fails
        });
        SUBMITTED.set(0);
        assert!(advance(&mut pending, &device, &fixture.queue).is_none());
        assert_eq!(attempts.get(), 1);
        if failing == BUILD_LABEL {
            assert_eq!(SUBMITTED.get(), 0, "a failed build submits nothing");
        }
        for _ in 0..16 {
            assert!(advance(&mut pending, &device, &fixture.queue).is_none());
        }
        assert!(
            attempts.get() > 1,
            "the build retries after a failed {failing}"
        );
        assert!(pending.failures > 1);
    }
}

/// A real GPU error after any step of the build, from the textures through `finish`, is caught
/// by the build's error scopes instead of the uncaptured error handler: the table stays absent
/// with nothing submitted, and the retried build succeeds once the error is gone.
#[test]
fn an_error_at_any_build_step_keeps_the_plain_resolve_until_a_clean_retry() {
    let Some(fixture) = two_sample_fixture(
        "two-sample resolve table build steps",
        render_scene::SCENE_COLOR_FORMAT,
    ) else {
        return;
    };
    for step in [
        Step::Textures,
        Step::Views,
        Step::Module,
        Step::Pipeline,
        Step::Encoder,
        Step::Passes,
        Step::Finish,
    ] {
        let device = RenderDevice::from(fixture.device.clone());
        let mut pending = Pending::default();
        SUBMITTED.set(0);
        FAULT_AFTER.set(Some(step));
        let result = advance(&mut pending, &device, &fixture.queue);
        FAULT_AFTER.set(None);
        assert!(
            result.is_none(),
            "an error after {step:?} leaves the plain resolve"
        );
        assert_eq!(
            SUBMITTED.get(),
            0,
            "an error after {step:?} submits nothing"
        );
        assert!(
            (0..16).any(|_| advance(&mut pending, &device, &fixture.queue).is_some()),
            "the build after an error at {step:?} recovers"
        );
        assert_eq!(SUBMITTED.get(), 1);
    }
}
