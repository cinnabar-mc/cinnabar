//! The static triangles that draw one full, level 16x16 water section as a single instance.
//!
//! The border keeps one vertex per block edge, so it meets a neighbour's separate faces at
//! identical positions. `sheet_position` in `liquid.wesl` places the same vertices.

/// Blocks, and so border edges, along one side of a section.
const SIDE: u32 = world::SUB_CHUNK_SIDE as u32;
/// Border vertices, clockwise seen from above from the north-west corner.
const BORDER: u32 = 4 * SIDE;
/// First sheet vertex index; indices below it name an ordinary quad's corners.
pub(super) const WATER_SHEET_FIRST_VERTEX: u32 = 4;
/// First of the four vertices one block inside the corners, in the border's order.
const INNER: u32 = WATER_SHEET_FIRST_VERTEX + BORDER;
/// One triangle per border edge, one per inner side and two in the middle.
const TRIANGLES: usize = BORDER as usize + 4 + 2;

/// Triangle list of the sheet, wound like an ordinary liquid top.
pub(super) const WATER_SHEET_INDICES: [u32; TRIANGLES * 3] = sheet_indices();

/// Fans each border half to its nearest inner corner, then closes the middle.
const fn sheet_indices() -> [u32; TRIANGLES * 3] {
    let mut indices = [0; TRIANGLES * 3];
    let mut triangle = 0;
    let mut side = 0;
    while side < 4 {
        let (near, far) = (INNER + side, INNER + (side + 1) % 4);
        let mut edge = side * SIDE;
        while edge < (side + 1) * SIDE {
            let apex = if edge % SIDE < SIDE / 2 { near } else { far };
            let corners = [
                WATER_SHEET_FIRST_VERTEX + edge,
                WATER_SHEET_FIRST_VERTEX + (edge + 1) % BORDER,
                apex,
            ];
            set_triangle(&mut indices, triangle, corners);
            triangle += 1;
            edge += 1;
        }
        let middle = WATER_SHEET_FIRST_VERTEX + side * SIDE + SIDE / 2;
        set_triangle(&mut indices, triangle, [near, middle, far]);
        triangle += 1;
        side += 1;
    }
    set_triangle(&mut indices, triangle, [INNER, INNER + 1, INNER + 2]);
    set_triangle(&mut indices, triangle + 1, [INNER, INNER + 2, INNER + 3]);
    indices
}

/// Writes triangle number `triangle` of the list.
const fn set_triangle(indices: &mut [u32; TRIANGLES * 3], triangle: usize, corners: [u32; 3]) {
    indices[triangle * 3] = corners[0];
    indices[triangle * 3 + 1] = corners[1];
    indices[triangle * 3 + 2] = corners[2];
}

/// Section-local `[x, z]` of a sheet vertex index: the CPU mirror of `liquid.wesl`.
#[cfg(test)]
pub(super) fn sheet_position(index: u32) -> [u32; 2] {
    let vertex = index - WATER_SHEET_FIRST_VERTEX;
    if vertex >= BORDER {
        return [[1, 1], [SIDE - 1, 1], [SIDE - 1, SIDE - 1], [1, SIDE - 1]]
            [(vertex - BORDER) as usize];
    }
    let along = vertex % SIDE;
    match vertex / SIDE {
        0 => [along, 0],
        1 => [SIDE, along],
        2 => [SIDE - along, SIDE],
        _ => [0, SIDE - along],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    /// Twice the signed area of a triangle; positive for the winding of a liquid top.
    fn doubled_area(corners: [[u32; 2]; 3]) -> i32 {
        let [a, b, c] = corners.map(|corner| corner.map(|axis| axis as i32));
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    }

    /// Every sheet triangle's corners.
    fn triangles() -> impl Iterator<Item = [[u32; 2]; 3]> {
        WATER_SHEET_INDICES
            .as_chunks::<3>()
            .0
            .iter()
            .map(|corners| corners.map(sheet_position))
    }

    #[test]
    fn sheet_covers_the_section_once_with_one_winding() {
        assert_eq!(WATER_SHEET_INDICES.len(), 210);
        let vertices: BTreeSet<_> = WATER_SHEET_INDICES.into_iter().collect();
        assert!(vertices.into_iter().eq(4..72), "68 vertices, all used");
        // A liquid top's corners run NW, NE, SE.
        assert_eq!(doubled_area([[0, 0], [1, 0], [1, 1]]), 1);
        assert!(triangles().all(|corners| doubled_area(corners) > 0));
        // Consistent winding and paired inner edges leave no overlap for this area to hide.
        assert_eq!(triangles().map(doubled_area).sum::<i32>(), 2 * 256);
    }

    #[test]
    fn sheet_border_has_every_block_edge_and_inner_edges_pair_up() {
        let mut edges = BTreeMap::<_, Vec<_>>::new();
        for [a, b, c] in triangles() {
            for (from, to) in [(a, b), (b, c), (c, a)] {
                edges
                    .entry((from.min(to), from.max(to)))
                    .or_default()
                    .push(from < to);
            }
        }
        let on_border = |[a, b]: [[u32; 2]; 2]| {
            (0..2).any(|axis| a[axis] == b[axis] && (a[axis] == 0 || a[axis] == SIDE))
        };
        let mut border = 0;
        for ((from, to), directions) in edges {
            if on_border([from, to]) {
                border += 1;
                assert_eq!(directions.len(), 1);
                assert_eq!(from[0].abs_diff(to[0]) + from[1].abs_diff(to[1]), 1);
            } else {
                // Neighbouring triangles walk their shared edge in opposite directions.
                assert_eq!(directions.len(), 2, "{from:?} to {to:?}");
                assert_ne!(directions[0], directions[1]);
            }
        }
        assert_eq!(border, 64);
    }
}
