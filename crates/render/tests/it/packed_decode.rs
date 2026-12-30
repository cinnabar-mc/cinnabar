//! Read production packed decoders and vertices without depending on their source spelling.
use crate::{gpu_snapshot, shader_source};
use bevy::math::{Mat4, Vec3};
use gpu_snapshot::Gpu;
use meshing::{Face, PackedLiquidQuad, PackedModelDrawRef, PackedModelRef, PackedQuad};

const OUTPUT_BINDING: u32 = 28;
const CUBE_SHADER: &str = include_str!("../../src/chunk.wesl");
const MODEL_SHADER: &str = include_str!("../../src/model.wesl");
const LIQUID_SHADER: &str = include_str!("../../src/liquid.wesl");

/// Composes a production module with a compute witness and single-group readback bindings.
fn source(shader: &str, witness: &str) -> String {
    let production = shader_source::standalone(shader, &["OPAQUE_OVERDRAW"]);
    format!(
        "{production}\n@group(0) @binding({OUTPUT_BINDING}) var<storage, read_write> results: array<vec4<u32>>;\n{witness}"
    )
}

/// Packs one untextured, unanimated, unmasked GPU material record with the given variation range.
fn unanimated_material(
    variation_start: u32,
    variation_count: u32,
) -> [u32; crate::material_records::MATERIAL_WORDS] {
    crate::material_records::material_words(assets::Material {
        variation_start,
        variation_count,
        ..assets::Material::unvaried()
    })
}

#[test]
fn packed_decoder_witnesses_validate() {
    for (shader, witness) in [
        (CUBE_SHADER, CUBE_WITNESS),
        (MODEL_SHADER, MODEL_WITNESS),
        (MODEL_SHADER, MODEL_POSITION_WITNESS),
        (MODEL_SHADER, MODEL_SHADE_WITNESS),
        (MODEL_SHADER, MODEL_PATCH_SHADE_WITNESS),
        (LIQUID_SHADER, LIQUID_WITNESS),
    ] {
        let module = naga::front::wgsl::parse_str(&source(shader, witness)).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn packed_cube_vertex_preserves_section_biome_and_light_addresses() {
    let Some(gpu) = Gpu::for_fixture("packed cube decoder") else {
        return;
    };
    let storage = wgpu::BufferUsages::STORAGE;
    let uniform = wgpu::BufferUsages::UNIFORM;
    let quad = PackedQuad::new([3, 4, 5], Face::PositiveY, 7, 9, 1);
    let quads = gpu.words(
        &[
            PackedQuad::new([0; 3], Face::NegativeY, 1, 1, 0).words(),
            quad.words(),
        ]
        .concat(),
        storage,
    );
    let origins = gpu.words(
        &[0; 8]
            .into_iter()
            .chain([16, 64, (-16_i32) as u32, 37, 1, 2, 0, 0])
            .collect::<Vec<_>>(),
        storage,
    );
    let streams = gpu.words(&[0, 0, 0, 0, 0x0234_0123, 0x0846_0345], storage);
    let materials = gpu.words(&unanimated_material(0, 0).repeat(2), storage);
    let view = gpu.buffer(&gpu_snapshot::view(Mat4::IDENTITY, Vec3::ZERO), uniform);
    let empty = gpu.words(&[0; 8], storage);
    let clock = gpu.words(&[0; 4], uniform);
    let bindings = [
        (0, view.as_entire_binding()),
        (1, quads.as_entire_binding()),
        (2, origins.as_entire_binding()),
        (3, materials.as_entire_binding()),
        (9, empty.as_entire_binding()),
        (10, empty.as_entire_binding()),
        (11, clock.as_entire_binding()),
        (13, streams.as_entire_binding()),
    ]
    .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource });
    let values = gpu.compute_readback(
        &source(CUBE_SHADER, CUBE_WITNESS),
        &bindings,
        OUTPUT_BINDING,
        5,
        1,
    );
    assert_eq!(values[0], [3, 4, 5, Face::PositiveY as u32]);
    assert_eq!(values[1], [7, 9, 2, 1]);
    assert_eq!(values[2], [16, 64, (-16_i32) as u32, 37]);
    assert_eq!(values[3], [0x0123, 0x0234, 0x0345, 0x0846]);
    assert_eq!(
        values[4], [37; 4],
        "every vertex keeps the selected section's biome record"
    );
}

