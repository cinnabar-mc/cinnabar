//! `uv_lock`: keeps a face's texture upright while the block's transformation turns the face.
//!
//! The face orientation determines its UV adjustment for each combination of quarter turns.

use block_transform::rotation::rotate_quarter;
use protocol::CustomVisualComponents;

use super::{
    geometry::{Cube, FaceQuad, face_corners},
    quads::rotate_face,
};

/// Largest side difference native treats as square, in texture widths.
const SQUARE_TOLERANCE: f32 = 1.2e-7;

/// Applies the geometry's lock to the named bone's face before quantization.
pub(super) fn apply(
    quad: &mut FaceQuad,
    cube: &Cube,
    texture_size: [f32; 2],
    components: &CustomVisualComponents,
) {
    if components.geometry_uv_lock.locks(&cube.bone)
        && let Some(transform) = components.transformation
    {
        lock(quad, cube, transform.rotation, texture_size);
    }
}

/// Locks one face of `cube` against quarter turns about X, then Y, then Z.
///
/// A square rectangle turns its corners in place; any other turns about the texture's centre.
/// Box UVs lock only on cubes whose sides are all equal.
fn lock(quad: &mut FaceQuad, cube: &Cube, turns: [i32; 3], texture_size: [f32; 2]) {
    if !cube.per_face_uv {
        let side = |axis: usize| cube.max[axis] - cube.min[axis];
        if (side(0) - side(1)).abs() > 1e-4 || (side(0) - side(2)).abs() > 1e-4 {
            return;
        }
    }
    let turn = native_turn(quad.face, turns, cube.per_face_uv);
    if turn == 0 {
        return;
    }
    let span: [f32; 2] = std::array::from_fn(|axis| {
        ((quad.uvs[2][axis] - quad.uvs[0][axis]) / texture_size[axis]).abs()
    });
    if (span[0] - span[1]).abs() <= SQUARE_TOLERANCE {
        quad.uvs.rotate_left(turn);
        return;
    }
    // A mirrored UV rectangle winds in the opposite direction from the face.
    // Reverse the texture-space turn to keep the corner order used for square UVs.
    let [origin, next, _, previous] = quad.uvs;
    let [au, av] = [next[0] - origin[0], next[1] - origin[1]];
    let [bu, bv] = [previous[0] - origin[0], previous[1] - origin[1]];
    let turn = if au * bv > av * bu { 4 - turn } else { turn };
    for uv in &mut quad.uvs {
        let [u, v] = [uv[0] / texture_size[0], uv[1] / texture_size[1]];
        let turned = match turn {
            1 => [v, 1.0 - u],
            2 => [1.0 - u, 1.0 - v],
            3 => [1.0 - v, u],
            _ => [u, v],
        };
        *uv = [turned[0] * texture_size[0], turned[1] * texture_size[1]];
    }
    // The carrier stores unsigned coordinates. Translate the whole rectangle together
    // to keep its span and sampling across texture boundaries.
    for (axis, size) in texture_size.into_iter().enumerate() {
        let lowest = quad
            .uvs
            .iter()
            .map(|uv| uv[axis])
            .fold(f32::INFINITY, f32::min);
        let shift = -(lowest / size).floor().min(0.0) * size;
        for uv in &mut quad.uvs {
            uv[axis] += shift;
        }
    }
}

/// Quarter turns that restore the texture of `face` once `turns` move it to another side.
fn native_turn(face: usize, turns: [i32; 3], per_face_uv: bool) -> usize {
    // Which rectangle corner (top-left, then counter-clockwise) each face's first vertex holds
    // in the orientation native keeps; box UVs start their up face at the opposite corner.
    let first = [1, 2, 1, if per_face_uv { 0 } else { 2 }, 2, 1];
    let mut corner = face_corners(face, [-1; 3], [1; 3])[0];
    for (axis, turns) in turns.into_iter().enumerate() {
        for _ in 0..turns.rem_euclid(4) {
            corner = rotate_quarter(corner, axis);
        }
    }
    let side = rotate_face(face, turns);
    let vertex = face_corners(side, [-1; 3], [1; 3])
        .iter()
        .position(|candidate| *candidate == corner)
        .unwrap_or(0);
    (first[side] + vertex + 4 - first[face]) % 4
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows of the native table by X, Y and Z turns, reordered to west, east, down, up, north, south.
    #[test]
    fn turns_match_the_native_table() {
        let rows = [
            ([0, 0, 0], [0, 0, 0, 0, 0, 0], [0, 0, 0, 0, 0, 0]),
            ([0, 0, 1], [1, 1, 1, 1, 3, 1], [1, 3, 1, 3, 3, 1]),
            ([0, 1, 0], [0, 0, 3, 1, 0, 0], [0, 0, 3, 1, 0, 0]),
            ([1, 0, 0], [3, 1, 2, 0, 2, 0], [3, 1, 2, 2, 0, 0]),
            ([2, 0, 0], [2, 2, 0, 0, 2, 2], [2, 2, 2, 2, 2, 2]),
            ([1, 2, 3], [2, 0, 1, 1, 3, 1], [2, 2, 1, 3, 3, 1]),
        ];
        for (turns, per_face, boxed) in rows {
            assert_eq!(
                [0, 1, 2, 3, 4, 5].map(|face| native_turn(face, turns, true)),
                per_face,
                "{turns:?}"
            );
            assert_eq!(
                [0, 1, 2, 3, 4, 5].map(|face| native_turn(face, turns, false)),
                boxed,
                "{turns:?}"
            );
        }
    }
}
