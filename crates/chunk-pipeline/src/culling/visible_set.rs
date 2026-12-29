use std::{ops::Range, sync::Arc};

use hashbrown::HashSet;

use world::{ChunkKey, SubChunkKey};

use super::grid::cell_index;

/// Columns shown whole whatever a search reaches. Clones share one set until either changes.
#[derive(Clone, Debug, Default)]
pub(crate) struct KeptColumns {
    columns: Arc<HashSet<ChunkKey>>,
    /// Section heights of the dimension the latest column was added in.
    heights: Range<i32>,
}

impl KeptColumns {
    pub(crate) fn contains(&self, column: ChunkKey) -> bool {
        !self.columns.is_empty() && self.columns.contains(&column)
    }

    /// Adds a column whose sections span `heights`; false when it was kept already.
    pub(crate) fn insert(&mut self, column: ChunkKey, heights: Range<i32>) -> bool {
        let added = !self.contains(column);
        if added {
            self.heights = heights;
            Arc::make_mut(&mut self.columns).insert(column);
        }
        added
    }

    pub(crate) fn remove(&mut self, column: ChunkKey) -> bool {
        self.contains(column) && Arc::make_mut(&mut self.columns).remove(&column)
    }

    /// Sections of the columns `other` does not keep.
    fn missing_from<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = SubChunkKey> + 'a {
        let shared = Arc::ptr_eq(&self.columns, &other.columns);
        self.columns
            .iter()
            .take(if shared { 0 } else { usize::MAX })
            .filter(|column| !other.contains(**column))
            .flat_map(|column| {
                self.heights
                    .clone()
                    .map(|y| SubChunkKey::from_chunk(*column, y))
            })
    }
}

impl PartialEq for KeptColumns {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.columns, &other.columns) || self.columns == other.columns
    }
}

/// Cave-visible sub-chunks: a bitset over a camera-centred window with the connectivity
/// grid's dimensions, plus a small set for keys outside that window.
#[derive(Debug, Clone, Default)]
pub struct CaveVisibleSet {
    dimension: i32,
    origin: [i64; 3],
    xz_bits: u32,
    y_bits: u32,
    bits: Vec<u64>,
    members: Vec<SubChunkKey>,
    /// Shown only for being next to the camera, kept apart so [`Self::retire_neighbours`] is cheap.
    neighbours: Vec<SubChunkKey>,
    outside: HashSet<SubChunkKey>,
    /// Visible besides what the search marked, so neither changes the other.
    kept: KeptColumns,
}

impl CaveVisibleSet {
    #[must_use]
    pub fn contains(&self, key: &SubChunkKey) -> bool {
        self.marked(key) || self.kept.contains(key.chunk())
    }

    /// Whether a search put `key` here.
    fn marked(&self, key: &SubChunkKey) -> bool {
        match self.window_index(*key) {
            Some(index) => self.bits[index / 64] & (1 << (index % 64)) != 0,
            None => self.outside.contains(key),
        }
    }

