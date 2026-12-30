//! Beacon beams fade into world distance fog at long range while preserving full brightness nearby.
use crate::{gpu_snapshot, shader_safety, shader_source};

use bevy::math::Vec3;
use gpu_snapshot::{Draw, Gpu, SNAPSHOT_SIDE};
use render_model::{
    BLOCK_ENTITY_VERTEX_WORDS, BLOCK_SELECTION_VERTICES_PER_EDGE, BlockEntityVertex,
};

fn source() -> String {
    let shader = shader_safety::from_block_entity_wesl(
        include_str!("../../src/block_entity/block_entity.wesl"),
        "beacon-beam-fog.wesl",
        BLOCK_ENTITY_VERTEX_WORDS,
        BLOCK_SELECTION_VERTICES_PER_EDGE,
    );
    let bevy::shader::Source::Wesl(source) = shader.source else {
        unreachable!()
    };
    shader_source::standalone(&source, &[])
        .replace("@group(1) @binding(0)", "@group(0) @binding(5)")
        .replace("@group(1) @binding(1)", "@group(0) @binding(6)")
}

fn beam_quad(distance: f32) -> [BlockEntityVertex; 6] {
    let z = -distance;
    let half = distance;
    let corners = [
        [-half, -half, z],
        [half, -half, z],
        [half, half, z],
        [-half, half, z],
    ];
    [0, 1, 2, 0, 2, 3].map(|idx| BlockEntityVertex {
        position: corners[idx],
        uv: [0.5, 0.5],
        color: [1.0, 0.1, 0.05, 1.0],
        normal: [0.0, 1.0, 0.0],
        actor_light: u32::MAX,
    })
}

fn render_beam(gpu: &Gpu, distance: f32) -> [u8; 4] {
    let eye = Vec3::ZERO;
    let matrix = glam::camera::rh::proj::directx::perspective_infinite_reverse(0.7, 1.0, 0.1)
        * glam::camera::rh::view::look_at_mat4(eye, Vec3::NEG_Z, Vec3::Y);
    let uniform = gpu.buffer(
        &gpu_snapshot::view(matrix, eye),
        wgpu::BufferUsages::UNIFORM,
    );
    let vertices = beam_quad(distance);
    let vertex_buf = gpu.buffer(bytemuck::cast_slice(&vertices), wgpu::BufferUsages::STORAGE);
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &[255, 255, 255, 255],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    let texture_view = texture.create_view(&Default::default());
    let sampler = gpu.device.create_sampler(&Default::default());
    let lightmap = gpu.lightmap(&[1.0; 256 * 4]);
    let mut atmosphere = [0.0; 40];
    // World fog color = sky blue (linear [0.05, 0.25, 0.9]), start = 10, end = 50.
    atmosphere[16] = 0.05;
    atmosphere[17] = 0.25;
    atmosphere[18] = 0.9;
    atmosphere[19] = 10.0;
    atmosphere[20] = 50.0;
    let atmosphere = gpu.buffer(&atmosphere, wgpu::BufferUsages::UNIFORM);
    let bindings = [
        wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 1,
            resource: vertex_buf.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 2,
            resource: wgpu::BindingResource::TextureView(&texture_view),
        },
        wgpu::BindGroupEntry {
            binding: 3,
            resource: wgpu::BindingResource::Sampler(&sampler),
        },
        wgpu::BindGroupEntry {
            binding: 5,
            resource: wgpu::BindingResource::TextureView(&lightmap),
        },
        wgpu::BindGroupEntry {
            binding: 6,
            resource: atmosphere.as_entire_binding(),
        },
    ];
    let draws = [Draw {
        fragment: "block_entity_overlay",
        vertices: 0..6,
        bindings: &bindings,
        blend: None,
        write_depth: true,
    }];
    let pixels = gpu.render(&source(), "block_entity_vertex", &draws);
    let center =
        (SNAPSHOT_SIDE as usize / 2 * SNAPSHOT_SIDE as usize + SNAPSHOT_SIDE as usize / 2) * 4;
    pixels[center..center + 4].try_into().unwrap()
}

#[test]
fn beacon_beams_apply_world_distance_fog_beyond_fog_start() {
    let Some(gpu) = Gpu::for_fixture("beacon_beams_apply_world_distance_fog_beyond_fog_start")
    else {
        return;
    };
    let near = render_beam(&gpu, 2.0);
    let far = render_beam(&gpu, 100.0);
    assert!(
        near[0] > 200 && near[2] < 30,
        "near beacon beam stays un-fogged red: {near:?}"
    );
    assert!(
        far[2] > 200 && far[0] < 30,
        "distant beacon beam blends into sky-blue world fog: {far:?}"
    );
}
