//! Deduplicates the halo cells a block ray inspects.

use std::collections::BTreeSet;

use super::super::{EXACT_COORDINATE, section::Reach};
use super::{
    PaletteWorld, RayReads, WorldQueryError, checked_offset, precision::FloatRay, reads::RaySection,
};

const INLINE_WORDS: usize = 32;

/// Largest bitset, in cells, one ray allocates; a longer ray records its cells in the ordered set.
const MAX_DENSE_CELLS: usize = 1 << 16;

/// Cells a ray traversal has already inspected.
///
/// Neighbouring traversal cells share almost all of their halo, so each cell is checked many
/// times. Cells inside the halo-expanded bounds of the ray's segment use a bitset; any other
/// cell falls back to an ordered set, so membership never depends on the bounds being exact.
pub(super) struct InspectedCells {
    min: [i64; 3],
    dims: [usize; 3],
    inline: [u64; INLINE_WORDS],
    bits: Vec<u64>,
    outside: BTreeSet<[i32; 3]>,
    halo: [(i32, i32); 3],
    /// A ray on an integer plane can hit closed faces on both sides.
    parallel: [bool; 3],
}

impl InspectedCells {
    /// Sizes the bitset to cover every cell within `halo` of the cells `ray` crosses.
    pub(super) fn new(ray: FloatRay, halo: [(i32, i32); 3]) -> Self {
        let mut min = [0; 3];
        let mut dims = [0; 3];
        for axis in 0..3 {
            let start = f64::from(ray.origin[axis]);
            let end = start + f64::from(ray.delta[axis]);
            if !start.is_finite() || !end.is_finite() {
                return Self::ordered(halo);
            }
            // A cell of slack on each side covers boundary ties and endpoint rounding.
            let low = start.min(end).floor() as i64 - 1 + i64::from(halo[axis].0);
            let high = start.max(end).floor() as i64 + 1 + i64::from(halo[axis].1);
            min[axis] = low;
            dims[axis] = usize::try_from(high - low + 1).unwrap_or(0);
        }
        match dims
            .iter()
            .try_fold(1_usize, |cells, &dim| cells.checked_mul(dim))
        {
            Some(cells) if cells <= MAX_DENSE_CELLS => Self {
                min,
                dims,
                inline: [0; INLINE_WORDS],
                bits: vec![0; cells.div_ceil(64).saturating_sub(INLINE_WORDS)],
                outside: BTreeSet::new(),
                halo,
                parallel: std::array::from_fn(|axis| {
                    ray.delta[axis] == 0.0 && ray.origin[axis].fract() == 0.0
                }),
            },
            _ => Self::ordered(halo),
        }
    }

    /// Records every cell in the ordered set.
    fn ordered(halo: [(i32, i32); 3]) -> Self {
        Self {
            min: [0; 3],
            dims: [0; 3],
            inline: [0; INLINE_WORDS],
            bits: Vec::new(),
            outside: BTreeSet::new(),
            halo,
            parallel: [true; 3],
        }
    }

