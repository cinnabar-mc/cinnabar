//! The store's content revisions and the only write paths to the contents they cover.

use std::sync::atomic::{AtomicU64, Ordering};

use hashbrown::HashMap;

use super::column_map::ColumnMap;
use crate::ChunkKey;

/// Source of every content revision, shared by all stores so no two contents observed in this
/// process share a value.
static CONTENT_REVISIONS: AtomicU64 = AtomicU64::new(1);

/// A revision no store has reported before.
pub(super) fn next_content_revision() -> u64 {
    CONTENT_REVISIONS.fetch_add(1, Ordering::Relaxed)
}

/// The revision of a store's contents and of each column in them, always retired together.
#[derive(Debug)]
pub(super) struct ContentRevisions {
    store: u64,
    columns: HashMap<ChunkKey, u64>,
}

impl Default for ContentRevisions {
    fn default() -> Self {
        Self {
            store: next_content_revision(),
            columns: HashMap::new(),
        }
    }
}

impl ContentRevisions {
    /// The revision of everything stored.
    pub(super) const fn store(&self) -> u64 {
        self.store
    }

    /// The revision of a stored column. One copied into this store, as snapshots do, has never
    /// been edited here, so its contents are as old as the store's.
    pub(super) fn column(&self, column: ChunkKey) -> u64 {
        self.columns.get(&column).copied().unwrap_or(self.store)
    }

    /// Releases the bookkeeping of a column the store no longer holds.
    pub(super) fn forget(&mut self, column: ChunkKey) {
        self.columns.remove(&column);
    }

    fn retire(&mut self, column: ChunkKey) {
        self.store = next_content_revision();
        self.columns.insert(column, self.store);
    }
}

/// Store contents readable through `Deref` but writable only through methods that retire the
/// revision covering them, so no mutation can leave that revision stale.
#[derive(Debug, Default, Clone)]
pub(super) struct Revised<T>(pub(super) T);

impl<T> std::ops::Deref for Revised<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> Revised<T> {
    /// Retires `revision`, then opens the contents for writing.
    pub(super) fn edit<'a>(&'a mut self, revision: &mut u64) -> &'a mut T {
        *revision = next_content_revision();
        &mut self.0
    }
}

/// Column edits, which retire the store's revision and that column's. Finding nothing to edit
/// retires neither.
impl<T: Clone> Revised<ColumnMap<T>> {
    pub(super) fn column_mut(
        &mut self,
        revisions: &mut ContentRevisions,
        column: ChunkKey,
    ) -> Option<&mut T> {
        let value = self.0.get_mut(&column)?;
        revisions.retire(column);
        Some(value)
    }

    pub(super) fn insert_column(
        &mut self,
        revisions: &mut ContentRevisions,
        column: ChunkKey,
        value: T,
    ) {
        revisions.retire(column);
        self.0.insert(column, value);
    }

    pub(super) fn remove_column(
        &mut self,
        revisions: &mut ContentRevisions,
        column: ChunkKey,
    ) -> Option<T> {
        let removed = self.0.remove(&column)?;
        revisions.retire(column);
        Some(removed)
    }
}

impl<T: Clone + Default> Revised<ColumnMap<T>> {
    /// Opens a column's value for writing, storing the default first when it is absent.
    pub(super) fn column_or_default(
        &mut self,
        revisions: &mut ContentRevisions,
        column: ChunkKey,
    ) -> &mut T {
        revisions.retire(column);
        self.0.get_or_default(column)
    }
}
