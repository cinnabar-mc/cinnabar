//! Chooses one terrain drawer per column from current render publications.

use std::{
    collections::{HashMap, HashSet},
    hash::BuildHasher,
    sync::Arc,
};
use world::{ChunkKey, SubChunkKey};

use crate::ColumnPos;

/// The main world's requested near sections, with exact dirty or published generations.
/// Missing columns request far terrain. Empty far columns carry decoded evidence that no far draw is needed.
#[derive(Clone, Debug)]
pub struct TerrainTarget {
    pub centre: ChunkKey,
    pub horizon: i32,
    pub near: Arc<HashMap<ChunkKey, HashMap<SubChunkKey, u64>>>,
    /// Every section whose receipts count, including all that `near` requires.
    pub retained: Arc<HashSet<SubChunkKey>>,
    pub empty_far: Arc<HashSet<ColumnPos>>,
}

impl TerrainTarget {
    /// The current dimension and bounded mask viewport; retired views need no handoff.
    #[must_use]
    pub fn contains(&self, column: ChunkKey) -> bool {
        column.dimension == self.centre.dimension
            && (i64::from(column.x) - i64::from(self.centre.x)).abs()
                <= i64::from(self.horizon.max(0))
            && (i64::from(column.z) - i64::from(self.centre.z)).abs()
                <= i64::from(self.horizon.max(0))
    }
}

/// Empty-section receipts read from a publication source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmptyReceipts {
    /// Every receipt, replacing whatever the reader held.
    All(HashMap<SubChunkKey, u64>),
    /// Only the sections changed since the last read; `None` withdraws a receipt.
    Changed(Vec<(SubChunkKey, Option<u64>)>),
}

/// Render-owned admission shared by near draw lists and the far mask.
#[derive(Clone, Default)]
pub struct TerrainPublication {
    near: HashSet<ChunkKey>,
    suppressed: HashSet<ChunkKey>,
    /// Columns whose drawer follows far availability alone, so a far change decides them again.
    far_decided: HashSet<ChunkKey>,
    /// Exactly the source's empty receipts as last read, since changes to them arrive only once.
    empty: HashMap<SubChunkKey, u64>,
}

impl TerrainPublication {
    /// Forgets drawer ownership when a feature toggle changes which passes are active.
    pub fn reset_draws(&mut self) {
        self.near.clear();
        self.suppressed.clear();
        self.far_decided.clear();
    }

    /// Installs the current source's empty receipts and returns the columns where they differ.
    pub fn apply_empty(&mut self, receipts: EmptyReceipts) -> HashSet<ChunkKey> {
        match receipts {
            EmptyReceipts::All(empty) => {
                let changed = differing(&self.empty, &empty)
                    .chain(differing(&empty, &self.empty))
                    .collect();
                self.empty = empty;
                changed
            }
            EmptyReceipts::Changed(receipts) => receipts
                .into_iter()
                .filter_map(|(key, receipt)| {
                    let held = match receipt {
                        Some(generation) => self.empty.insert(key, generation),
                        None => self.empty.remove(&key),
                    };
                    (held != receipt).then_some(key.chunk())
                })
                .collect(),
        }
    }

    /// A withdrawal cannot later satisfy an incoming empty-section requirement.
    pub fn withdraw(&mut self, key: SubChunkKey, generation: u64) {
        if self
            .empty
            .get(&key)
            .is_some_and(|empty| *empty <= generation)
        {
            self.empty.remove(&key);
        }
    }

    /// Records a successfully prepared zero-byte publication, before any main-world receipt.
    pub fn publish_empty(&mut self, key: SubChunkKey, generation: u64) {
        let current = self.empty.entry(key).or_default();
        *current = (*current).max(generation);
    }

    /// Publishes both drawers' admission from the same actual GPU allocation snapshot.
    /// Existing near columns keep older live meshes during ordinary replacements. Incoming
    /// columns wait for every exact section; a newer removal cannot satisfy a stale target.
    pub fn publish(
        &mut self,
        target: &TerrainTarget,
        live: &HashMap<SubChunkKey, u64>,
        far_available: impl FnMut(ChunkKey) -> bool,
    ) -> bool {
        let columns: HashSet<_> = live
            .keys()
            .map(|key| key.chunk())
            .chain(target.near.keys().copied())
            .chain(self.near.iter().copied())
            .chain(self.suppressed.iter().copied())
            .collect();
        self.publish_columns(target, live, columns, far_available)
    }

    /// [`Self::publish`] for `columns` alone, whose live sections `live` holds; every other column
    /// keeps its drawer. Both agree while `columns` covers each one whose live sections, receipts,
    /// target sections or far-decided drawer changed. Returns whether any drawer changed.
    pub fn publish_columns<S: BuildHasher>(
        &mut self,
        target: &TerrainTarget,
        live: &HashMap<SubChunkKey, u64, S>,
        columns: impl IntoIterator<Item = ChunkKey>,
        mut far_available: impl FnMut(ChunkKey) -> bool,
    ) -> bool {
        let drawn: HashSet<_> = live.keys().map(|key| key.chunk()).collect();
        let mut changed = false;
        for column in columns {
            let known = drawn.contains(&column) || target.near.contains_key(&column);
            let viewed = known && target.contains(column);
            let owned = viewed
                && (self.near_ready(column, target, live)
                    || self.near_retained(column, target, live));
            let far_decided = viewed && !owned;
            let near = owned || (far_decided && !far_available(column));
            changed |= place(&mut self.near, column, near);
            changed |= place(&mut self.suppressed, column, known && !near);
            place(&mut self.far_decided, column, far_decided);
        }
        changed
    }

