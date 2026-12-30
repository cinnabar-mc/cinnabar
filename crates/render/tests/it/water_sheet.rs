//! A full section's static water sheet draws what its 256 separate faces draw.
use crate::chunk_constants::STATIC_QUAD_INDICES;
use crate::gpu_snapshot::{self, Gpu};
use crate::material_records::plain_material;
use crate::transparent_terrain::{Fixture, IndexedDraw, Scene, fixture_gpu, single_group};
use crate::water_sheet_topology::{WATER_SHEET_FIRST_VERTEX, WATER_SHEET_INDICES, sheet_position};
use crate::{material_shader, shader_source};
use bevy::math::Vec3;
use meshing::liquid::{
    LIQUID_TOP_INSET_BIT, LIQUID_TWO_SIDED_BIT, TRANSPARENT_WATER_DRAW_FLAG,
    TRANSPARENT_WATER_RECORD_FLAG,
};
use meshing::{Face, PackedLiquidQuad};
use std::collections::HashMap;

/// Faces in one full section surface.
const FACES: u32 = 256;
const SHEET_VERTICES: usize = 68;
/// Full sky light and no block light, at every corner.
const LIGHT: u32 = 0x00f0_00f0;
const TEXTURE_SIDE: u32 = 16;
/// Page references of a texture filling its page and of one exposing its upper-left quarter.
const GRIDS: [u8; 2] = [0, 1];

/// The records of one full source-water surface in the section at origin slot `slot`.
fn surface(slot: u32) -> impl Iterator<Item = [u32; 4]> {
    (0..16).flat_map(move |z| {
        (0..16).map(move |x| {
            let quad = PackedLiquidQuad::try_pack(
                [x, 0, z],
                Face::PositiveY,
                [227; 4],
                0,
                0,
                [0; 2],
                false,
            );
            let mut words = quad.unwrap().words();
            words[2] |= LIQUID_TOP_INSET_BIT | LIQUID_TWO_SIDED_BIT;
            words[3] = slot;
            words
        })
    })
}

/// A repeating texture whose halves differ but meet smoothly, so a wrong block offset or scale
/// shows and a rounding step at a block edge does not.
fn wave_texture(gpu: &Gpu) -> wgpu::TextureView {
    let wave = |texel: u32| {
        let phase = (texel as f32 + 0.5) / TEXTURE_SIDE as f32 * std::f32::consts::TAU;
        (128.0 + 40.0 * phase.sin()).round() as u8
    };
    let texels: Vec<u8> = (0..TEXTURE_SIDE * TEXTURE_SIDE)
        .flat_map(|texel| {
            [
                wave(texel % TEXTURE_SIDE),
                wave(texel / TEXTURE_SIDE),
                128,
                255,
            ]
        })
        .collect();
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("water wave"),
        size: wgpu::Extent3d {
            width: TEXTURE_SIDE,
            height: TEXTURE_SIDE,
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
        texture.as_image_copy(),
        &texels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(TEXTURE_SIDE * 4),
            rows_per_image: Some(TEXTURE_SIDE),
        },
        texture.size(),
    );
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

/// Two full sections side by side along X, textured through UV grid `grid`.
fn ocean(gpu: &Gpu, grid: u8) -> Scene {
    let first_light = 2 * FACES * 2;
    let mut material = plain_material(0, 0, assets::NO_ANIMATION);
    material[0] = material_shader::gpu_grid_texture_ref(
        assets::TextureRef::new(0, 0).unwrap(),
        [TEXTURE_SIDE; 2],
        TEXTURE_SIDE,
        grid,
    );
    Scene {
        origins: [
            [0, 0, 0, 0, 0, 0, 0, first_light],
            [16, 0, 0, 0, 0, 0, FACES, first_light + FACES],
        ]
        .concat(),
        materials: material.to_vec(),
        geometry: surface(0)
            .chain(surface(1))
            .flatten()
            .chain(std::iter::repeat_n(LIGHT, 2 * FACES as usize * 2))
            .collect(),
        // A nonzero offset, with the two sheet references in reverse spatial order.
        refs: vec![0, 0, FACES, 1, 0, 0],
        model_templates: vec![0; 16],
        texture: wave_texture(gpu),
        // Linear filtering turns the last-bit UV difference into a colour difference below one byte.
        sampler: wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        },
    }
}

