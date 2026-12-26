//! Declarative, visual-only coverage for axis-aligned model faces.
//!
//! Rules use network identities already resolved by the caller. They never alter world
//! storage, selection shapes, collision, or the separate destruction-overlay geometry.

use crate::Face;
use world::MeshNeighbourhood;

/// Packed draw ABI: low bits select one of the template's at most 32 quads.
pub const QUAD_INDEX_MASK: u32 = 31;
pub const TILE_SHIFT: u32 = 5;
pub const TILE_MASK: u32 = 15;
/// Tiles in the three-by-three face partition.
pub const TILE_COUNT: u32 = 9;
/// Coverage with every tile visible.
pub const ALL_TILES: u16 = (1 << TILE_COUNT) - 1;
pub const BORDER_SHIFT: u32 = 9;
pub const BORDER_MASK: u32 = 127;
/// Two bits of extra tiles along U, then two along V.
pub const SPAN_SHIFT: u32 = 16;
pub const DRAW_WORD_MASK: u32 = (1 << 20) - 1;
/// The most rectangles any coverage needs: four for a ring, five for a checkerboard.
pub(crate) const MAX_PATCHES: u64 = 5;
const _: () = assert!(assets::MAX_MODEL_TEMPLATE_QUADS <= QUAD_INDEX_MASK as usize + 1);

/// A three-by-three face partition, with independently visible corners, edges and centre.
/// Bits run along the face's positive U axis, then its positive V axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Coverage {
    pub tiles: u16,
    /// Width of each perimeter strip in 1/256-block units, in 1..=127.
    pub border: u8,
}

/// A rectangle of adjacent tiles within the three-by-three face partition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Patch {
    /// First tile along the face's positive U and V axes.
    pub start: [u32; 2],
    /// Tiles covered along U and V, at least one each.
    pub size: [u32; 2],
    /// Width of each perimeter strip in 1/256-block units, in 1..=127.
    pub border: u32,
}

impl Patch {
    /// The covered partition tiles.
    #[must_use]
    pub const fn tiles(self) -> u16 {
        let row = ((1 << self.size[0]) - 1) << self.start[0];
        let rows = [1, 1 | 1 << 3, 1 | 1 << 3 | 1 << 6][self.size[1] as usize - 1];
        (row * rows) << (3 * self.start[1])
    }

    /// Centre of the rectangle in block units along U and V.
    #[must_use]
    pub fn centre(self) -> [f32; 2] {
        let border = self.border as f32 / 256.0;
        let edges = [0.0, border, 1.0 - border, 1.0];
        std::array::from_fn(|axis| {
            let start = self.start[axis] as usize;
            (edges[start] + edges[start + self.size[axis] as usize]) * 0.5
        })
    }

    /// Packs the rectangle above the template quad index of a draw word.
    pub(crate) const fn pack(self) -> u32 {
        (self.start[0] + 3 * self.start[1]) << TILE_SHIFT
            | self.border << BORDER_SHIFT
            | (self.size[0] - 1) << SPAN_SHIFT
            | (self.size[1] - 1) << (SPAN_SHIFT + 2)
    }

    /// Reads a draw word's rectangle, or `None` when it is absent or malformed.
    pub(crate) const fn unpack(word: u32) -> Option<Self> {
        let tile = (word >> TILE_SHIFT) & TILE_MASK;
        let patch = Self {
            start: [tile % 3, tile / 3],
            size: [
                ((word >> SPAN_SHIFT) & 3) + 1,
                ((word >> (SPAN_SHIFT + 2)) & 3) + 1,
            ],
            border: (word >> BORDER_SHIFT) & BORDER_MASK,
        };
        if word <= DRAW_WORD_MASK
            && patch.border != 0
            && patch.start[0] + patch.size[0] <= 3
            && patch.start[1] + patch.size[1] <= 3
        {
            Some(patch)
        } else {
            None
        }
    }
}