#[test]
fn packed_model_rejects_masked_padded_and_invalid_references_before_vertex_use() {
    let Some(gpu) = Gpu::for_fixture("packed model decoder") else {
        return;
    };
    let storage = wgpu::BufferUsages::STORAGE;
    let uniform = wgpu::BufferUsages::UNIFORM;
    let origins = gpu.words(&[16, 64, (-16_i32) as u32, 37, 0, 0, 0, 0], storage);
    let materials = gpu.words(
        &[
            unanimated_material(0, 0),
            unanimated_material(2, 1),
            unanimated_material(0, 0),
        ]
        .concat(),
        storage,
    );
    let view = gpu.buffer(&gpu_snapshot::view(Mat4::IDENTITY, Vec3::ZERO), uniform);
    let empty = gpu.words(&[0; 8], storage);
    let clock = gpu.words(&[0; 4], uniform);
    let source = source(MODEL_SHADER, MODEL_WITNESS);
    let flags = assets::MODEL_QUAD_FLAG_TWO_SIDED | 2;
    let mut template = vec![1, 0, 1, 0];
    template.extend([0; 10]);
    template.extend([1, flags]);
    let packed_position = 3 | (4 << 4) | (5 << 8);
    let mut geometry = vec![1, 0, 0, 0];
    geometry.extend(PackedModelRef::new(packed_position, 0, 4, 1).words());
    geometry.extend([0x0234_0123, 0x0846_0345]);
    // Visibility word: 1 = visible, 4 = every UV inside one tile (the fixture's UVs are zero).
    let mut repeating = template.clone();
    repeating[10] = 4097; // First UV word: u past one tile.
    let mut patched = geometry.clone();
    patched[1] = PackedModelDrawRef::new(1, 0)
        .with_surface_patch(meshing::surface::Patch {
            start: [1, 1],
            size: [1, 1],
            border: 16,
        })
        .words()[1];
    let mut cases = vec![
        ("visible", geometry.clone(), template.clone(), 0, 1 | 4),
        ("repeating", geometry.clone(), repeating, 0, 1),
        ("surface tile", patched, template.clone(), 0, 1 | 4),
    ];
    let border = 16 << meshing::surface::BORDER_SHIFT;
    for (name, word, value) in [
        ("masked", 7, 0),
        ("padded", 1, 1),
        ("quad overflow", 1, 32),
        (
            "tile overflow",
            1,
            (9 << meshing::surface::TILE_SHIFT) | border,
        ),
        (
            "span overflow",
            1,
            (1 << meshing::surface::TILE_SHIFT) | border | (2 << meshing::surface::SPAN_SHIFT),
        ),
        (
            "draw word overflow",
            1,
            meshing::surface::DRAW_WORD_MASK + 1,
        ),
        ("reference overflow", 0, 0x4000_0000),
        ("missing reference", 0, 3),
        ("missing template", 5, 1),
        ("missing lighting", 6, 5),
    ] {
        let mut changed = geometry.clone();
        changed[word] = value;
        cases.push((name, changed, template.clone(), 0, 0));
    }
    for (name, word, value) in [
        ("empty template", 2, 0),
        ("missing quad", 1, 1),
        ("descriptor overflow", 0, 100),
    ] {
        let mut changed = template.clone();
        changed[word] = value;
        cases.push((name, geometry.clone(), changed, 0, 0));
    }
    cases.push(("short template", geometry.clone(), vec![0], 0, 0));
    cases.push((
        "instance overflow",
        geometry.clone(),
        template.clone(),
        0x8000_0000,
        0,
    ));
    cases.push(("missing draw", geometry, template, 5, 0));
    for (name, geometry, template, instance, visibility) in cases {
        let valid = visibility != 0;
        let geometry = gpu.words(&geometry, storage);
        let template = gpu.words(&template, storage);
        let query = gpu.words(&[instance, 0, 0, 0], uniform);
        let bindings = [
            (0, view.as_entire_binding()),
            (2, origins.as_entire_binding()),
            (3, materials.as_entire_binding()),
            (9, empty.as_entire_binding()),
            (10, empty.as_entire_binding()),
            (11, clock.as_entire_binding()),
            (12, template.as_entire_binding()),
            (13, geometry.as_entire_binding()),
            (29, query.as_entire_binding()),
        ]
        .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource });
        let values = gpu.compute_readback(&source, &bindings, OUTPUT_BINDING, 7, 1);
        assert_eq!(values[0][0], u32::from(valid), "{name}");
        if valid {
            assert_eq!(values[0], [1, 1, 2, flags], "material and authored flags");
            assert_eq!(values[1], [3, 4, 5, 37]);
            assert_eq!(values[2], [0x0123, 0x0234, 0x0345, 0x0846]);
            for vertex in &values[3..] {
                assert_eq!(*vertex, [visibility, 1, 37, 0], "{name}");
            }
        } else {
            let clips = values[3..]
                .iter()
                .map(|vertex| vertex.map(f32::from_bits))
                .collect::<Vec<_>>();
            assert!(
                (0..6).any(|plane| clips.iter().all(|clip| match plane {
                    0 => clip[0] < -clip[3],
                    1 => clip[0] > clip[3],
                    2 => clip[1] < -clip[3],
                    3 => clip[1] > clip[3],
                    4 => clip[2] < 0.0,
                    _ => clip[2] > clip[3],
                })),
                "{name}: rejected quad must lie outside a common clip plane: {clips:?}"
            );
        }
    }
}

