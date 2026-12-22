use crate::{Face, FaceConnectivity, SIDE};

/// Every face bit of a touched-faces set, one bit per [`Face::index`].
const ALL_FACES: u8 = (1 << Face::ALL.len()) - 1;

/// The voxels of a vertical column that lie on the section's bottom and top faces.
const COLUMN_ENDS: u16 = 1 | (1 << (SIDE - 1));

/// Faces of the section joined through voxels that do not fully occlude. `occluders` holds a
/// column per `[x][z]` with bit `y` set where the voxel fully occludes.
///
/// Fills whole vertical runs of open voxels at a time, starting only from the section's surface,
/// since a component that never reaches it joins nothing. A component touching all six faces
/// connects every pair, so the fill stops there.
pub(crate) fn cave_connectivity(occluders: &[[u64; SIDE]; SIDE]) -> FaceConnectivity {
    let mut open = [0_u16; SIDE * SIDE];
    for (open, occluders) in open.iter_mut().zip(occluders.as_flattened()) {
        *open = !(*occluders as u16);
    }
    if open == [0; SIDE * SIDE] {
        return FaceConnectivity::none();
    }

    let mut connectivity = FaceConnectivity::none();
    // Open voxels the fill has reached but not expanded. A column is stacked only while it has
    // some, so the stack never outgrows the columns.
    let mut pending = [0_u16; SIDE * SIDE];
    let mut stack = [0_u8; SIDE * SIDE];

    for seed in 0..SIDE * SIDE {
        let sides = column_side_faces(seed);
        let surface = if sides == 0 { COLUMN_ENDS } else { u16::MAX };
        loop {
            let seeds = open[seed] & surface;
            if seeds == 0 {
                break;
            }
            pending[seed] = seeds.isolate_lowest_one();
            stack[0] = seed as u8;
            let mut len = 1;
            let mut touched = 0_u8;

            while len != 0 {
                len -= 1;
                let column = usize::from(stack[len]);
                let runs = open_runs(open[column], std::mem::take(&mut pending[column]));
                open[column] &= !runs;
                touched |= column_side_faces(column) | column_end_faces(runs);
                if touched == ALL_FACES {
                    return FaceConnectivity::all();
                }

                for neighbour in adjacent_columns(column).into_iter().flatten() {
                    let reached = runs & open[neighbour];
                    if reached == 0 {
                        continue;
                    }
                    if pending[neighbour] == 0 {
                        stack[len] = neighbour as u8;
                        len += 1;
                    }
                    pending[neighbour] |= reached;
                }
            }
            connectivity.connect_touched_faces(touched);
        }
    }
    connectivity
}

/// The whole runs of consecutive `open` bits that contain a bit of `seeds`, a subset of `open`.
const fn open_runs(open: u16, seeds: u16) -> u16 {
    let (mut up, mut down) = (seeds, seeds);
    let (mut up_open, mut down_open) = (open, open);
    let mut shift = 1;
    while shift < SIDE {
        up |= up_open & (up << shift);
        up_open &= up_open << shift;
        down |= down_open & (down >> shift);
        down_open &= down_open >> shift;
        shift *= 2;
    }
    up | down
}

/// Side faces that every voxel of the column at `x * SIDE + z` lies on.
const fn column_side_faces(column: usize) -> u8 {
    let (x, z) = (column / SIDE, column % SIDE);
    ((x == 0) as u8) << Face::NegativeX.index()
        | ((x == SIDE - 1) as u8) << Face::PositiveX.index()
        | ((z == 0) as u8) << Face::NegativeZ.index()
        | ((z == SIDE - 1) as u8) << Face::PositiveZ.index()
}

/// Bottom and top faces that the column's voxels at `bits` lie on.
const fn column_end_faces(bits: u16) -> u8 {
    ((bits & 1 != 0) as u8) << Face::NegativeY.index()
        | ((bits & (1 << (SIDE - 1)) != 0) as u8) << Face::PositiveY.index()
}