    /// Checks all intersecting sections in cell order, including revisions of pruned neighbours.
    pub(super) fn visit<'a, 'e>(
        &mut self,
        world: &PaletteWorld<'a>,
        reads: &mut RayReads<'a, 'e>,
        cell: [i32; 3],
        crossing: [i32; 3],
        mut visit: impl FnMut(
            [i32; 3],
            RaySection<'a>,
            &mut RayReads<'a, 'e>,
        ) -> Result<(), WorldQueryError>,
    ) -> Result<(), WorldQueryError> {
        let mut min = checked_offset(cell, self.halo.map(|(lo, _)| lo))?;
        let mut max = checked_offset(cell, self.halo.map(|(_, hi)| hi))?;
        let parallel = self.parallel;
        let clip = |lo: &mut [i32; 3], hi: &mut [i32; 3], reach: Reach| {
            for axis in 0..3 {
                // A displaced float origin can round to the next integer at large coordinates.
                if lo[axis] <= -EXACT_COORDINATE / 2 || hi[axis] >= EXACT_COORDINATE / 2 {
                    continue;
                }
                let below = parallel[axis] || crossing[axis] < 0 || reach.below & (1 << axis) != 0;
                let above = crossing[axis] > 0 || reach.above & (1 << axis) != 0;
                lo[axis] = lo[axis].max(cell[axis] - i32::from(below));
                hi[axis] = hi[axis].min(cell[axis] + i32::from(above));
            }
        };
        let first = min.map(|v| v >> 4);
        let last = max.map(|v| v >> 4);
        if first != last {
            // Static sections cannot fault on individual cells. Stop at the first that can.
            let mut combined = Reach::default();
            let bounded = 'sections: {
                for x in first[0]..=last[0] {
                    for y in first[1]..=last[1] {
                        for z in first[2]..=last[2] {
                            let section = reads.section(world, [x << 4, y << 4, z << 4])?;
                            let Some(reach) = section.reach else {
                                break 'sections false;
                            };
                            combined.below |= reach.below;
                            combined.above |= reach.above;
                        }
                    }
                }
                true
            };
            if bounded {
                clip(&mut min, &mut max, combined);
            }
        }
        let mut range = |mut lo: [i32; 3], mut hi: [i32; 3]| {
            let section = reads.section(world, lo)?;
            if let Some(reach) = section.reach {
                clip(&mut lo, &mut hi, reach);
            }
            for x in lo[0]..=hi[0] {
                for y in lo[1]..=hi[1] {
                    for z in lo[2]..=hi[2] {
                        let block = [x, y, z];
                        if self.insert(block) {
                            #[cfg(test)]
                            CELL_VISITS.update(|count| count + 1);
                            visit(block, section, reads)?;
                        }
                    }
                }
            }
            Ok(())
        };
        if min.map(|v| v >> 4) == max.map(|v| v >> 4) {
            return range(min, max);
        }
        // Y and Z section splits can interleave errors and contextual reads across adjacent rows.
        for x in min[0]..=max[0] {
            for y in min[1]..=max[1] {
                for sz in min[2] >> 4..=max[2] >> 4 {
                    let z = sz << 4;
                    range([x, y, min[2].max(z)], [x, y, max[2].min(z + 15)])?;
                }
            }
        }
        Ok(())
    }

    /// Marks `cell` inspected, returning whether it was not inspected before.
    pub(super) fn insert(&mut self, cell: [i32; 3]) -> bool {
        let mut index = 0_usize;
        for axis in 0..3 {
            let offset = usize::try_from(i64::from(cell[axis]) - self.min[axis]);
            match offset {
                Ok(offset) if offset < self.dims[axis] => index = index * self.dims[axis] + offset,
                _ => return self.outside.insert(cell),
            }
        }
        let (word, bit) = (index / 64, 1_u64 << (index % 64));
        let slot = if word < INLINE_WORDS {
            &mut self.inline[word]
        } else {
            &mut self.bits[word - INLINE_WORDS]
        };
        let fresh = *slot & bit == 0;
        *slot |= bit;
        fresh
    }
}

#[cfg(test)]
thread_local! {
    pub(in crate::world) static CELL_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Vec3;

    /// Bitset and fallback cells together dedupe exactly like one ordered set.
    #[test]
    fn matches_an_ordered_set_inside_and_outside_the_bounds() {
        let ray = FloatRay::new(Vec3::new(0.5, 64.2, -3.7), Vec3::new(0.6, -0.48, 0.64), 5.7);
        let halo = [(-2, 2), (-2, 2), (-2, 2)];
        let mut inspected = InspectedCells::new(ray, halo);
        assert!(!inspected.dims.contains(&0));
        let mut reference = BTreeSet::new();
        for x in -12..12 {
            for y in 52..76 {
                for z in -16..8 {
                    for cell in [[x, y, z], [x, y, z]] {
                        assert_eq!(inspected.insert(cell), reference.insert(cell), "{cell:?}");
                    }
                }
            }
        }
        assert!(!inspected.outside.is_empty());
    }

    /// Rays too long for the bitset still dedupe through the ordered set.
    #[test]
    fn long_rays_use_the_ordered_set() {
        let ray = FloatRay::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.6, 0.0, 0.8), 1.0e6);
        let mut inspected = InspectedCells::new(ray, [(-2, 2); 3]);
        assert!(inspected.bits.is_empty());
        assert!(inspected.insert([1, 2, 3]));
        assert!(!inspected.insert([1, 2, 3]));
    }
}
