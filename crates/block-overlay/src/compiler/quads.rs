//! Places geometry faces in the block and encodes them as carrier model quads.

use assets::{MODEL_QUAD_FLAG_TWO_SIDED, ModelQuad};
use protocol::CustomVisualComponents;

use super::{
    FULL_BLOCK, FULL_BLOCK_V1,
    geometry::{FaceQuad, Geometry},
};

/// Maps a face through quarter-turn rotations applied X, then Y, then Z.
pub(super) fn rotate_face(face: usize, rotation: [i32; 3]) -> usize {
    let mut normal = FACE_NORMALS[face];
    for (axis, turns) in rotation.into_iter().enumerate() {
        for _ in 0..turns.rem_euclid(4) {
            normal = block_transform::rotation::rotate_quarter(normal, axis);
        }
    }
    FACE_NORMALS
        .iter()
        .position(|candidate| *candidate == normal)
        .unwrap_or(face)
}

pub(super) fn rotate_face_inverse(face: usize, rotation: [i32; 3]) -> usize {
    (0..6)
        .find(|&source| rotate_face(source, rotation) == face)
        .unwrap_or(face)
}

const FACE_NORMALS: [[i32; 3]; 6] = [
    [-1, 0, 0],
    [1, 0, 0],
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
];

/// Quarter turns about the block centre leave a unit cube's boundary unchanged.
pub(super) fn preserves_unit_cube(components: &CustomVisualComponents) -> bool {
    components
        .transformation
        .is_none_or(|transform| transform.preserves_unit_cube())
}

/// Applies the block transformation about the block centre and converts to
/// carrier fixed point: 1/256 block positions and 1/4096 tile UVs.
pub(super) fn quantize(
    quad: &FaceQuad,
    geometry: &Geometry,
    components: &CustomVisualComponents,
    material: u32,
    two_sided: bool,
) -> Option<ModelQuad> {
    let transform = components.transformation;
    let mut positions = [[0i16; 3]; 4];
    for (slot, corner) in positions.iter_mut().zip(quad.positions) {
        let mut point = corner.map(|value| value - 8.0);
        if let Some(transform) = transform {
            point = transform.apply(point);
        }
        for axis in 0..3 {
            let fixed = ((point[axis] + 8.0) * 16.0).round();
            if !fixed.is_finite() || fixed.abs() > f32::from(i16::MAX) {
                return None;
            }
            slot[axis] = fixed as i16;
        }
    }
    let mut uvs = [[0u16; 2]; 4];
    for (slot, uv) in uvs.iter_mut().zip(quad.uvs) {
        for axis in 0..2 {
            let fixed = (uv[axis] / geometry.texture_size[axis] * 4096.0).round();
            slot[axis] = fixed.clamp(0.0, f32::from(u16::MAX)) as u16;
        }
    }
    if quad.rotated {
        let sided = if two_sided {
            MODEL_QUAD_FLAG_TWO_SIDED
        } else {
            0
        };
        return Some(ModelQuad {
            positions,
            uvs,
            material,
            flags: nearest_face(&positions).map_or(0, |face| MODEL_FACE_FLAGS[face]) | sided,
        });
    }
    let face = rotate_face(
        quad.face,
        transform.map_or([0; 3], |transform| transform.rotation),
    );
    let normal = FACE_NORMALS[face];
    let axis = normal
        .iter()
        .position(|&component| component != 0)
        .unwrap_or(0);
    let boundary = if normal[axis] < 0 { 0 } else { 256 };
    // Only a quad lying wholly within the neighbour's face can be hidden by that neighbour.
    let on_boundary = positions.iter().all(|corner| {
        (0..3).all(|other| {
            let value = i32::from(corner[other]);
            if other == axis {
                value == boundary
            } else {
                (0..=256).contains(&value)
            }
        })
    });
    let face_flag = MODEL_FACE_FLAGS[face];
    // Displaced surfaces can be exposed beside an undisplaced neighbour.
    let mut flags = face_flag
        | if on_boundary && components.random_offset.is_none() {
            face_flag << 4
        } else {
            0
        };
    if two_sided {
        flags |= MODEL_QUAD_FLAG_TWO_SIDED;
    }
    if matches!(
        components.geometry.as_deref(),
        None | Some(FULL_BLOCK | FULL_BLOCK_V1)
    ) && components
        .random_offset
        .is_none_or(block_transform::random_offset::RandomOffsetComponent::is_always_zero)
        && preserves_unit_cube(components)
    {
        flags |= assets::MODEL_QUAD_FLAG_CUBE_LIGHTING;
    }
    Some(ModelQuad {
        positions,
        uvs,
        material,
        flags,
    })
}

/// The block face a turned quad looks towards most, which its light is sampled across.
pub(super) fn nearest_face(positions: &[[i16; 3]; 4]) -> Option<usize> {
    let edge = |corner: usize| -> [i64; 3] {
        std::array::from_fn(|axis| {
            i64::from(positions[corner][axis]) - i64::from(positions[0][axis])
        })
    };
    let (a, b) = (edge(1), edge(3));
    let normal = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let towards = |face: usize| -> i64 {
        (0..3)
            .map(|axis| normal[axis] * i64::from(FACE_NORMALS[face][axis]))
            .sum()
    };
    (0..FACE_NORMALS.len())
        .max_by_key(|&face| towards(face))
        .filter(|&face| towards(face) > 0)
}

/// Model quad face codes (`1..=6` = down/up/west/east/north/south) by face index.
pub(super) const MODEL_FACE_FLAGS: [u32; 6] = [3, 4, 1, 2, 5, 6];