    /// Requires every section of the requested near column to have its exact GPU receipt.
    #[must_use]
    pub fn near_ready<S: BuildHasher>(
        &self,
        column: ChunkKey,
        target: &TerrainTarget,
        live: &HashMap<SubChunkKey, u64, S>,
    ) -> bool {
        target.near.get(&column).is_some_and(|keys| {
            !keys.is_empty()
                && keys.iter().all(|(key, generation)| {
                    *generation != 0 && self.receipt(key, target, live) == Some(*generation)
                })
        })
    }

    /// Whether a near column still covers every requested section, if only with older meshes.
    fn near_retained<S: BuildHasher>(
        &self,
        column: ChunkKey,
        target: &TerrainTarget,
        live: &HashMap<SubChunkKey, u64, S>,
    ) -> bool {
        self.near.contains(&column)
            && target.near.get(&column).is_some_and(|keys| {
                !keys.is_empty()
                    && keys.iter().all(|(key, generation)| {
                        self.receipt(key, target, live)
                            .is_some_and(|actual| actual != 0 && actual <= *generation)
                    })
            })
    }

    /// The generation the GPU publishes for a section: its live mesh, else its empty receipt.
    fn receipt<S: BuildHasher>(
        &self,
        key: &SubChunkKey,
        target: &TerrainTarget,
        live: &HashMap<SubChunkKey, u64, S>,
    ) -> Option<u64> {
        live.get(key)
            .or_else(|| {
                self.empty
                    .get(key)
                    .filter(|_| target.retained.contains(key))
            })
            .copied()
    }

    /// The columns `target` can decide differently from `old`: those requiring other sections, and
    /// decided ones that enter or leave the view.
    #[must_use]
    pub fn retargeted(&self, old: &TerrainTarget, target: &TerrainTarget) -> HashSet<ChunkKey> {
        let mut changed = HashSet::new();
        if !Arc::ptr_eq(&old.near, &target.near) {
            changed.extend(target.near.iter().filter_map(|(column, keys)| {
                old.near
                    .get(column)
                    .is_none_or(|old| !same_sections(old, keys))
                    .then_some(*column)
            }));
            changed.extend(
                old.near
                    .keys()
                    .copied()
                    .filter(|column| !target.near.contains_key(column)),
            );
        }
        if (old.centre, old.horizon) != (target.centre, target.horizon) {
            changed.extend(
                self.near
                    .iter()
                    .chain(&self.suppressed)
                    .copied()
                    .filter(|column| old.contains(*column) != target.contains(*column)),
            );
        }
        changed
    }

    /// Columns to decide again when far coverage changes; every other drawer ignores it.
    pub fn far_decided(&self) -> impl Iterator<Item = ChunkKey> + '_ {
        self.far_decided.iter().copied()
    }

    /// Whether both publications draw every column alike and hold the same empty receipts.
    #[must_use]
    pub fn same_drawers(&self, other: &Self) -> bool {
        self.near == other.near && self.suppressed == other.suppressed && self.empty == other.empty
    }

    /// Whether near terrain owns `column`, so its far quads are hidden.
    #[must_use]
    pub fn owns_near(&self, column: ChunkKey) -> bool {
        self.near.contains(&column)
    }

    /// Whether this render publication admits a near allocation's draw commands.
    #[must_use]
    pub fn draws_near(&self, column: ChunkKey) -> bool {
        !self.suppressed.contains(&column)
    }

    /// Columns whose far quads must be hidden in the same frame as near admission.
    pub fn near_columns(&self) -> impl Iterator<Item = ChunkKey> + '_ {
        self.near.iter().copied()
    }

    /// Far-owned columns with staged near resources that still need their far fallback.
    pub fn far_columns(&self) -> impl Iterator<Item = ChunkKey> + '_ {
        self.suppressed.iter().copied()
    }
}

/// Adds `column` to `set` or removes it, and returns whether that changed the set.
fn place(set: &mut HashSet<ChunkKey>, column: ChunkKey, member: bool) -> bool {
    if member {
        set.insert(column)
    } else {
        set.remove(&column)
    }
}

/// The columns of `receipts` that `other` lacks or holds at another generation.
fn differing<'a>(
    receipts: &'a HashMap<SubChunkKey, u64>,
    other: &'a HashMap<SubChunkKey, u64>,
) -> impl Iterator<Item = ChunkKey> + 'a {
    receipts.iter().filter_map(move |(key, generation)| {
        (other.get(key) != Some(generation)).then_some(key.chunk())
    })
}

/// Whether two targets require the same sections of a column. Copies of one published map
/// normally iterate alike, which compares them without hashing a key.
fn same_sections(old: &HashMap<SubChunkKey, u64>, new: &HashMap<SubChunkKey, u64>) -> bool {
    old.len() == new.len() && (old.iter().eq(new.iter()) || old == new)
}

#[cfg(test)]
mod tests;