/// First instance naming `record` directly, as the direct water draw does.
const fn instance(record: u32) -> u32 {
    record | TRANSPARENT_WATER_DRAW_FLAG | TRANSPARENT_WATER_RECORD_FLAG
}

/// Section `slot`'s water, one instance per face.
fn faces(pipeline: &wgpu::RenderPipeline, slot: u32) -> IndexedDraw<'_> {
    IndexedDraw {
        pipeline,
        indices: 0..STATIC_QUAD_INDICES.len() as u32,
        base_vertex: 0,
        instances: instance(slot * FACES)..instance((slot + 1) * FACES),
    }
}

/// Section `slot`'s water as its static sheet.
fn sheet(pipeline: &wgpu::RenderPipeline, slot: u32) -> IndexedDraw<'_> {
    let first = STATIC_QUAD_INDICES.len() as u32;
    IndexedDraw {
        pipeline,
        indices: first..first + WATER_SHEET_INDICES.len() as u32,
        base_vertex: 0,
        instances: instance(slot * FACES)..instance(slot * FACES) + 1,
    }
}

/// The largest channel difference between two images.
fn largest_difference(a: &[u8], b: &[u8]) -> u8 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0)
}

/// Covers both sides of the surface, its open edges and the seam to a section left as faces.
#[test]
fn sheet_draws_its_faces_pixels_and_leaves_no_seam() {
    let Some(gpu) = fixture_gpu("water sheet") else {
        return;
    };
    let views = [
        (
            "above",
            Vec3::new(9.3, 8.4, -5.2),
            Vec3::new(15.7, 0.9, 7.9),
        ),
        (
            "submerged",
            Vec3::new(12.3, -4.6, 3.7),
            Vec3::new(17.1, 0.9, 10.6),
        ),
        (
            "grazing",
            Vec3::new(2.2, 2.4, 5.3),
            Vec3::new(20.4, 0.9, 9.1),
        ),
    ];
    for grid in GRIDS {
        let fixture = Fixture::new(&gpu, &ocean(&gpu, grid));
        // Encoded blending for ordinary views, linear output for HDR views.
        for defs in [&["NATIVE_GAMMA_BLEND"][..], &[]] {
            let source = single_group(shader_source::composed(
                include_str!("../../src/transparent_terrain.wesl"),
                defs,
            ));
            // Faces extrapolate past a grid's exposed quarter at multisampled edges; sheets wrap.
            let sample_counts: &[u32] = if grid == 0 { &[1, 4] } else { &[1] };
            for &samples in sample_counts {
                let pipeline = fixture.pipeline(
                    &gpu,
                    &source,
                    ("vertex", "fragment"),
                    wgpu::FrontFace::Ccw,
                    samples,
                );
                for (name, eye, target) in views {
                    let label = format!("{name}, grid {grid}, {samples} samples, {defs:?}");
                    fixture.look(&gpu, eye, target, Vec3::Y);
                    let render =
                        |draws: &[IndexedDraw<'_>]| fixture.render_draws(&gpu, draws, samples);
                    let separate = render(&[faces(&pipeline, 0), faces(&pipeline, 1)]);
                    let beside_faces = render(&[sheet(&pipeline, 0), faces(&pipeline, 1)]);
                    let both = render(&[sheet(&pipeline, 0), sheet(&pipeline, 1)]);
                    let start = TRANSPARENT_WATER_DRAW_FLAG | 1;
                    let batched = render(&[IndexedDraw {
                        instances: start..start + 2,
                        ..sheet(&pipeline, 0)
                    }]);
                    assert_eq!(largest_difference(&both, &batched), 0, "{label}: batched");
                    assert!(
                        largest_difference(&separate, &render(&[faces(&pipeline, 1)])) > 8,
                        "{label}: the merged section is out of view"
                    );
                    for (sheets, pixels) in [("one", beside_faces), ("two", both)] {
                        let difference = largest_difference(&separate, &pixels);
                        assert!(
                            difference <= 1,
                            "{label}: {sheets} sheet(s) differ by {difference}"
                        );
                    }
                }
            }
        }
    }
}

/// A border vertex that is off by one bit from its neighbour's corner opens a crack.
#[test]
fn sheet_vertices_are_bit_identical_to_the_corners_of_separate_faces() {
    let Some(gpu) = Gpu::for_fixture("water sheet vertices") else {
        return;
    };
    let storage = wgpu::BufferUsages::STORAGE;
    let uniform = wgpu::BufferUsages::UNIFORM;
    let origin = [16_000_i32, 48, -15_632];
    let origins = gpu.words(
        &[
            origin[0] as u32,
            origin[1] as u32,
            origin[2] as u32,
            0,
            0,
            0,
            0,
            2 * FACES,
        ],
        storage,
    );
    let geometry: Vec<u32> = surface(0)
        .flatten()
        .chain(std::iter::repeat_n(LIGHT, 2 * FACES as usize))
        .collect();
    let geometry = gpu.words(&geometry, storage);
    let materials = gpu.words(&plain_material(0, 0, assets::NO_ANIMATION), storage);
    let eye = Vec3::new(16_003.7, 61.3, -15_640.9);
    let matrix = glam::camera::rh::proj::directx::perspective_infinite_reverse(1.0, 1.3, 0.05)
        * glam::camera::rh::view::look_at_mat4(eye, eye + Vec3::new(0.4, -0.6, 0.8), Vec3::Y);
    let view = gpu.buffer(&gpu_snapshot::view(matrix, eye), uniform);
    let empty = gpu.words(&[0; 64], storage);
    let tints = gpu.words(
        &[0; 8 + assets::seasonal_foliage::SEASONAL_FOLIAGE_COUNT * 4],
        storage,
    );
    let clock = gpu.words(&[0; 4], uniform);
    let atmosphere = gpu.atmosphere(render_scene::AtmosphereFrame::default());
    let tables = gpu.words(&meshing::biome_lattice::query_table_words(), uniform);
    let bindings = [
        (0, view.as_entire_binding()),
        (2, origins.as_entire_binding()),
        (3, materials.as_entire_binding()),
        (7, empty.as_entire_binding()),
        (8, tints.as_entire_binding()),
        (9, empty.as_entire_binding()),
        (10, empty.as_entire_binding()),
        (11, clock.as_entire_binding()),
        (13, geometry.as_entire_binding()),
        (15, atmosphere.as_entire_binding()),
        (
            material_shader::BIOME_QUERY_TABLES_BINDING,
            tables.as_entire_binding(),
        ),
    ]
    .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource });
    let source = format!(
        "{}\nconst SHEET_VERTICES: u32 = {SHEET_VERTICES}u;\n{VERTEX_WITNESS}",
        shader_source::standalone(include_str!("../../src/liquid.wesl"), &[])
    );
    let vertices = SHEET_VERTICES + FACES as usize * 4;
    let values = gpu.compute_readback(&source, &bindings, 28, vertices * 2, vertices as u32);
    let (vertices, _) = values.as_chunks::<2>();
    let (sheet, faces) = vertices.split_at(SHEET_VERTICES);
    // Section-local block corner of a vertex.
    let place = |[_, world]: &[[u32; 4]; 2]| {
        [0, 2].map(|axis| (f32::from_bits(world[axis]) - origin[axis] as f32) as u32)
    };
    let mut corners = HashMap::new();
    for corner in faces {
        let known = corners.entry(place(corner)).or_insert(corner);
        assert_eq!(*known, corner, "neighbouring faces disagree");
    }
    for (index, vertex) in sheet.iter().enumerate() {
        let expected = sheet_position(WATER_SHEET_FIRST_VERTEX + index as u32);
        assert_eq!(place(vertex), expected, "sheet vertex {index}");
        assert_eq!(corners[&expected], vertex, "sheet vertex {index}");
    }
    assert_ne!(sheet[0][0], [0; 4], "the witness wrote nothing");
}

// The sheet's vertices, then every corner of every face, all through one production call.
const VERTEX_WITNESS: &str = r#"
@group(0) @binding(28) var<storage, read_write> results: array<vec4<u32>>;
@compute @workgroup_size(1) fn witness(@builtin(global_invocation_id) id: vec3<u32>) {
    let in_sheet = id.x < SHEET_VERTICES;
    let corner = id.x - SHEET_VERTICES;
    let vertex = vertex_for_record(
        select(corner / 4u, 0u, in_sheet),
        select(corner % 4u, SHEET_FIRST_VERTEX + id.x, in_sheet),
    );
    results[id.x * 2u] = bitcast<vec4<u32>>(vertex.clip_position);
    results[id.x * 2u + 1u] = bitcast<vec4<u32>>(vec4(vertex.world_position, 0.0));
}
"#;
