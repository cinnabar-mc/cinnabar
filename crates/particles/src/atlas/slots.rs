//! One bit per dynamic slot, with a reusable age grid for eviction under pressure.

use super::{DYNAMIC_ROWS, HashMap, Placement, TILE_SLOT};

const ROWS: usize = (DYNAMIC_ROWS / TILE_SLOT) as usize;
const _: () = assert!(ROWS == u32::BITS as usize);

#[derive(Default)]
pub(super) struct Slots {
    columns: Vec<u32>,
    ages: Vec<Option<u64>>,
}

impl Slots {
    /// The atlas width is fixed before its first dynamic upload.
    pub(super) fn resize(&mut self, columns: usize) {
        self.columns.resize(columns, 0);
    }

    /// Single-cell terrain uploads start at the rotating free cursor.
    pub(super) fn free(&self, slot: usize) -> bool {
        self.columns[slot % self.columns.len()] & (1 << (slot / self.columns.len())) == 0
    }

    /// Whether the selected area is already free.
    pub(super) fn is_free(&self, slot: usize, cells: usize) -> bool {
        let x = slot % self.columns.len();
        let mask = ((1_u32 << cells) - 1) << (slot / self.columns.len());
        self.columns[x..x + cells]
            .iter()
            .all(|bits| bits & mask == 0)
    }

    /// Updates the entire sprite even if only one corner was evicted.
    pub(super) fn mark(&mut self, p: Placement, occupied: bool) -> usize {
        let (x, y, cells) = region(p);
        let mask = ((1_u32 << cells) - 1) << y;
        for bits in &mut self.columns[x..x + cells] {
            if occupied {
                *bits |= mask;
            } else {
                *bits &= !mask;
            }
        }
        y * self.columns.len() + x
    }

    /// Finds the first free square in row order, or the least recently used unpinned square.
    pub(super) fn rectangle(
        &mut self,
        cells: usize,
        tiles: &HashMap<u64, (Placement, u64)>,
        pinned: &HashMap<usize, usize>,
    ) -> Option<usize> {
        let width = self.columns.len();
        let mut free = None;
        for (x, columns) in self.columns.windows(cells).enumerate() {
            let mut starts = !columns.iter().fold(0_u32, |mask, bits| mask | bits);
            let mut run = 1;
            while run < cells {
                starts &= starts >> run;
                run *= 2;
            }
            if starts != 0 {
                let y = starts.trailing_zeros() as usize;
                if y == 0 {
                    return Some(x);
                }
                let slot = y * width + x;
                free = Some(free.map_or(slot, |best: usize| best.min(slot)));
            }
        }
        if free.is_some() {
            return free;
        }

        self.ages.clear();
        self.ages.resize(width * ROWS, Some(0));
        for &(p, age) in tiles.values() {
            let (x, y, side) = region(p);
            let age = (!pinned.contains_key(&(y * width + x))).then_some(age);
            for row in y..y + side {
                let start = row * width + x;
                self.ages[start..start + side].fill(age);
            }
        }
        // Each pass combines four smaller squares. A pin excludes the whole square.
        let mut step = 1;
        while step < cells {
            for y in 0..=ROWS - 2 * step {
                for x in 0..=width - 2 * step {
                    let i = y * width + x;
                    let below = i + step * width;
                    self.ages[i] = self.ages[i].and_then(|a| {
                        Some(
                            a.max(self.ages[i + step]?)
                                .max(self.ages[below]?)
                                .max(self.ages[below + step]?),
                        )
                    });
                }
            }
            step *= 2;
        }
        (0..=ROWS - cells)
            .flat_map(|y| y * width..=y * width + width - cells)
            .filter_map(|i| self.ages[i].map(|age| (age, i)))
            .min()
            .map(|(_, i)| i)
    }
}

/// Dynamic slot coordinates and square extent for an uploaded sprite.
fn region(p: Placement) -> (usize, usize, usize) {
    (
        (p.x / TILE_SLOT) as usize,
        ((p.y - (p.atlas_side - DYNAMIC_ROWS)) / TILE_SLOT) as usize,
        (p.width / TILE_SLOT) as usize,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atlas::ParticleAtlas;

    /// Independent cell-by-cell ranking, including pinned regions and row-major ties.
    fn reference(atlas: &ParticleAtlas, cells: usize) -> Option<usize> {
        let width = (atlas.side / TILE_SLOT) as usize;
        let mut grid = vec![Some(0); width * ROWS];
        for &(p, age) in atlas.tiles.values() {
            let slot = atlas.dynamic_slot(p).unwrap();
            let side = (p.width / TILE_SLOT) as usize;
            for dy in 0..side {
                for dx in 0..side {
                    grid[slot + dy * width + dx] =
                        (!atlas.pinned.contains_key(&slot)).then_some(age);
                }
            }
        }
        let mut best = None;
        for y in 0..=ROWS - cells {
            for x in 0..=width - cells {
                let slot = y * width + x;
                let mut newest = Some(0);
                for dy in 0..cells {
                    for dx in 0..cells {
                        newest = newest
                            .zip(grid[slot + dy * width + dx])
                            .map(|(a, b)| a.max(b));
                    }
                }
                if let Some(age) = newest
                    && best.is_none_or(|(old, _)| age < old)
                {
                    best = Some((age, slot));
                }
            }
        }
        best.map(|(_, slot)| slot)
    }

    #[test]
    fn mixed_rectangles_match_free_space_and_eviction_order() {
        let mut atlas = ParticleAtlas::default();
        for key in 0..96_u64 {
            let side = [128, 64, 128, 32][key as usize % 4];
            let expected = reference(&atlas, (side / TILE_SLOT) as usize);
            let placement = atlas.sprite(key, side, &vec![4; (side * side * 4) as usize]);
            assert_eq!(
                placement.and_then(|p| atlas.dynamic_slot(p)),
                expected,
                "{key}"
            );
            if key.is_multiple_of(11)
                && let Some(p) = placement
            {
                atlas.retain_placement(p);
            }
            if key.is_multiple_of(4) {
                atlas.tile(1000 + key, 1, &[3; 4]).unwrap();
            }
        }
    }
}
