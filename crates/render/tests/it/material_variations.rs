use crate::shader_source;
use std::borrow::Cow;
use wgpu::util::DeviceExt;

#[test]
fn positional_material_gpu_matches_signed_coordinate_vectors() {
    let Some(gpu) = crate::gpu_snapshot::Gpu::for_fixture(
        "positional_material_gpu_matches_signed_coordinate_vectors",
    ) else {
        return;
    };
    let (device, queue) = (gpu.device, gpu.queue);
    let source = shader_source::preprocess(include_str!("../../src/material.wesl"), &[]);
    let source = format!(
        "{source}\n{}",
        r#"
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = array(vec2(-1.0,-1.0), vec2(3.0,-1.0), vec2(-1.0,3.0));
    return vec4(p[i],0.0,1.0);
}
@fragment fn fs(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    var position = vec3<i32>(i32(p.x)-128, 0, i32(p.y)-128);
    if (p.y < 16.0) {
        let fixtures = array(vec3(0,0,0), vec3(-1,0,-1), vec3(16,64,-17), vec3(123456,-64,98765));
        position = fixtures[min(u32(p.x)/64u, 3u)];
    }
    let selected = materials(positional_material_id(0u, position));
    return select(vec4(1.0,0.0,0.0,1.0), vec4(0.0,1.0,0.0,1.0), selected.texture == 2u);
}
"#
    );
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("positional materials"),
        source: wgpu::ShaderSource::Wgsl(Cow::Owned(source)),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let record = |texture, variation_start, variation_count, variation_weight: f32| {
        crate::material_records::material_words(assets::Material {
            texture: assets::TextureRef::from_raw(texture).expect("a valid texture reference"),
            variation_start,
            variation_count,
            variation_weight: variation_weight.to_bits(),
            ..assets::Material::unvaried()
        })
    };
    let words = [
        record(1, 1, 2, 0.0),
        record(1, 0, 0, 0.25),
        record(2, 0, 0, 0.75),
    ]
    .concat();
    let materials = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&words),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 3,
            resource: materials.as_entire_binding(),
        }],
    });
    let size = wgpu::Extent3d {
        width: 256,
        height: 256,
        depth_or_array_layers: 1,
    };
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256 * 256 * 4,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    for before in [true, false] {
        queue.write_buffer(
            &materials,
            16,
            bytemuck::bytes_of(&if before { 0u32 } else { 2u32 }),
        );
        let view = target.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(1024),
                    rows_per_image: Some(256),
                },
            },
            size,
        );
        queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let pixels = readback
            .slice(..)
            .get_mapped_range()
            .expect("readback buffer is mapped");
        let expected = if before {
            [false; 4]
        } else {
            [false, true, true, true]
        };
        for (column, green) in expected.into_iter().enumerate() {
            assert_eq!(
                pixels[(8 * 256 + column * 64 + 32) * 4 + 1],
                if green { 255 } else { 0 }
            );
        }
        if let Some(directory) = std::env::var_os("CINNABAR_VARIATION_SNAPSHOT_DIR") {
            let name = if before {
                "variations-before.png"
            } else {
                "variations-after.png"
            };
            image::save_buffer(
                std::path::PathBuf::from(directory).join(name),
                &pixels,
                256,
                256,
                image::ColorType::Rgba8,
            )
            .unwrap();
        }
        drop(pixels);
        readback.unmap();
    }
}
