//! Compressed in-memory summaries with least-recently-used eviction under a byte budget.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ops::Range,
};

use crate::{ColumnSummary, EncodedSummary, SummaryDecodeError};

/// Chunk column coordinates inside one far-terrain namespace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ColumnPos {
    pub x: i32,
    pub z: i32,
}

impl ColumnPos {
    #[must_use]
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }
}

/// What admitting a summary did to the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    Inserted,
    Replaced,
    /// The stored summary already drew the same; only recency and version changed.
    Unchanged,
    /// The stored summary is at least as new; nothing changed.
    Stale,
}

/// A summary with the version it was taken at; of two, the higher version is newer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Versioned {
    pub version: u64,
    pub summary: EncodedSummary,
}

#[derive(Debug)]
struct Entry {
    summary: EncodedSummary,
    version: u64,
    stamp: u64,
}

/// Recency stamps reserved for one batch of cached columns, more than any horizon holds.
const CACHED_BATCH_STAMPS: u64 = 1 << 20;

/// Compressed summaries of one namespace; content changes are queued for consumers.
#[derive(Debug)]
pub struct SummaryStore {
    entries: HashMap<ColumnPos, Entry>,
    /// Unpinned entries only, least recently used first.
    recency: BTreeMap<u64, ColumnPos>,
    next_stamp: u64,
    /// Stamps left to the current batch of cached columns, handed out from the highest.
    cached_stamps: Range<u64>,
    /// Bytes of unpinned entries, which alone count against the budget.
    bytes: usize,
    budget_bytes: usize,
    /// Positions whose summaries are never evicted, stored or not.
    pinned: HashSet<ColumnPos>,
    pinned_bytes: usize,
    /// Bounded by the entries: an evicted position leaves the set.
    changed: BTreeSet<ColumnPos>,
    /// What was dropped for the budget since the last [`SummaryStore::take_evicted`].
    evicted: Vec<(ColumnPos, Option<ColumnPos>)>,
}