    /// Every key whose visibility differs from `previous`, once, with whether it is visible now.
    pub fn changes_from<'a>(
        &'a self,
        previous: &'a Self,
    ) -> impl Iterator<Item = (SubChunkKey, bool)> + 'a {
        let only_in = |set: &'a Self, other: &'a Self| {
            let kept = set.kept.missing_from(&other.kept);
            set.iter()
                .chain(kept.filter(|key| !set.marked(key)))
                .filter(|key| !other.contains(key))
        };
        only_in(previous, self)
            .map(|key| (key, false))
            .chain(only_in(self, previous).map(|key| (key, true)))
    }

    /// Replaces the kept columns of a set not published yet.
    pub(crate) fn set_kept(&mut self, kept: KeptColumns) {
        self.kept = kept;
    }

    /// Replaces the kept columns, adding the keys that appear and disappear to an update's own
    /// changes. A key those already removed cancels out when a column brings it back.
    pub(super) fn keep(
        &mut self,
        kept: KeptColumns,
        added: &mut Vec<SubChunkKey>,
        removed: &mut Vec<SubChunkKey>,
    ) {
        for key in kept
            .missing_from(&self.kept)
            .filter(|key| !self.marked(key))
        {
            match removed.iter().position(|gone| *gone == key) {
                Some(at) => {
                    removed.swap_remove(at);
                }
                None => added.push(key),
            }
        }
        removed.extend(
            self.kept
                .missing_from(&kept)
                .filter(|key| !self.marked(key)),
        );
        self.kept = kept;
    }

    /// The number of keys a search put here, which leaves out the kept columns.
    #[must_use]
    pub fn len(&self) -> usize {
        self.members.len() + self.neighbours.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.members.is_empty() && self.neighbours.is_empty()
    }

    /// The keys a search put here, which leaves out the kept columns.
    pub fn iter(&self) -> impl Iterator<Item = SubChunkKey> + '_ {
        self.members.iter().chain(&self.neighbours).copied()
    }

    /// Empties the set, kept columns included, and recentres its window on `camera` with the
    /// grid's axis sizes.
    pub(super) fn reset(&mut self, camera: SubChunkKey, (xz_bits, y_bits): (u32, u32)) {
        let words = (1_usize << (2 * xz_bits + y_bits)).div_ceil(64);
        if (self.xz_bits, self.y_bits) == (xz_bits, y_bits) && self.bits.len() == words {
            for key in self.members.iter().chain(&self.neighbours) {
                if let Some(index) = self.window_index(*key) {
                    self.bits[index / 64] = 0;
                }
            }
        } else {
            self.bits.clear();
            self.bits.resize(words, 0);
        }
        self.members.clear();
        self.neighbours.clear();
        self.outside.clear();
        self.kept = KeptColumns::default();
        let half_xz = i64::from(1_u32 << xz_bits) / 2;
        let half_y = i64::from(1_u32 << y_bits) / 2;
        self.dimension = camera.dimension;
        self.origin = [
            i64::from(camera.x) - half_xz,
            i64::from(camera.y) - half_y,
            i64::from(camera.z) - half_xz,
        ];
        self.xz_bits = xz_bits;
        self.y_bits = y_bits;
    }

    /// Adds a key the search reached; true when that made it visible.
    pub(super) fn insert(&mut self, key: SubChunkKey) -> bool {
        let inserted = self.mark(key);
        if inserted {
            self.members.push(key);
        }
        inserted && !self.kept.contains(key.chunk())
    }

    /// Shows `key` until [`Self::retire_neighbours`] finds that it is no longer next to the camera.
    pub(super) fn insert_neighbour(&mut self, key: SubChunkKey) -> bool {
        let inserted = self.mark(key);
        if inserted {
            self.neighbours.push(key);
        }
        inserted && !self.kept.contains(key.chunk())
    }

    /// Takes out the neighbours no longer `beside` the camera: those `reached` stay visible as
    /// ordinary members, and the rest are hidden and appended to `removed`.
    pub(super) fn retire_neighbours(
        &mut self,
        beside: impl Fn(SubChunkKey) -> bool,
        reached: impl Fn(SubChunkKey) -> bool,
        removed: &mut Vec<SubChunkKey>,
    ) {
        let mut neighbours = std::mem::take(&mut self.neighbours);
        neighbours.retain(|&key| {
            if beside(key) {
                return true;
            }
            if reached(key) {
                self.members.push(key);
            } else {
                self.unmark(key);
                if !self.kept.contains(key.chunk()) {
                    removed.push(key);
                }
            }
            false
        });
        self.neighbours = neighbours;
    }

    fn mark(&mut self, key: SubChunkKey) -> bool {
        match self.window_index(key) {
            Some(index) => {
                let word = &mut self.bits[index / 64];
                let bit = 1 << (index % 64);
                let fresh = *word & bit == 0;
                *word |= bit;
                fresh
            }
            None => self.outside.insert(key),
        }
    }

    fn unmark(&mut self, key: SubChunkKey) {
        match self.window_index(key) {
            Some(index) => self.bits[index / 64] &= !(1 << (index % 64)),
            None => {
                self.outside.remove(&key);
            }
        }
    }

    /// Window positions map one-to-one onto toroidal cells, so no key check is needed.
    fn window_index(&self, key: SubChunkKey) -> Option<usize> {
        if self.bits.is_empty() || key.dimension != self.dimension {
            return None;
        }
        let xz = 1_i64 << self.xz_bits;
        let y = 1_i64 << self.y_bits;
        let inside =
            |value: i32, origin: i64, size: i64| (0..size).contains(&(i64::from(value) - origin));
        (inside(key.x, self.origin[0], xz)
            && inside(key.y, self.origin[1], y)
            && inside(key.z, self.origin[2], xz))
        .then(|| cell_index(self.xz_bits, self.y_bits, key))
    }
}

