//! The far-terrain shader reads the quads the mesher packs.
use crate::{gpu_snapshot::Gpu, shader_source};
use far_terrain::{
    FACE_DOWN, FACE_NEGATIVE_X, FACE_NEGATIVE_Z, FACE_POSITIVE_X, FACE_POSITIVE_Z, FACE_UP,
    FarQuad, SpanLight, split_translucent_code,
};

const OUTPUT_BINDING: u32 = 28;
const RECORDS: usize = 6;
const WITNESS: &str = r#"
@group(0) @binding(28) var<storage, read_write> results: array<vec4<u32>>;
@compute @workgroup_size(1) fn witness(@builtin(global_invocation_id) id: vec3<u32>) {
    let quad = far_quad(quads[id.x]);
    let first = id.x * 6u;
    let normal = far_normal(quad.face);
    let opacity = translucent_opacity(quad.colour) * f32(1u << FAR_TERRAIN_QUAD_OPACITY_BITS);
    results[first] = vec4(quad.light, quad.colour, translucent_cell(quad.colour), u32(opacity));
    results[first + 1u] = bitcast<vec4<u32>>(vec4<i32>(vec4(normal, 0.0)));
    for (var corner = 0u; corner < 4u; corner++) {
        let at = far_corner(quad, corner);
        results[first + 2u + corner] = bitcast<vec4<u32>>(vec4<i32>(vec4(at, 0.0)));
    }
}
"#;

fn source() -> String {
    let production = shader_source::standalone(include_str!("../../src/far_terrain.wesl"), &[]);
    let bits = format!("{}u", far_terrain::QUAD_OPACITY_BITS);
    let witness = WITNESS.replace("FAR_TERRAIN_QUAD_OPACITY_BITS", &bits);
    format!("{production}\n{witness}")
}

/// The whole shader, bindings included, passes validation beside the witness.
#[test]
fn far_terrain_shader_validates() {
    let module = naga::front::wgsl::parse_str(&source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}

/// Every face keeps its light, colour, extent and translucent opacity, and winds toward its normal so culling
/// keeps the outside.
#[test]
fn packed_quads_unpack_to_outward_faces() {
    let Some(gpu) = Gpu::for_fixture("far terrain quads") else {
        return;
    };
    let quads: Vec<FarQuad> = [
        (FACE_UP, 7, 3, 70, 2047),
        (FACE_POSITIVE_X, 0, 7, -40, 0),
        (FACE_NEGATIVE_X, 0, 7, -40, 127),
        (FACE_POSITIVE_Z, 7, 0, -40, 128),
        (FACE_NEGATIVE_Z, 7, 0, -40, 1300),
        (FACE_DOWN, 7, 3, 70, 1),
    ]
    .into_iter()
    .map(|(face, width, length, bottom, colour)| FarQuad {
        face,
        x: 5,
        z: 57,
        width,
        length,
        top: 70,
        bottom,
        light: SpanLight::new(3, 14),
        colour,
    })
    .collect();
    let words: Vec<u32> = quads.iter().flat_map(|quad| quad.pack()).collect();
    let buffer = gpu.words(&words, wgpu::BufferUsages::STORAGE);
    let bindings = [wgpu::BindGroupEntry {
        binding: 1,
        resource: buffer.as_entire_binding(),
    }];
    let values = gpu.compute_readback(
        &source(),
        &bindings,
        OUTPUT_BINDING,
        quads.len() * RECORDS,
        quads.len() as u32,
    );
    for (quad, record) in quads.iter().zip(values.as_chunks::<RECORDS>().0) {
        assert_eq!(record[0][..2], [3 << 4 | 14, u32::from(quad.colour)]);
        let (cell, opacity) = split_translucent_code(quad.colour);
        let steps = (1 << far_terrain::QUAD_OPACITY_BITS) as f32;
        assert_eq!(record[0][2..], [cell as u32, (opacity * steps) as u32]);
        let point = |index: usize| [0, 1, 2].map(|axis| record[index][axis] as i32);
        let normal = point(1);
        let corners = [2, 3, 4, 5].map(point);
        let edge = |to: usize| [0, 1, 2].map(|axis| corners[to][axis] - corners[0][axis]);
        let (a, b) = (edge(1), edge(2));
        let cross = [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ];
        assert_eq!(cross.map(i32::signum), normal, "{quad:?} winds inward");
        let low = [0, 1, 2].map(|axis| corners.map(|corner| corner[axis]).into_iter().min());
        let high = [0, 1, 2].map(|axis| corners.map(|corner| corner[axis]).into_iter().max());
        let x = 5 + i32::from(quad.face == FACE_POSITIVE_X);
        let z = 57 + i32::from(quad.face == FACE_POSITIVE_Z);
        assert_eq!(low, [Some(x), Some(i32::from(quad.bottom)), Some(z)]);
        assert_eq!(
            high,
            [
                Some(x + quad.width as i32),
                Some(70),
                Some(z + quad.length as i32)
            ]
        );
    }
}

/// Every drawn cell reads its own column's row-major byte, including channel and row breaks.
#[test]
fn presentation_addresses_match_column_order_at_every_level() {
    use far_terrain::{
        COLUMN_SIDE,
        config::{LEVEL_COUNT, TILE_CELLS},
    };

    let Some(gpu) = Gpu::for_fixture("far terrain presentation") else {
        return;
    };
    let mut source = include_str!("../../src/far_terrain.wesl").to_owned();
    source.push_str(
        r#"
@group(0) @binding(28) var<storage, read_write> results: array<vec4<u32>>;
@compute @workgroup_size(1) fn witness(@builtin(global_invocation_id) id: vec3<u32>) {
    let area = FAR_TERRAIN_TILE_CELLS * FAR_TERRAIN_TILE_CELLS;
    let at = presentation_address(cell_at(id.x % area), id.x / area);
    results[id.x] = vec4(vec3<u32>(at), 0u);
}
"#,
    );
    let source = shader_source::standalone(&source, &[]);
    let area = TILE_CELLS * TILE_CELLS;
    let count = area * usize::from(LEVEL_COUNT);
    let values = gpu.compute_readback(&source, &[], OUTPUT_BINDING, count, count as u32);
    for (index, [x, y, channel, _]) in values.into_iter().enumerate() {
        let level = index / area;
        let column = |pos: usize| (pos << level) / COLUMN_SIDE;
        let expected =
            column(index % area / TILE_CELLS) * column(TILE_CELLS) + column(index % TILE_CELLS);
        assert!(channel < 4 && (x as usize) < TILE_CELLS);
        let texel = (y as usize - TILE_CELLS) * TILE_CELLS + x as usize;
        assert_eq!(texel * 4 + channel as usize, expected);
    }
}