/// Detail quads native tessellation draws straight after a cuboid without a new vertex colour,
/// such as bamboo leaves, keep the face coefficient their light samples carry instead of an
/// unshaded faceless quad's.
/// Every coordinate differs, so a corner read from another word or half shows.
#[test]
fn model_corners_read_their_own_packed_coordinates() {
    let Some(gpu) = Gpu::for_fixture("model corner positions") else {
        return;
    };
    let positions: [[i16; 3]; 4] = [
        [-1, 2, -3],
        [16, 32, 48],
        [-256, 128, 240],
        [300, -400, 500],
    ];
    let mut template = vec![1, 0, 1, 0];
    template.extend(
        positions
            .as_flattened()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u32::from(pair[0] as u16) | (u32::from(pair[1] as u16) << 16)),
    );
    template.extend([0; 6]);
    let templates = gpu.words(&template, wgpu::BufferUsages::STORAGE);
    let values = gpu.compute_readback(
        &source(MODEL_SHADER, MODEL_POSITION_WITNESS),
        &[wgpu::BindGroupEntry {
            binding: 12,
            resource: templates.as_entire_binding(),
        }],
        OUTPUT_BINDING,
        4,
        1,
    );
    for (corner, expected) in positions.into_iter().enumerate() {
        let expected = expected.map(|value| f32::from(value) / 256.0);
        let actual = values[corner].map(f32::from_bits);
        assert_eq!(actual[..3], expected, "corner {corner}");
    }
}