impl SummaryStore {
    #[must_use]
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            recency: BTreeMap::new(),
            next_stamp: 0,
            cached_stamps: 0..0,
            bytes: 0,
            budget_bytes,
            pinned: HashSet::new(),
            pinned_bytes: 0,
            changed: BTreeSet::new(),
            evicted: Vec::new(),
        }
    }

    /// Stores `summary` as newer than anything stored.
    pub fn admit(&mut self, pos: ColumnPos, summary: &ColumnSummary) -> Admission {
        let version = self.version(pos).map_or(0, |version| version + 1);
        self.admit_versioned(
            pos,
            Versioned {
                version,
                summary: summary.encode(),
            },
        )
    }

    /// Stores `summary` unless the stored one is at least as new.
    pub fn admit_versioned(&mut self, pos: ColumnPos, summary: Versioned) -> Admission {
        let stamp = self.stamp();
        let admission = self.admit_stamped(pos, summary, stamp);
        self.evict_to_budget(Some(pos));
        admission
    }

    /// Starts a batch of cached columns, more recent than anything stored.
    pub(crate) fn begin_cached(&mut self) {
        let first = self.next_stamp + 1;
        self.next_stamp += CACHED_BATCH_STAMPS;
        self.cached_stamps = first..self.next_stamp + 1;
    }

    /// Like [`Self::admit_versioned`] for columns read from disk nearest first: later ones of
    /// a batch are evicted first, so distant terrain never displaces nearer. A column already
    /// stored joins the batch too.
    pub(crate) fn admit_cached(&mut self, pos: ColumnPos, summary: Versioned) -> Admission {
        if self.cached_stamps.is_empty() {
            self.begin_cached();
        }
        let stamp = self.cached_stamps.end - 1;
        self.cached_stamps.end = stamp;
        let admission = self.admit_stamped(pos, summary, stamp);
        if admission == Admission::Stale {
            self.raise(pos, stamp);
        }
        self.evict_to_budget(None);
        admission
    }

    /// Stores `summary` with recency `stamp`, which no other entry may have, evicting nothing.
    fn admit_stamped(&mut self, pos: ColumnPos, summary: Versioned, stamp: u64) -> Admission {
        if self
            .version(pos)
            .is_some_and(|stored| stored >= summary.version)
        {
            return Admission::Stale;
        }
        let Versioned { version, summary } = summary;
        let bytes = entry_bytes(&summary);
        let admission = match self.entries.get(&pos) {
            Some(old) if old.summary == summary => Admission::Unchanged,
            Some(_) => Admission::Replaced,
            None => Admission::Inserted,
        };
        let entry = Entry {
            summary,
            version,
            stamp,
        };
        if let Some(old) = self.entries.insert(pos, entry) {
            self.retire(pos, &old);
        }
        if self.pinned.contains(&pos) {
            self.pinned_bytes += bytes;
        } else {
            self.recency.insert(stamp, pos);
            self.bytes += bytes;
        }
        if admission != Admission::Unchanged {
            self.changed.insert(pos);
        }
        admission
    }

    /// Decodes the stored summary and marks it recently used.
    pub fn summary(&mut self, pos: ColumnPos) -> Option<Result<ColumnSummary, SummaryDecodeError>> {
        self.touch(pos)?;
        Some(ColumnSummary::decode(&self.entries[&pos].summary.bytes))
    }

    /// The stored summary's version, without changing recency.
    #[must_use]
    pub fn version(&self, pos: ColumnPos) -> Option<u64> {
        self.entries.get(&pos).map(|entry| entry.version)
    }

    /// The stored encoding, without changing recency.
    #[must_use]
    pub fn encoded(&self, pos: ColumnPos) -> Option<&EncodedSummary> {
        self.entries.get(&pos).map(|entry| &entry.summary)
    }

    /// The stored summary with its version, without changing recency.
    pub(crate) fn versioned(&self, pos: ColumnPos) -> Option<Versioned> {
        self.entries.get(&pos).map(|entry| Versioned {
            version: entry.version,
            summary: entry.summary.clone(),
        })
    }

    #[must_use]
    pub fn contains(&self, pos: ColumnPos) -> bool {
        self.entries.contains_key(&pos)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Approximate resident bytes, pinned included, with per-entry overhead.
    #[must_use]
    pub const fn bytes(&self) -> usize {
        self.bytes + self.pinned_bytes
    }

    /// Pins or unpins `pos`, stored yet or not. A pinned summary is never evicted and does not
    /// count against the budget, so the budget bounds only what is cached for later.
    pub fn set_pinned(&mut self, pos: ColumnPos, pinned: bool) {
        let changed = if pinned {
            self.pinned.insert(pos)
        } else {
            self.pinned.remove(&pos)
        };
        if !changed {
            return;
        }
        let stamp = self.stamp();
        let Some(entry) = self.entries.get_mut(&pos) else {
            return;
        };
        let bytes = entry_bytes(&entry.summary);
        if pinned {
            self.recency.remove(&entry.stamp);
            self.bytes -= bytes;
            self.pinned_bytes += bytes;
        } else {
            entry.stamp = stamp;
            self.recency.insert(stamp, pos);
            self.pinned_bytes -= bytes;
            self.bytes += bytes;
            self.evict_to_budget(None);
        }
    }

    /// Positions dropped to fit the budget since the last call, each with the position whose
    /// live write displaced it, if one did.
    pub fn take_evicted(&mut self) -> Vec<(ColumnPos, Option<ColumnPos>)> {
        std::mem::take(&mut self.evicted)
    }

    /// Resident positions whose content was inserted or replaced since the last call.
    pub fn take_changed(&mut self) -> Vec<ColumnPos> {
        std::mem::take(&mut self.changed).into_iter().collect()
    }

    /// Changes the byte budget, evicting the least recently used at once if it shrank.
    pub fn set_budget(&mut self, budget_bytes: usize) {
        self.budget_bytes = budget_bytes;
        self.evict_to_budget(None);
    }

    /// Drops every summary older than `version`, reporting each as changed so its tiles are
    /// rebuilt without it.
    pub fn retain_since(&mut self, version: u64) {
        let stale: Vec<ColumnPos> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.version < version)
            .map(|(pos, _)| *pos)
            .collect();
        for pos in stale {
            if let Some(entry) = self.entries.remove(&pos) {
                self.retire(pos, &entry);
                self.changed.insert(pos);
            }
        }
    }

    /// Drops every summary, as when the namespace changes.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.recency.clear();
        self.bytes = 0;
        self.pinned.clear();
        self.pinned_bytes = 0;
        self.changed.clear();
        self.evicted.clear();
    }

    fn touch(&mut self, pos: ColumnPos) -> Option<()> {
        let stamp = self.stamp();
        self.raise(pos, stamp)
    }

    /// Gives a stored summary recency `stamp` unless it is already more recent.
    fn raise(&mut self, pos: ColumnPos, stamp: u64) -> Option<()> {
        let entry = self.entries.get_mut(&pos)?;
        if stamp > entry.stamp {
            if !self.pinned.contains(&pos) {
                self.recency.remove(&entry.stamp);
                self.recency.insert(stamp, pos);
            }
            entry.stamp = stamp;
        }
        Some(())
    }

    fn retire(&mut self, pos: ColumnPos, old: &Entry) {
        if self.pinned.contains(&pos) {
            self.pinned_bytes -= entry_bytes(&old.summary);
        } else {
            self.recency.remove(&old.stamp);
            self.bytes -= entry_bytes(&old.summary);
        }
    }

    fn stamp(&mut self) -> u64 {
        self.next_stamp += 1;
        self.next_stamp
    }

    /// Drops the least recently used until the rest fit; `written` is the live write needing room.
    fn evict_to_budget(&mut self, written: Option<ColumnPos>) {
        while self.bytes > self.budget_bytes {
            let Some((_, pos)) = self.recency.pop_first() else {
                break;
            };
            if let Some(entry) = self.entries.remove(&pos) {
                self.bytes -= entry_bytes(&entry.summary);
                self.evicted.push((pos, written));
            }
            self.changed.remove(&pos);
        }
    }
}

/// Bytes charged for one entry: its encoding plus map and recency bookkeeping.
fn entry_bytes(summary: &EncodedSummary) -> usize {
    summary.bytes.len()
        + std::mem::size_of::<(ColumnPos, Entry)>()
        + std::mem::size_of::<(u64, ColumnPos)>()
}
