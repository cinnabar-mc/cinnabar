//! Which of an actor's coplanar layers a pack draw keeps, rendered on a real device.

#![allow(
    clippy::print_stderr,
    reason = "names missing GPU fixtures when tests skip"
)]

use std::sync::Arc;

use assets::EntityRenderMaterial;
use bevy::render::render_resource::{BindGroupLayout, Buffer, ComputePipeline, Texture};

use super::{LayerCompose, LayerTexture, RigBuffers, RigInstance, RigSource, skin};
use crate::actor::test_material::TestMaterial;
use crate::shaderpack::draws::DrawKind;
use crate::shaderpack::passes::{ViewState, load_attachment, pass};

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];

/// Layers of one actor, each its material and its texture, in draw order.
struct Layers<'a> {
    layers: Vec<(render_model::ActorGpuInstance, TestMaterial, &'a Texture)>,
    buffer: &'a Buffer,
}

impl RigSource for Layers<'_> {
    fn buffers(&self) -> RigBuffers<'_> {
        RigBuffers {
            instances: self.buffer,
            vertices: self.buffer,
            spans: self.buffer,
            previous_bones: self.buffer,
            current_bones: self.buffer,
        }
    }

    fn for_each_instance(&self, visit: &mut dyn FnMut(RigInstance<'_>)) {
        for (index, (data, material, texture)) in self.layers.iter().enumerate() {
            visit(RigInstance {
                index: index as u32,
                data,
                raster: material.raster(),
                vertex_count: 3,
                texture: LayerTexture {
                    texture,
                    layer: 0,
                    compose: LayerCompose::Plain,
                },
                runtime_id: None,
                camera: true,
                light: [15; 2],
                blend: None,
                held: None,
            });
        }
    }

    fn glint(&self, _item: bool) -> Option<&Texture> {
        None
    }
}

/// Two layers over the same triangle: the first stays unless the second accepts an equal depth.
#[test]
fn a_coplanar_layer_draws_over_the_first_only_when_its_material_accepts_an_equal_depth() {
    let Some(gpu) = crate::shaderpack::tests::gpu() else {
        eprintln!("missing fixture: native GPU adapter for coplanar shader-pack layers");
        return;
    };
    let device = &gpu.device;
    let texture = |rgba: [u8; 4]| {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: Default::default(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            texture_binding_view_dimension: None,
            view_formats: &[],
        });
        gpu.queue.write_texture(
            texture.as_image_copy(),
            &rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: None,
            },
            texture.size(),
        );
        Texture::from(texture)
    };
    let (red, green) = (texture(RED), texture(GREEN));
    let strict = TestMaterial::default();
    let tie = TestMaterial {
        depth_less_equal: true,
        ..strict
    };
    let blended = |material| TestMaterial {
        blend: true,
        ..material
    };
    let additive = |material| TestMaterial {
        additive: true,
        ..blended(material)
    };
    for (first, second, expected) in [
        (strict, strict, RED),
        (strict, tie, GREEN),
        (tie, strict, RED),
        (tie, tie, GREEN),
        (blended(strict), blended(strict), RED),
        (blended(strict), blended(tie), GREEN),
        (strict, blended(strict), RED),
        (strict, additive(strict), RED),
        (strict, additive(tie), [255, 255, 0, 255]),
    ] {
        let layers = [(first, &red), (second, &green)].map(|(material, texture)| {
            let data = render_model::ActorGpuInstance {
                material: material.word(EntityRenderMaterial::Default),
                ..Default::default()
            };
            (data, material, texture)
        });
        assert_eq!(
            draw(&gpu, layers.to_vec()),
            expected,
            "{first:?} under {second:?}"
        );
    }
}

/// Draws `layers` over one full-screen triangle with a pack and returns the colour left.
fn draw(
    gpu: &crate::shaderpack::pipelines::GpuContext,
    layers: Vec<(render_model::ActorGpuInstance, TestMaterial, &Texture)>,
) -> [u8; 4] {
    let device = &gpu.device;
    let source = shaderpack::ShaderPack::new(shaderpack::PackSource::from_files([
        (
            "gbuffers_basic.vsh",
            "#version 130
void main() {
    int corner = int(gl_VertexID) % 3;
    gl_Position = vec4(corner == 1 ? 3.0 : -1.0, corner == 2 ? 3.0 : -1.0, 0.0, 1.0);
}",
        ),
        (
            "gbuffers_basic.fsh",
            "#version 120
uniform sampler2D gtexture;
void main() { gl_FragData[0] = texture2D(gtexture, vec2(0.5)); }",
        ),
    ]));
    let pack = crate::shaderpack::loader::build(
        &source,
        "coplanar layers",
        "",
        &Default::default(),
        None,
        gpu,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    let mut state = ViewState::new(device, Arc::new(pack), [1, 1]).unwrap();
    let layout = |descriptor: bevy::render::render_resource::BindGroupLayoutDescriptor| {
        BindGroupLayout::from(
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries: &descriptor.entries,
            }),
        )
    };
    let rig_layout = layout(skin::rig_layout());
    let block_entity_layout = layout(skin::block_entity_layout());
    let output_layout = layout(skin::output_layout());
    let compose_layout = layout(super::compose::layout());
    // The pack's vertex stage places the triangle, so the kernel writes nothing.
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl("@compute @workgroup_size(1) fn main() {}".into()),
    });
    let kernel = ComputePipeline::from(device.create_compute_pipeline(
        &wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        },
    ));
    let buffer = Buffer::from(device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 1024,
        usage: wgpu::BufferUsages::STORAGE,
        mapped_at_creation: false,
    }));
    let layers = Layers {
        layers,
        buffer: &buffer,
    };
    let sources = super::ActorSources {
        actors: Some(&layers),
        kernels: Some(skin::SkinKernels {
            rig: &kernel,
            block_entities: &kernel,
            compose: &kernel,
            rig_layout: &rig_layout,
            block_entity_layout: &block_entity_layout,
            output_layout: &output_layout,
            compose_layout: &compose_layout,
        }),
        ..Default::default()
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    super::prepare(device, &gpu.queue, &mut encoder, &mut state, &sources);
    let depth = state.targets.geometry_depth.as_ref().unwrap().view.clone();
    let extent = state.targets.screen_size;
    crate::shaderpack::frame_geometry::clear_depth(&mut encoder, &depth);
    let render_device = bevy::render::renderer::RenderDevice::from(device.clone());
    let mut passes =
        crate::shaderpack::frame_geometry::ActiveGeometryPass::new(&mut encoder, &render_device);
    for kind in [
        DrawKind::Entities,
        DrawKind::SpiderEyes,
        DrawKind::EntitiesTranslucent,
    ] {
        super::record(&mut passes, &mut state, kind, 0, Some((&depth, extent)));
    }
    drop(passes);
    let output = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: Default::default(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: render_scene::SCENE_COLOR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let colour = state.targets.buffers[0].as_ref().unwrap();
    let present = &state
        .pack
        .host
        .present
        .iter()
        .find(|(format, _)| *format == render_scene::SCENE_COLOR_FORMAT)
        .unwrap()
        .1;
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &present.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&colour.sampled[colour.side(false)]),
        }],
    });
    {
        let view = output.create_view(&Default::default());
        let mut pass = pass(&mut encoder, "layers", &[load_attachment(&view)], None);
        pass.set_pipeline(present);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        output.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: None,
            },
        },
        output.size(),
    );
    gpu.queue.submit([encoder.finish()]);
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = readback.slice(..).get_mapped_range().unwrap();
    std::array::from_fn(|index| bytes[index])
}