#[test]
fn detail_quads_take_the_shade_face_their_light_carries() {
    // Native coefficients of ordinary, non-emitting east (or west) and down faces.
    const EAST_FACE_SHADE: f32 = 0.6;
    const DOWN_FACE_SHADE: f32 = 0.5;
    let Some(gpu) = Gpu::for_fixture("detail quad shade") else {
        return;
    };
    let storage = wgpu::BufferUsages::STORAGE;
    let uniform = wgpu::BufferUsages::UNIFORM;
    let east = assets::BlockFace::East as u32;
    let shade_faces = [
        assets::BlockFace::East.model_quad_face_id(),
        assets::BlockFace::Down.model_quad_face_id(),
        0,
    ];
    let first_detail = assets::BlockFace::ALL.len() as u32;
    let quad_count = first_detail + shade_faces.len() as u32;
    let mut template = vec![1, 0, quad_count, 0];
    for quad in 0..quad_count {
        let flags = assets::BlockFace::ALL
            .get(quad as usize)
            .map_or(assets::MODEL_QUAD_FLAG_TWO_SIDED, |face| {
                face.model_quad_face_id()
            });
        template.extend([0; 10]);
        template.extend([0, flags]);
    }
    let draws = [east, first_detail, first_detail + 1, first_detail + 2];
    let mut geometry: Vec<u32> = draws
        .iter()
        .flat_map(|&quad| meshing::PackedModelDrawRef::new(2, quad).words())
        .collect();
    geometry.resize(8, 0);
    let lighting_base = 6;
    let visible = draws.iter().fold(0, |mask, quad| mask | (1 << quad));
    geometry.extend(PackedModelRef::new(3 | (4 << 4), 0, lighting_base, visible).words());
    // Sky light 15 without ambient occlusion on every corner; detail quads add a shade face.
    for quad in 0..quad_count {
        let shade_face = quad
            .checked_sub(first_detail)
            .map_or(0, |detail| shade_faces[detail as usize]);
        let sample = 0x00f0 | (shade_face << meshing::LIGHT_SAMPLE_SHADE_FACE_SHIFT);
        geometry.extend([sample | (sample << 16); 2]);
    }
    let origins = gpu.words(&[0; 8], storage);
    let materials = gpu.words(&unanimated_material(0, 0), storage);
    let view = gpu.buffer(&gpu_snapshot::view(Mat4::IDENTITY, Vec3::ZERO), uniform);
    let empty = gpu.words(&[0; 8], storage);
    let clock = gpu.words(&[0; 4], uniform);
    let template = gpu.words(&template, storage);
    let geometry = gpu.words(&geometry, storage);
    let bindings = [
        (0, view.as_entire_binding()),
        (2, origins.as_entire_binding()),
        (3, materials.as_entire_binding()),
        (9, empty.as_entire_binding()),
        (10, empty.as_entire_binding()),
        (11, clock.as_entire_binding()),
        (12, template.as_entire_binding()),
        (13, geometry.as_entire_binding()),
    ]
    .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource });
    let values = gpu.compute_readback(
        &source(MODEL_SHADER, MODEL_SHADE_WITNESS),
        &bindings,
        OUTPUT_BINDING,
        draws.len(),
        draws.len() as u32,
    );
    for ((name, expected), value) in [
        ("cuboid east face", EAST_FACE_SHADE),
        ("detail after an east face", EAST_FACE_SHADE),
        ("detail after a down face", DOWN_FACE_SHADE),
        ("ordinary faceless quad", 1.0),
    ]
    .into_iter()
    .zip(values)
    {
        assert_eq!(value[1], 1, "{name} must be visible");
        let shade = f32::from_bits(value[0]);
        assert!(
            (shade - expected).abs() < 1.0e-6,
            "{name}: {shade} != {expected}"
        );
    }
}