fn adjacent_columns(column: usize) -> [Option<usize>; 4] {
    let (x, z) = (column / SIDE, column % SIDE);
    [
        (x > 0).then(|| column - SIDE),
        (x + 1 < SIDE).then_some(column + SIDE),
        (z > 0).then(|| column - 1),
        (z + 1 < SIDE).then_some(column + 1),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    type Columns = [[u64; SIDE]; SIDE];

    fn occluders(open: impl Fn([usize; 3]) -> bool) -> Columns {
        std::array::from_fn(|x| {
            std::array::from_fn(|z| {
                (0..SIDE)
                    .filter(|&y| !open([x, y, z]))
                    .fold(0, |column, y| column | 1 << y)
            })
        })
    }

    fn connectivity_through(open: impl Fn([usize; 3]) -> bool) -> FaceConnectivity {
        cave_connectivity(&occluders(open))
    }

    /// Reference answer: floods one voxel at a time from every open voxel.
    fn voxel_walk(occluders: &Columns) -> FaceConnectivity {
        let mut open: Vec<bool> = (0..SIDE * SIDE * SIDE)
            .map(|voxel| occluders[voxel >> 8][voxel >> 4 & 15] >> (voxel & 15) & 1 == 0)
            .collect();
        let mut connectivity = FaceConnectivity::none();
        let mut stack = Vec::new();
        for seed in 0..open.len() {
            if !std::mem::take(&mut open[seed]) {
                continue;
            }
            stack.push(seed);
            let mut touched = 0;
            while let Some(voxel) = stack.pop() {
                for (stride, negative, positive) in [
                    (256, Face::NegativeX, Face::PositiveX),
                    (16, Face::NegativeZ, Face::PositiveZ),
                    (1, Face::NegativeY, Face::PositiveY),
                ] {
                    let axis = voxel / stride % SIDE;
                    if axis == 0 {
                        touched |= 1 << negative.index();
                    } else if std::mem::take(&mut open[voxel - stride]) {
                        stack.push(voxel - stride);
                    }
                    if axis == SIDE - 1 {
                        touched |= 1 << positive.index();
                    } else if std::mem::take(&mut open[voxel + stride]) {
                        stack.push(voxel + stride);
                    }
                }
            }
            connectivity.connect_touched_faces(touched);
        }
        connectivity
    }

    fn assert_matches_voxel_walk(open: impl Fn([usize; 3]) -> bool, case: &dyn std::fmt::Debug) {
        let occluders = occluders(open);
        assert_eq!(
            cave_connectivity(&occluders),
            voxel_walk(&occluders),
            "{case:?}"
        );
    }

    fn next_random(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    /// Faces each walk joins, for occupancy patterns whose components are known.
    #[test]
    fn walk_joins_exactly_the_faces_each_open_component_touches() {
        assert!(connectivity_through(|_| true).is_all_connected());
        assert!(connectivity_through(|_| false).is_empty());

        let wall = connectivity_through(|[x, _, _]| x != 8);
        assert!(!wall.is_connected(Face::NegativeX, Face::PositiveX));
        for side in [
            Face::NegativeY,
            Face::PositiveY,
            Face::NegativeZ,
            Face::PositiveZ,
        ] {
            assert!(wall.is_connected(Face::NegativeX, side));
            assert!(wall.is_connected(Face::PositiveX, side));
        }

        let tunnel = connectivity_through(|[x, y, _]| x == 3 && y == 3);
        assert!(tunnel.is_connected(Face::NegativeZ, Face::PositiveZ));
        assert!(!tunnel.is_connected(Face::NegativeZ, Face::NegativeX));
        assert!(!tunnel.is_connected(Face::NegativeY, Face::PositiveY));

        // An open shell around a closed core still connects every face, whatever lies inside.
        let shell = connectivity_through(|[x, y, z]| {
            [x, y, z].iter().any(|&axis| axis == 0 || axis == SIDE - 1)
        });
        assert!(shell.is_all_connected());

        // An enclosed pocket touches no face and connects nothing.
        let pocket = connectivity_through(|[x, y, z]| (6..9).contains(&x) && y == 7 && z == 7);
        assert!(pocket.is_empty());
    }

    #[test]
    fn open_runs_match_a_single_step_fill_for_every_column() {
        for open in 0..=u16::MAX {
            for seeds in (0..SIDE)
                .map(|y| 1 << y)
                .chain([0x5555, 0x1248, 0x8421, u16::MAX])
                .map(|seeds| seeds & open)
            {
                let mut expected = seeds;
                loop {
                    let grown = (expected | expected << 1 | expected >> 1) & open;
                    if grown == expected {
                        break;
                    }
                    expected = grown;
                }
                assert_eq!(
                    open_runs(open, seeds),
                    expected,
                    "{open:#018b} {seeds:#018b}"
                );
            }
        }
    }

    /// Every way to open a 2x2x2 grid of blocks whose cuts sit against, next to or away from the
    /// section's faces, so components touch each combination of faces.
    #[test]
    fn matches_the_voxel_walk_for_every_coarse_grid() {
        for cuts in [[1, 1, 1], [15, 15, 15], [8, 1, 15], [15, 8, 1], [1, 15, 8]] {
            for pattern in 0..256_u32 {
                assert_matches_voxel_walk(
                    |voxel| {
                        let cell = (0..3).fold(0, |cell, axis| {
                            cell | usize::from(voxel[axis] >= cuts[axis]) << axis
                        });
                        pattern >> cell & 1 != 0
                    },
                    &(cuts, pattern),
                );
            }
        }
    }

    /// Every single voxel, open in a closed section and closed in a one-voxel-thick wall.
    #[test]
    fn matches_the_voxel_walk_for_every_single_voxel() {
        for voxel in 0..SIDE * SIDE * SIDE {
            let voxel = [voxel >> 8, voxel >> 4 & 15, voxel & 15];
            assert_matches_voxel_walk(|at| at == voxel, &("pocket", voxel));
        }
        for axis in 0..3 {
            for wall in [0, 1, 8, SIDE - 1] {
                for hole in 0..=SIDE * SIDE {
                    let hole = [hole >> 4, hole & 15];
                    assert_matches_voxel_walk(
                        |at| at[axis] != wall || [at[(axis + 1) % 3], at[(axis + 2) % 3]] == hole,
                        &("wall", axis, wall, hole),
                    );
                }
            }
        }
    }

    /// Densities on both sides of where random open voxels start to span the section, which is
    /// where components wind back through columns already filled.
    #[test]
    fn matches_the_voxel_walk_for_random_grids() {
        let mut state = 0x9e37_79b9_7f4a_7c15;
        for open_percent in [3, 12, 22, 28, 31, 34, 40, 55, 80, 97] {
            for round in 0..200 {
                let mut occluders = [[0_u64; SIDE]; SIDE];
                for column in occluders.as_flattened_mut() {
                    for y in 0..SIDE {
                        *column |= u64::from(next_random(&mut state) % 100 >= open_percent) << y;
                    }
                }
                assert_eq!(
                    cave_connectivity(&occluders),
                    voxel_walk(&occluders),
                    "{open_percent}% open, round {round}"
                );
            }
        }
    }

    /// Winding one-voxel tunnels through solid ground, up to several per section.
    #[test]
    fn matches_the_voxel_walk_for_random_tunnels() {
        let mut state = 0x2545_f491_4f6c_dd1d;
        for round in 0..1_000 {
            let mut occluders = [[u64::from(u16::MAX); SIDE]; SIDE];
            for _ in 0..=round % 5 {
                let mut at = [0; 3].map(|_: usize| next_random(&mut state) as usize % SIDE);
                for _ in 0..next_random(&mut state) % 200 {
                    occluders[at[0]][at[2]] &= !(1 << at[1]);
                    let step = next_random(&mut state) as usize;
                    let axis = &mut at[step % 3];
                    *axis = if step & 64 == 0 {
                        (*axis + 1).min(SIDE - 1)
                    } else {
                        axis.saturating_sub(1)
                    };
                }
            }
            assert_eq!(
                cave_connectivity(&occluders),
                voxel_walk(&occluders),
                "round {round}"
            );
        }
    }
}