impl Coverage {
    /// Splits the visible tiles into disjoint rectangles, ordered by their first tile.
    pub fn patches(self) -> impl Iterator<Item = Patch> {
        let mut remaining = self.tiles & ALL_TILES;
        std::iter::from_fn(move || {
            if remaining == 0 {
                return None;
            }
            let first = remaining.trailing_zeros();
            let mut patch = Patch {
                start: [first % 3, first / 3],
                size: [1, 1],
                border: u32::from(self.border),
            };
            for axis in 0..2 {
                while patch.start[axis] + patch.size[axis] < 3 {
                    let mut wider = patch;
                    wider.size[axis] += 1;
                    if wider.tiles() & !remaining != 0 {
                        break;
                    }
                    patch = wider;
                }
            }
            remaining &= !patch.tiles();
            Some(patch)
        })
    }
}

/// One relative neighbour test. Missing terrain never satisfies a test, even a negative one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeighbourCondition {
    /// Offset along face U, face V and the outward normal, each in -1..=1.
    pub offset: [i8; 3],
    pub present: bool,
}

/// Adds coverage when all relative neighbour tests hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverageClause {
    pub conditions: Vec<NeighbourCondition>,
    pub tiles: u16,
}

/// A caller-resolved selector and its face-local coverage policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceRule {
    /// Sorted network identities; members share a connection group.
    pub states: Vec<u32>,
    pub border: u8,
    pub clauses: Vec<CoverageClause>,
}

impl SurfaceRule {
    /// Rejects malformed partitions and offsets before admitting retained rules.
    pub fn validate(&self) -> bool {
        !self.states.is_empty()
            && self.states.windows(2).all(|pair| pair[0] < pair[1])
            && (1..=127).contains(&self.border)
            && self.clauses.iter().all(|clause| {
                clause.tiles & !ALL_TILES == 0
                    && clause.conditions.iter().all(|condition| {
                        condition.offset != [0; 3]
                            && condition
                                .offset
                                .iter()
                                .all(|value| (-1..=1).contains(value))
                    })
            })
    }

    /// Resolves coverage without changing the underlying block or texture.
    /// Unknown neighbours conservatively keep the entire face until terrain arrives.
    pub fn coverage(&self, neighbours: &mut Neighbours<'_, '_>, face: Face) -> Coverage {
        let mut tiles = 0;
        for clause in &self.clauses {
            let mut matches = true;
            for condition in &clause.conditions {
                let Some(present) = neighbours.matches(face_offset(face, condition.offset)) else {
                    return Coverage {
                        tiles: ALL_TILES,
                        border: self.border,
                    };
                };
                matches &= present == condition.present;
            }
            if matches {
                tiles |= clause.tiles;
            }
        }
        Coverage {
            tiles,
            border: self.border,
        }
    }
}

/// One block's neighbours tested against a rule's states, each read at most once for all faces.
pub struct Neighbours<'a, 'b> {
    neighbourhood: &'a MeshNeighbourhood<'b>,
    states: &'a [u32],
    coordinate: [i32; 3],
    air_network_id: u32,
    read: u32,
    present: u32,
    unknown: u32,
}

impl<'a, 'b> Neighbours<'a, 'b> {
    pub fn new(
        rule: &'a SurfaceRule,
        neighbourhood: &'a MeshNeighbourhood<'b>,
        coordinate: [i32; 3],
        air_network_id: u32,
    ) -> Self {
        Self {
            neighbourhood,
            states: &rule.states,
            coordinate,
            air_network_id,
            read: 0,
            present: 0,
            unknown: 0,
        }
    }

    /// Whether the neighbour at `offset` belongs to the rule, or `None` while it is not loaded.
    fn matches(&mut self, offset: [i32; 3]) -> Option<bool> {
        let bit = 1 << ((offset[0] + 1) * 9 + (offset[1] + 1) * 3 + offset[2] + 1);
        if self.read & bit == 0 {
            self.read |= bit;
            let position = std::array::from_fn(|axis| self.coordinate[axis] + offset[axis]);
            match self.neighbourhood.block_source(position) {
                Some((section, [x, y, z])) => {
                    let value = section
                        .runtime_id(0, x, y, z)
                        .unwrap_or(self.air_network_id);
                    if self.states.binary_search(&value).is_ok() {
                        self.present |= bit;
                    }
                }
                None => self.unknown |= bit,
            }
        }
        (self.unknown & bit == 0).then_some(self.present & bit != 0)
    }
}