impl PartialEq for CaveVisibleSet {
    fn eq(&self, other: &Self) -> bool {
        if self.len() != other.len() || self.kept != other.kept {
            return false;
        }
        let same_window = (self.dimension, self.origin, self.xz_bits, self.y_bits)
            == (other.dimension, other.origin, other.xz_bits, other.y_bits);
        if same_window {
            self.bits == other.bits && self.outside == other.outside
        } else {
            self.iter().all(|key| other.marked(&key))
        }
    }
}

impl Eq for CaveVisibleSet {}

impl FromIterator<SubChunkKey> for CaveVisibleSet {
    fn from_iter<I: IntoIterator<Item = SubChunkKey>>(keys: I) -> Self {
        let mut set = Self::default();
        for key in keys {
            set.insert(key);
        }
        set
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::culling::tests::Rng;

    /// Searches and kept columns change independently, yet every key that appears or disappears
    /// is reported once, by either way of publishing.
    #[test]
    fn changes_report_each_flip_once_whatever_keeps_a_key_visible() {
        let heights = -1..3;
        let columns = [0, 1, 200].map(|x| ChunkKey::new(0, x, 0));
        let universe: Vec<_> = columns
            .iter()
            .flat_map(|column| (-1..3).map(|y| SubChunkKey::from_chunk(*column, y)))
            .collect();
        let shown = |set: &CaveVisibleSet| -> std::collections::BTreeSet<_> {
            let visible = universe.iter().filter(|key| set.contains(key));
            visible.copied().collect()
        };
        let mut rng = Rng(0x5eed_1e4f);
        let mut kept = KeptColumns::default();
        let mut set = CaveVisibleSet::default();
        let mut reached = HashSet::new();
        for _ in 0..500 {
            let before = shown(&set);
            let previous = set.clone();
            let column = columns[rng.below(3) as usize];
            if rng.below(2) == 0 {
                kept.insert(column, heights.clone());
            } else {
                kept.remove(column);
            }
            let (mut added, mut removed) = (Vec::new(), Vec::new());
            if rng.below(4) == 0 {
                set.reset(SubChunkKey::new(0, 0, 0, 0), (5, 5));
                reached.clear();
                for key in &universe {
                    match rng.below(3) {
                        0 => {
                            set.insert(*key);
                            reached.insert(*key);
                        }
                        1 => {
                            set.insert_neighbour(*key);
                        }
                        _ => {}
                    }
                }
                set.set_kept(kept.clone());
            } else {
                let key = universe[rng.below(universe.len() as u64) as usize];
                reached.insert(key);
                if set.insert(key) {
                    added.push(key);
                }
                if rng.below(3) == 0 {
                    set.retire_neighbours(|_| false, |key| reached.contains(&key), &mut removed);
                }
                set.keep(kept.clone(), &mut added, &mut removed);
                let mut published = before.clone();
                assert!(added.iter().all(|key| published.insert(*key)));
                assert!(removed.iter().all(|key| published.remove(key)));
                assert_eq!(published, shown(&set));
            }
            let mut published = before;
            for (key, visible) in set.changes_from(&previous) {
                let flipped = if visible {
                    published.insert(key)
                } else {
                    published.remove(&key)
                };
                assert!(flipped, "{key:?} was reported without changing");
            }
            assert_eq!(published, shown(&set));
        }
    }
}
