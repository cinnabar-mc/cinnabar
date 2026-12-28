//! `uv_lock`: keeps a face's texture upright while the block's transformation turns the face.
//!
//! Reference: `Minecraft.Windows.exe` 1.26.71, the per-face lock at RVA `0x7affe90` and its
//! table of 64 turn combinations, which `native_turn` reproduces from the faces' orientation.

use block_transform::rotation::rotate_quarter;

use super::{
    geometry::{Cube, FaceQuad, face_corners},
    quads::rotate_face,
};

/// Largest side difference native treats as square, in texture widths.
const SQUARE_TOLERANCE: f32 = 1.2e-7;

/// Locks one face of `cube` against quarter turns about X, then Y, then Z.
///
/// A square rectangle turns its corners in place; any other turns about the texture's centre.
/// Box UVs lock only on cubes whose sides are all equal.
pub(super) fn lock(quad: &mut FaceQuad, cube: &Cube, turns: [i32; 3], texture_size: [f32; 2]) {
    if !cube.per_face_uv {
        let side = |axis: usize| cube.max[axis] - cube.min[axis];
        if (side(0) - side(1)).abs() > 1e-4 || (side(0) - side(2)).abs() > 1e-4 {
            return;
        }
    }
    let turn = native_turn(quad.face, turns, cube.per_face_uv);
    let span: [f32; 2] = std::array::from_fn(|axis| {
        ((quad.uvs[2][axis] - quad.uvs[0][axis]) / texture_size[axis]).abs()
    });
    if (span[0] - span[1]).abs() <= SQUARE_TOLERANCE {
        quad.uvs.rotate_left(turn);
        return;
    }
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
}

/// Quarter turns that restore the texture of `face` once `turns` move it to another side.
fn native_turn(face: usize, turns: [i32; 3], per_face_uv: bool) -> usize {
    // Which rectangle corner (top-left, then counter-clockwise) each face's first vertex holds
    // in the orientation native keeps; box UVs start their up face at the opposite corner.
    let first = [1, 2, 1, if per_face_uv { 0 } else { 2 }, 2, 1];
    let mut corner = face_corners(face, [-1; 3], [1; 3])[0];
    for (axis, turns) in turns.into_iter().enumerate() {
        for _ in 0..turns {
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