#[test]
fn cropped_model_faces_interpolate_exponent_shaded_source_corners() {
    let Some(gpu) = Gpu::for_fixture("cropped model AO exponents") else {
        return;
    };
    let storage = wgpu::BufferUsages::STORAGE;
    let uniform = wgpu::BufferUsages::UNIFORM;
    let border = 16_u8;
    let mut geometry = PackedModelDrawRef::new(1, 0).words().to_vec();
    geometry.extend(
        PackedModelDrawRef::new(1, 0)
            .with_surface_patch(meshing::surface::Patch {
                start: [1, 1],
                size: [1, 1],
                border: u32::from(border),
            })
            .words(),
    );
    geometry.extend(PackedModelRef::new(0, 0, 4, 1).words());
    let samples = [0, 1, 3, 4].map(|ao| 0x00f0 | (ao << 8));
    geometry.extend([
        samples[0] | (samples[1] << 16),
        samples[2] | (samples[3] << 16),
    ]);
    let geometry = gpu.words(&geometry, storage);
    let mut template = vec![1, 0, 1, 0];
    let positions = [[0_u16, 0, 0], [256, 0, 0], [256, 256, 0], [0, 256, 0]];
    let coordinates = positions.into_iter().flatten().collect::<Vec<_>>();
    template.extend(
        coordinates
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[low, high]| u32::from(low) | (u32::from(high) << 16)),
    );
    template.extend([0; 4]);
    template.extend([0, assets::BlockFace::North.model_quad_face_id()]);
    let template = gpu.words(&template, storage);
    let origins = gpu.words(&[0; 8], storage);
    let view = gpu.buffer(&gpu_snapshot::view(Mat4::IDENTITY, Vec3::ZERO), uniform);
    let empty = gpu.words(&[0; 8], storage);
    let clock = gpu.words(&[0; 4], uniform);
    let shader = source(MODEL_SHADER, MODEL_PATCH_SHADE_WITNESS);
    for alpha in [
        assets::MATERIAL_FLAG_ALPHA_CUTOUT,
        assets::MATERIAL_FLAG_ALPHA_BLEND,
    ] {
        for exponent in [1.0_f32, 0.8] {
            let flags = alpha;
            let materials = gpu.words(
                &crate::material_records::material_words(assets::Material {
                    flags,
                    animation: assets::NO_ANIMATION,
                    ao_exponent: exponent.to_bits(),
                    ..assets::Material::unvaried()
                }),
                storage,
            );
            let bindings = [
                (0, view.as_entire_binding()),
                (2, origins.as_entire_binding()),
                (3, materials.as_entire_binding()),
                (9, empty.as_entire_binding()),
                (10, empty.as_entire_binding()),
                (11, clock.as_entire_binding()),
                (12, template.as_entire_binding()),
                (13, geometry.as_entire_binding()),
            ]
            .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource });
            let values = gpu.compute_readback(&shader, &bindings, OUTPUT_BINDING, 8, 8);
            let source_shades = [1.0_f32, 0.8, 0.4, 0.2].map(|ao| (ao * 0.8).powf(exponent));
            for (corner, sample) in values[..4].iter().enumerate() {
                let [block, sky, _, actual] = sample.map(f32::from_bits);
                assert_eq!([block, sky], [0.0, 15.0]);
                assert!((actual - source_shades[corner]).abs() < 1.0e-5);
            }
            let inset = f32::from(border) / 256.0;
            for (corner, sample) in values[4..].iter().enumerate() {
                let [x, y] = [
                    [inset, inset],
                    [1.0 - inset, inset],
                    [1.0 - inset, 1.0 - inset],
                    [inset, 1.0 - inset],
                ][corner];
                let weights = [(1.0 - x) * (1.0 - y), x * (1.0 - y), x * y, (1.0 - x) * y];
                let expected: f32 = weights
                    .into_iter()
                    .zip(source_shades)
                    .map(|(weight, shade)| weight * shade)
                    .sum();
                let [block, sky, _, actual] = sample.map(f32::from_bits);
                assert_eq!([block, sky], [0.0, 15.0]);
                assert!(
                    (actual - expected).abs() < 1.0e-5,
                    "flags {flags:#x}, corner {corner}: {actual} != {expected}"
                );
            }
        }
    }
}

/// A component block raises only its occlusion to the material's exponent, so an exponent of 0
/// leaves its sides dimmed; its samples carry occlusion as a fraction.
#[test]
fn component_models_dim_their_sides_apart_from_the_occlusion_exponent() {
    // Vanilla coefficient of a north face.
    const NORTH_FACE_SHADE: f32 = 0.8;
    let Some(gpu) = Gpu::for_fixture("component model shade") else {
        return;
    };
    let storage = wgpu::BufferUsages::STORAGE;
    let uniform = wgpu::BufferUsages::UNIFORM;
    // Every bit that flags an emitter or a shade face in other samples is set in one of these.
    let darkness = [0_u32, 51, 102, 255];
    let samples = darkness.map(|value| 0x00f0 | (value << meshing::LIGHT_SAMPLE_DARKNESS_SHIFT));
    let mut geometry = PackedModelDrawRef::new(1, 0).words().to_vec();
    geometry.extend([0; 2]);
    geometry.extend(PackedModelRef::new(0, 0, 4, 1).words());
    geometry.extend([
        samples[0] | (samples[1] << 16),
        samples[2] | (samples[3] << 16),
    ]);
    let geometry = gpu.words(&geometry, storage);
    let mut template = vec![1, 0, 1, 0];
    // A north face, wound so that its corners give an outward normal.
    let positions = [[0_u32, 0, 0], [0, 256, 0], [256, 256, 0], [256, 0, 0]];
    let coordinates = positions.into_iter().flatten().collect::<Vec<_>>();
    template.extend(
        coordinates
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[low, high]| low | (high << 16)),
    );
    template.extend([0; 4]);
    template.extend([0, assets::BlockFace::North.model_quad_face_id()]);
    let template = gpu.words(&template, storage);
    let origins = gpu.words(&[0; 8], storage);
    let view = gpu.buffer(&gpu_snapshot::view(Mat4::IDENTITY, Vec3::ZERO), uniform);
    let empty = gpu.words(&[0; 8], storage);
    let clock = gpu.words(&[0; 4], uniform);
    let shader = source(MODEL_SHADER, MODEL_PATCH_SHADE_WITNESS);
    for exponent in [0.0_f32, 1.0, 2.0] {
        let materials = gpu.words(
            &crate::material_records::material_words(assets::Material {
                flags: assets::MATERIAL_FLAG_NORMAL_DIMMING,
                animation: assets::NO_ANIMATION,
                ao_exponent: exponent.to_bits(),
                ..assets::Material::unvaried()
            }),
            storage,
        );
        let bindings = [
            (0, view.as_entire_binding()),
            (2, origins.as_entire_binding()),
            (3, materials.as_entire_binding()),
            (9, empty.as_entire_binding()),
            (10, empty.as_entire_binding()),
            (11, clock.as_entire_binding()),
            (12, template.as_entire_binding()),
            (13, geometry.as_entire_binding()),
        ]
        .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource });
        let values = gpu.compute_readback(&shader, &bindings, OUTPUT_BINDING, 4, 4);
        for (corner, value) in values.iter().enumerate() {
            let occlusion = 1.0 - darkness[corner] as f32 / 255.0;
            let expected = NORTH_FACE_SHADE * occlusion.powf(exponent);
            let actual = f32::from_bits(value[3]);
            assert!(
                (actual - expected).abs() < 1.0e-5,
                "exponent {exponent}, corner {corner}: {actual} != {expected}"
            );
        }
    }
}