/// Converts face-local offsets to block coordinates using the mesher's positive U/V axes.
fn face_offset(face: Face, [u, v, n]: [i8; 3]) -> [i32; 3] {
    let [u, v, n] = [u, v, n].map(i32::from);
    match face {
        Face::NegativeX => [-n, v, u],
        Face::PositiveX => [n, v, u],
        Face::NegativeY => [u, -n, v],
        Face::PositiveY => [u, n, v],
        Face::NegativeZ => [u, v, -n],
        Face::PositiveZ => [u, v, n],
    }
}

/// Accepts only complete, untransformed axis-aligned cell faces.
pub(crate) fn full_face(quad: &assets::ModelQuad) -> Option<Face> {
    let face = match quad.flags & assets::MODEL_QUAD_FLAG_FACE_MASK {
        1 => Face::NegativeY,
        2 => Face::PositiveY,
        3 => Face::NegativeX,
        4 => Face::PositiveX,
        5 => Face::NegativeZ,
        6 => Face::PositiveZ,
        _ => return None,
    };
    is_full_face(face, quad.positions).then_some(face)
}

/// Checks that the vertices occupy all four corners of the given cell face.
pub(crate) fn is_full_face(face: Face, positions: [[i16; 3]; 4]) -> bool {
    let normal = face_offset(face, [0, 0, 1]);
    let Some(axis) = normal.iter().position(|value| *value != 0) else {
        return false;
    };
    let plane = if normal[axis] > 0 { 256 } else { 0 };
    let mut seen = 0u8;
    for position in positions {
        if position[axis] != plane {
            return false;
        }
        let axes = match axis {
            0 => [1, 2],
            1 => [0, 2],
            _ => [0, 1],
        };
        let [u, v] = [position[axes[0]], position[axes[1]]];
        if ![0, 256].contains(&u) || ![0, 256].contains(&v) {
            return false;
        }
        seen |= 1 << ((u / 256) + 2 * (v / 256));
    }
    seen == 15
}

/// Emits bounded face patches using the original model and texture table.
pub(crate) fn push_draws(
    output: &mut Vec<crate::PackedModelDrawRef>,
    draw: crate::PackedModelDrawRef,
    coverage: Option<Coverage>,
) {
    if let Some(coverage) = coverage {
        output.extend(
            coverage
                .patches()
                .map(|patch| draw.with_surface_patch(patch)),
        );
    } else {
        output.push(draw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selectors_and_partitions_are_validated() {
        let mut rule = SurfaceRule {
            states: vec![2, 4],
            border: 16,
            clauses: vec![],
        };
        assert!(rule.validate());
        rule.states.reverse();
        assert!(!rule.validate());
        rule.states.reverse();
        rule.border = 128;
        assert!(!rule.validate());
        rule.border = 16;
        rule.clauses.push(CoverageClause {
            conditions: vec![],
            tiles: 1 << 9,
        });
        assert!(!rule.validate());
    }

    #[test]
    fn patches_partition_every_coverage_and_survive_packing() {
        for tiles in 0..=ALL_TILES {
            let mut seen = 0;
            let mut count = 0;
            for patch in (Coverage { tiles, border: 127 }).patches() {
                assert_eq!(seen & patch.tiles(), 0, "overlap in {tiles:#b}");
                assert_eq!(Patch::unpack(patch.pack() | QUAD_INDEX_MASK), Some(patch));
                seen |= patch.tiles();
                count += 1;
            }
            assert_eq!(seen, tiles);
            assert!(count <= MAX_PATCHES);
        }
        let ring = Coverage {
            tiles: ALL_TILES & !(1 << 4),
            border: 16,
        };
        assert_eq!(ring.patches().count(), 4);
    }

    #[test]
    fn face_axes_preserve_diagonals_and_outward_normals() {
        for (face, normal) in [
            (Face::NegativeX, [-1, 0, 0]),
            (Face::PositiveX, [1, 0, 0]),
            (Face::NegativeY, [0, -1, 0]),
            (Face::PositiveY, [0, 1, 0]),
            (Face::NegativeZ, [0, 0, -1]),
            (Face::PositiveZ, [0, 0, 1]),
        ] {
            assert_eq!(face_offset(face, [0, 0, 1]), normal);
            let u = face_offset(face, [1, 0, 0]);
            let v = face_offset(face, [0, 1, 0]);
            assert_eq!(
                face_offset(face, [1, -1, 0]),
                std::array::from_fn(|i| u[i] - v[i])
            );
        }
    }
}
