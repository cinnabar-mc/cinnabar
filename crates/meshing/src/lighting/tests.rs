use std::cell::Cell;

use super::{
    CellInputs, HALO_VOLUME, LightingInputs, MeshLightSample, QuadLightingPath, bake_quad,
    bake_quad_with, halo_index,
};
use crate::Face;

/// Cells read whole; per-input reads count separately, so a bake's reads are visible.
struct CountedReads {
    solid: fn([i32; 3]) -> bool,
    cells: Cell<usize>,
    single: Cell<usize>,
}

impl LightingInputs for CountedReads {
    fn occludes(&self, coordinate: [i32; 3]) -> bool {
        self.single.set(self.single.get() + 1);
        (self.solid)(coordinate)
    }

    fn sample(&self, _coordinate: [i32; 3]) -> MeshLightSample {
        self.single.set(self.single.get() + 1);
        MeshLightSample::try_new(4, 9).unwrap()
    }

    fn cell(&self, coordinate: [i32; 3]) -> CellInputs {
        self.cells.set(self.cells.get() + 1);
        let solid = (self.solid)(coordinate);
        CellInputs {
            occludes: solid,
            shade_darkened: solid,
            light: MeshLightSample::try_new(4, 9).unwrap(),
        }
    }
}

/// A face reads each of its four side cells once, shared by the two corners beside it, and
/// each corner's diagonal unless both sides block it; the face reads its own block, light
/// origin and outward shade once rather than per corner.
#[test]
fn bake_reads_each_corner_cell_once() {
    let positions = [[0, 256, 0], [256, 256, 0], [256, 256, 256], [0, 256, 256]];
    let open = CountedReads {
        solid: |_| false,
        cells: Cell::new(0),
        single: Cell::new(0),
    };
    bake_quad(&open, [0, 0, 0], Face::PositiveY, positions, false);
    assert_eq!(open.cells.get(), 4 + 4);
    assert_eq!(open.single.get(), 3);

    // Solid on both sides of every corner: the diagonal reuses a side.
    let walled = CountedReads {
        solid: |[x, y, z]| y == 1 && (x != 0 || z != 0),
        cells: Cell::new(0),
        single: Cell::new(0),
    };
    bake_quad(&walled, [0, 0, 0], Face::PositiveY, positions, false);
    assert_eq!(walled.cells.get(), 4);
}

/// A log to the west (opaque, unlit) beside an open cell lit at block 9, sky 12.
struct VineOnLog {
    own_solid: bool,
}

impl LightingInputs for VineOnLog {
    fn occludes(&self, coordinate: [i32; 3]) -> bool {
        coordinate[0] < 0 || (coordinate == [0, 0, 0] && self.own_solid)
    }

    fn sample(&self, coordinate: [i32; 3]) -> MeshLightSample {
        if coordinate[0] < 0 {
            MeshLightSample::try_new(0, 0).unwrap()
        } else {
            MeshLightSample::try_new(9, 12).unwrap()
        }
    }
}

// A model face against an opaque neighbour reads its own cell instead of the dark neighbour.
#[test]
fn attached_model_face_samples_its_own_cell() {
    let positions = [[0, 0, 0], [0, 0, 256], [0, 256, 256], [0, 256, 0]];
    let attached = bake_quad_with(
        &VineOnLog { own_solid: false },
        [0, 0, 0],
        Face::NegativeX,
        positions,
        QuadLightingPath::Template,
        false,
    );
    let plain = bake_quad(
        &VineOnLog { own_solid: true },
        [0, 0, 0],
        Face::NegativeX,
        positions,
        false,
    );
    assert_eq!(attached.samples()[0] & 0xff, 9 | (12 << 4));
    assert_eq!(plain.samples()[0] & 0xff, 0);
}

/// The memo covers exactly the one-block halo; anything else takes the direct path.
#[test]
fn halo_index_covers_only_the_one_block_halo() {
    assert_eq!(halo_index([-1, -1, -1]), Some(0));
    assert_eq!(halo_index([16, 16, 16]), Some(HALO_VOLUME - 1));
    for outside in [[-2, 0, 0], [0, 17, 0], [0, 0, i32::MAX], [i32::MIN, 0, 0]] {
        assert_eq!(halo_index(outside), None, "{outside:?}");
    }
}