#[test]
fn packed_liquid_vertices_mask_route_flags_and_use_the_records_section_tint() {
    let Some(gpu) = Gpu::for_fixture("packed liquid decoder") else {
        return;
    };
    let storage = wgpu::BufferUsages::STORAGE;
    let uniform = wgpu::BufferUsages::UNIFORM;
    let record = liquid_biome_record();
    let [red, green, blue, opacity] = liquid_expected_tint(&record);
    assert!(
        red > 0.0 && blue > 0.0,
        "fixture must blend the edge biomes"
    );
    let expected_gamma = render_model::celestial::rgb_to_gamma([red, green, blue]);
    let biome_offset = 17;
    let mut biome_words = vec![0; biome_offset];
    biome_words.extend(record.words());
    let biomes = gpu.words(&biome_words, storage);
    let mut tints = vec![0; 2 * (8 + assets::seasonal_foliage::SEASONAL_FOLIAGE_COUNT * 4)];
    let second = tints.len() / 2;
    tints[5] = 0xff;
    tints[7] = 1.0_f32.to_bits();
    tints[second + 5] = 0xff0000;
    tints[second + 7] = 0.625_f32.to_bits();
    let tints = gpu.words(&tints, storage);
    let origins = gpu.words(
        &[0; 8]
            .into_iter()
            .chain([16, 64, (-16_i32) as u32, biome_offset as u32, 0, 0, 1, 20])
            .collect::<Vec<_>>(),
        storage,
    );
    let mut words = vec![0; 56];
    let route_flags = [
        meshing::liquid::LIQUID_DEPTH_WRITE_BIT,
        meshing::liquid::LIQUID_TOP_INSET_BIT,
        meshing::liquid::LIQUID_TWO_SIDED_BIT,
    ];
    for case in 0..8 {
        let mut packed = PackedLiquidQuad::try_pack(
            [0, 4, 5],
            Face::PositiveY,
            [0, 64, 128, 255],
            1,
            0,
            [0; 2],
            false,
        )
        .unwrap()
        .words();
        for (bit, flag) in route_flags.into_iter().enumerate() {
            if case & (1 << bit) != 0 {
                packed[2] |= flag;
            }
        }
        packed[3] = 1;
        words[(case + 1) * 4..][..4].copy_from_slice(&packed);
        words[40 + case * 2..][..2].copy_from_slice(&[0x0234_0123, 0x0846_0345]);
    }
    let geometry = gpu.words(&words, storage);
    let materials = gpu.words(
        &[
            unanimated_material(0, 0),
            unanimated_material(2, 1),
            unanimated_material(0, 0),
        ]
        .concat(),
        storage,
    );
    let view = gpu.buffer(&gpu_snapshot::view(Mat4::IDENTITY, Vec3::ZERO), uniform);
    let empty = gpu.words(&[0; 8], storage);
    let clock = gpu.words(&[0; 4], uniform);
    let atmosphere = gpu.words(&[0; 40], uniform);
    let tables = gpu.words(&meshing::biome_lattice::query_table_words(), uniform);
    let bindings = [
        (0, view.as_entire_binding()),
        (2, origins.as_entire_binding()),
        (3, materials.as_entire_binding()),
        (7, biomes.as_entire_binding()),
        (8, tints.as_entire_binding()),
        (9, empty.as_entire_binding()),
        (10, empty.as_entire_binding()),
        (11, clock.as_entire_binding()),
        (13, geometry.as_entire_binding()),
        (15, atmosphere.as_entire_binding()),
        (
            crate::material_shader::BIOME_QUERY_TABLES_BINDING,
            tables.as_entire_binding(),
        ),
    ]
    .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource });
    let values = gpu.compute_readback(
        &source(LIQUID_SHADER, LIQUID_WITNESS),
        &bindings,
        OUTPUT_BINDING,
        8 * 4 * 4,
        32,
    );
    for case in 0..8 {
        for corner in 0..4 {
            let data = &values[(case * 4 + corner) * 4..];
            assert_eq!(
                data[0],
                [0, 4, 5, 2],
                "flags must not change material selection"
            );
            assert_eq!(data[1], [16, 64, (-16_i32) as u32, biome_offset as u32]);
            assert_eq!(
                data[2],
                [
                    [0x0123, 0x0234, 0x0345, 0x0846][corner],
                    (case & 1) as u32,
                    u32::from(case & 4 != 0),
                    0
                ]
            );
            let [actual_tint @ .., actual_opacity] = data[3].map(f32::from_bits);
            assert!(
                (actual_opacity - opacity).abs() < 1.0e-5,
                "vertex opacity uses the record's section and owning block for every corner: {actual_opacity} != {opacity}"
            );
            // The vertex rounds an unshaded top's gamma tint down to a whole byte.
            assert!(
                actual_tint
                    .into_iter()
                    .zip(expected_gamma)
                    .all(|(actual, expected)| {
                        let byte = actual * 255.0;
                        (byte - byte.round()).abs() < 0.01
                            && (-0.01..1.01).contains(&(expected * 255.0 - byte))
                    }),
                "vertex tint uses the record's section and owning block for every corner: {actual_tint:?} != {expected_gamma:?}"
            );
        }
    }
}

