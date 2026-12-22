//! Native leaf render-layer and shared-plane selection, using primary storage.
//!
//! Vanilla leaves test six neighbours for depth and keep only one of the
//! two coincident non-deep leaf faces, whose material disables backface culling.
//! Shader-pack leaves have no deep leaves. One two-sided quad covers each shared plane.

use std::cell::Cell;

use super::opaque::{FULL_COLUMN, boundary_bit, face_offset};
use crate::{
    Face, SIDE,
    palette_bits::{
        ENTRY_LEAF, ENTRY_LEAF_VARIANT, ENTRY_OCCLUDES, ENTRY_TOP_SNOW, NeighbourhoodBlockBits,
    },
};

// Only the center and its one-block halo can own a tested shared plane. Each
// memoized predicate may read one further block from the bounded 3x3x3 snapshot.
const CACHE_SIDE: usize = SIDE + 2;
const CACHE_WORDS: usize = (CACHE_SIDE * CACHE_SIDE * CACHE_SIDE).div_ceil(u64::BITS as usize);

pub(crate) struct LeafOcclusion<'assets, 'chunks> {
    bits: &'assets NeighbourhoodBlockBits<'assets, 'chunks>,
    transparent: bool,
    known: [Cell<u64>; CACHE_WORDS],
    deep: [Cell<u64>; CACHE_WORDS],
    cutout_only: bool,
    center_may_hold_leaf: bool,
}

impl<'assets, 'chunks> LeafOcclusion<'assets, 'chunks> {
    /// Captures the leaf mode so every face of this mesh uses one opacity policy.
    /// `cutout_only` outranks it: no leaf is deep, and shared planes stay two-sided.
    pub(crate) fn new(
        bits: &'assets NeighbourhoodBlockBits<'assets, 'chunks>,
        transparent: bool,
        cutout_only: bool,
    ) -> Self {
        Self {
            bits,
            transparent,
            known: std::array::from_fn(|_| Cell::new(0)),
            deep: std::array::from_fn(|_| Cell::new(0)),
            cutout_only,
            center_may_hold_leaf: bits.may_hold_leaf([0; 3]),
        }
    }

    /// Column bits of the slices whose neighbour toward `face` may be a leaf: the only
    /// slices where [`Self::culls_face`] can answer true.
    pub(crate) fn cullable_slices(&self, face: Face) -> u64 {
        let boundary = boundary_bit(face);
        let interior = if self.center_may_hold_leaf {
            FULL_COLUMN & !boundary
        } else {
            0
        };
        if self.bits.may_hold_leaf(face_offset(face)) {
            interior | boundary
        } else {
            interior
        }
    }

    /// Resolved-entry bits of the primary storage, zero for open space.
    fn primary(&self, coordinate: [i32; 3]) -> u8 {
        self.bits.layer(0, coordinate)
    }

    pub(crate) fn is_deep(&self, coordinate: [i32; 3]) -> bool {
        if self.cutout_only {
            return false;
        }
        if !self.transparent {
            return self.primary(coordinate) & ENTRY_LEAF_VARIANT != 0;
        }
        let Some(index) = cache_index(coordinate) else {
            return false;
        };
        let word = index / u64::BITS as usize;
        let bit = 1 << (index % u64::BITS as usize);
        if self.known[word].get() & bit != 0 {
            return self.deep[word].get() & bit != 0;
        }
        // Both native leaf types use this predicate; only ordinary leaves
        // add the seasonal colour material flag.
        let deep = self.primary(coordinate) & ENTRY_LEAF_VARIANT != 0
            && Face::ALL.into_iter().all(|face| {
                let neighbour = self.primary(adjacent(coordinate, face));
                neighbour & (ENTRY_LEAF | ENTRY_OCCLUDES) != 0
                    || (face == Face::PositiveY && neighbour & ENTRY_TOP_SNOW != 0)
            });
        self.known[word].set(self.known[word].get() | bit);
        if deep {
            self.deep[word].set(self.deep[word].get() | bit);
        }
        deep
    }

    pub(crate) fn culls_face(&self, coordinate: [usize; 3], face: Face) -> bool {
        let source = coordinate.map(|value| value as i32);
        let neighbour = adjacent(source, face);
        if self.primary(neighbour) & ENTRY_LEAF == 0 {
            return false;
        }
        if !self.cutout_only && !self.transparent {
            return true;
        }
        if self.is_deep(neighbour) {
            return true;
        }
        self.primary(source) & ENTRY_LEAF != 0
            && !self.is_deep(source)
            && matches!(face, Face::PositiveY | Face::NegativeZ | Face::NegativeX)
    }
}

fn adjacent(coordinate: [i32; 3], face: Face) -> [i32; 3] {
    let offset = face_offset(face);
    std::array::from_fn(|axis| coordinate[axis] + i32::from(offset[axis]))
}

fn cache_index(coordinate: [i32; 3]) -> Option<usize> {
    let [x, y, z] = coordinate.map(|value| value + 1);
    if ![x, y, z]
        .into_iter()
        .all(|value| (0..CACHE_SIDE as i32).contains(&value))
    {
        return None;
    }
    Some((x as usize * CACHE_SIDE + y as usize) * CACHE_SIDE + z as usize)
}

#[cfg(test)]
#[path = "leaves/tests.rs"]
mod tests;
