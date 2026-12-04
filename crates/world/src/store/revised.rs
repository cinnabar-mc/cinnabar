//! The store's content revisions and the only write paths to the contents they cover.

use std::sync::atomic::{AtomicU64, Ordering};

use hashbrown::HashMap;

use crate::ChunkKey;

/// Source of every content revision, shared by all stores so no two contents observed in this
/// process share a value.
static CONTENT_REVISIONS: AtomicU64 = AtomicU64::new(1);

/// A revision no store has reported before.
pub(super) fn next_content_revision() -> u64 {
    CONTENT_REVISIONS.fetch_add(1, Ordering::Relaxed)
}

/// The revision of a store's contents and of each column in them. Only
/// [`Revised::edit_column`] retires them, always together.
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
}

/// Store contents readable through `Deref` but writable only through [`Self::edit_column`] or
/// [`Self::edit`], which retire a revision, so no mutation can leave that revision stale.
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

    /// Retires the store's revision and `column`'s, then opens the contents for writing that
    /// column's entry.
    pub(super) fn edit_column<'a>(
        &'a mut self,
        revisions: &mut ContentRevisions,
        column: ChunkKey,
    ) -> &'a mut T {
        revisions.store = next_content_revision();
        revisions.columns.insert(column, revisions.store);
        &mut self.0
    }
}