/// Computes linear RGB and blended opacity at the liquid fixture's owning block.
fn liquid_expected_tint(record: &meshing::PackedBiomeRecord) -> [f32; 4] {
    let gamma = record.blend_samples([0, 4, 5]).unwrap().into_iter().fold(
        [0.0_f32; 4],
        |mut colour, sample| {
            let tint = if sample.tint_index == 1 {
                [0.0, 0.0, 1.0, 0.625]
            } else {
                [1.0, 0.0, 0.0, 1.0]
            };
            for channel in 0..4 {
                colour[channel] += tint[channel] * sample.weight;
            }
            colour
        },
    );
    let [red, green, blue] = render_model::celestial::rgb_to_linear([gamma[0], gamma[1], gamma[2]]);
    [red, green, blue, gamma[3]]
}

#[test]
fn liquid_tint_oracle_converts_blended_rgb_without_changing_opacity() {
    let record = liquid_biome_record();
    let blue_gamma: f32 = record
        .blend_samples([0, 4, 5])
        .unwrap()
        .into_iter()
        .filter(|sample| sample.tint_index == 1)
        .map(|sample| sample.weight)
        .sum();
    assert!(blue_gamma > 0.0 && blue_gamma < 1.0);
    let expected = liquid_expected_tint(&record);
    assert!(
        expected[0] + 1.0e-4 < 1.0 - blue_gamma,
        "mixed red must be converted from gamma to linear"
    );
    assert!(
        expected[2] + 1.0e-4 < blue_gamma,
        "mixed blue must be converted from gamma to linear"
    );
    assert_eq!(expected[1], 0.0);
    assert!(
        (expected[3] - (1.0 - 0.375 * blue_gamma)).abs() < 1.0e-6,
        "RGB transfer must preserve blended opacity"
    );
}

/// Encodes a biome-one section whose absent neighbours contribute biome zero.
fn liquid_biome_record() -> meshing::PackedBiomeRecord {
    let storage =
        world::DecodedBiomeColumn::decode(0, 1, &[1, 2], &world::RawBiomeIds { default_biome: 0 })
            .storage(0)
            .unwrap();
    let record = meshing::PackedBiomeRecord::from_storage(&storage, |id| id);
    assert_eq!(record.uniform_tint_index(), None);
    record
}

const CUBE_WITNESS: &str = r#"
@compute @workgroup_size(1) fn witness() {
    let quad = cube_quad(1u, 1u);
    results[0] = vec4(vec3<u32>(quad.local_origin), quad.face);
    results[1] = vec4(u32(quad.width), u32(quad.height), quad.lighting_record_index, quad.selected_material_id);
    results[2] = bitcast<vec4<u32>>(quad.chunk_origin);
    for (var corner = 0u; corner < 4u; corner++) {
        results[3][corner] = cube_light_sample(quad.lighting_record_index, corner);
        results[4][corner] = sealed_cube_vertex(4u + corner, 1u, 0.0).biome_record;
    }
}
"#;

const MODEL_WITNESS: &str = r#"
@group(0) @binding(29) var<uniform> query: vec4<u32>;
@compute @workgroup_size(1) fn witness() {
    let quad = model_quad(query.x, 0u);
    results[0].x = quad.valid;
    if (quad.valid != 0u) {
        results[0] = vec4(1u, quad.material_id, quad.selected_material_id, quad.quad_flags);
        results[1] = vec4(vec3<u32>(quad.block_position), u32(quad.chunk_origin.w));
        for (var corner = 0u; corner < 4u; corner++) {
            results[2][corner] = model_light_sample(quad, corner);
        }
    }
    for (var corner = 0u; corner < 4u; corner++) {
        let vertex = model_vertex(corner, query.x);
        if (quad.valid != 0u) {
            let flags = vertex.visibility.x;
            let two_sided = select(0u, 1u, (flags & MODEL_TWO_SIDED) != 0u);
            results[3u + corner] = vec4(flags & ~MODEL_TWO_SIDED, two_sided, vertex.biome_record, 0u);
        }
        else { results[3u + corner] = bitcast<vec4<u32>>(vertex.clip_position); }
    }
}
"#;

const MODEL_POSITION_WITNESS: &str = r#"
@compute @workgroup_size(1) fn witness() {
    var quad: ModelQuad;
    quad.template_quad_base = 4u;
    for (var corner = 0u; corner < 4u; corner++) {
        results[corner] = bitcast<vec4<u32>>(vec4(raw_model_position(quad, corner), 0.0));
    }
}
"#;

const MODEL_SHADE_WITNESS: &str = r#"
@compute @workgroup_size(1) fn witness(@builtin(global_invocation_id) id: vec3<u32>) {
    let vertex = model_vertex(0u, id.x);
    results[id.x] = vec4(bitcast<u32>(vertex.native_ao_face), vertex.visibility.x & MODEL_VISIBLE, 0u, 0u);
}
"#;

const MODEL_PATCH_SHADE_WITNESS: &str = r#"
/// Reads whole and cropped vertices through the production lighting path.
@compute @workgroup_size(1) fn witness(@builtin(global_invocation_id) id: vec3<u32>) {
    let vertex = model_vertex(id.x % 4u, id.x / 4u);
    results[id.x] = bitcast<vec4<u32>>(vec4(vertex.native_light_levels, 0.0, vertex.native_ao_face));
}
"#;

const LIQUID_WITNESS: &str = r#"
@compute @workgroup_size(1) fn witness(@builtin(global_invocation_id) id: vec3<u32>) {
    let record = 1u + id.x / 4u;
    let corner = id.x % 4u;
    let decoded = liquid_record_corner(record, corner);
    let vertex = vertex_for_record(record, corner);
    let base = id.x * 4u;
    results[base] = vec4(decoded.block_coordinate, decoded.selected_material_id);
    results[base + 1u] = bitcast<vec4<u32>>(decoded.chunk_origin);
    results[base + 2u] = vec4(decoded.light_sample, vertex.depth_write_route, vertex.two_sided, 0u);
    results[base + 3u] = bitcast<vec4<u32>>(vec4(vertex.face_tint, vertex.water_alpha));
}
"#;
