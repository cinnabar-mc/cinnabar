//! Compressed in-memory summaries under a byte budget, dropped farthest from the player first.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::{ColumnSummary, EncodedSummary, RegionPos, SummaryDecodeError};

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
    /// Its place in `recent`, or `None` once settled.
    stamp: Option<u64>,
}

/// Compressed summaries of one namespace; content changes are queued for consumers.
#[derive(Debug)]
pub struct SummaryStore {
    entries: HashMap<ColumnPos, Entry>,
    /// Unpinned columns written or used since [`Self::settle`], least recently used first;
    /// dropped only once nothing is settled.
    recent: BTreeMap<u64, ColumnPos>,
    /// Every other unpinned column, by its region's distance from `centre`.
    settled: BTreeMap<(i64, RegionPos), BTreeSet<ColumnPos>>,
    centre: ColumnPos,
    next_stamp: u64,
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
            recent: BTreeMap::new(),
            settled: BTreeMap::new(),
            centre: ColumnPos::new(0, 0),
            next_stamp: 0,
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
        let admission = self.place(pos, summary, Some(stamp));
        self.evict_to_budget(Some(pos));
        admission
    }

    /// Like [`Self::admit_versioned`] for a column read from disk, but it only displaces
    /// settled columns in regions farther than its own. Without any, it is dropped itself.
    pub(crate) fn admit_cached(&mut self, pos: ColumnPos, summary: Versioned) {
        self.place(pos, summary, None);
        while self.bytes > self.budget_bytes {
            let farther = self
                .farthest()
                .filter(|farthest| self.rank(*farthest).0 > self.rank(pos).0);
            self.discard(farther.unwrap_or(pos), None);
            if farther.is_none() {
                break;
            }
        }
    }

    /// Measures distances from `centre` from now on.
    pub(crate) fn set_centre(&mut self, centre: ColumnPos) {
        self.centre = centre;
        self.settled = std::mem::take(&mut self.settled)
            .into_iter()
            .map(|((_, region), columns)| ((region.distance_squared(centre), region), columns))
            .collect();
    }

    /// Ranks the recent columns by distance too, so columns read from disk may displace them.
    pub(crate) fn settle(&mut self) {
        for pos in std::mem::take(&mut self.recent).into_values() {
            if let Some(entry) = self.entries.get_mut(&pos) {
                entry.stamp = None;
            }
            let rank = self.rank(pos);
            self.settled.entry(rank).or_default().insert(pos);
        }
    }

    /// Stores `summary` as recent with a fresh `stamp`, or settled without one, evicting nothing.
    fn place(&mut self, pos: ColumnPos, summary: Versioned, stamp: Option<u64>) -> Admission {
        if self
            .version(pos)
            .is_some_and(|stored| stored >= summary.version)
        {
            return Admission::Stale;
        }
        let Versioned { version, summary } = summary;
        let admission = match self.entries.get(&pos) {
            Some(old) if old.summary == summary => Admission::Unchanged,
            Some(_) => Admission::Replaced,
            None => Admission::Inserted,
        };
        self.unlink(pos);
        let entry = Entry {
            summary,
            version,
            stamp,
        };
        self.entries.insert(pos, entry);
        self.link(pos, stamp);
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
        if self.pinned.contains(&pos) == pinned {
            return;
        }
        self.unlink(pos);
        if pinned {
            self.pinned.insert(pos);
        } else {
            self.pinned.remove(&pos);
        }
        let stamp = self.stamp();
        self.link(pos, Some(stamp));
        self.evict_to_budget(None);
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

    /// Changes the byte budget, evicting at once if it shrank.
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
            self.unlink(pos);
            self.entries.remove(&pos);
            self.changed.insert(pos);
        }
    }

    /// Drops every summary, as when the namespace changes.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.recent.clear();
        self.settled.clear();
        self.bytes = 0;
        self.pinned.clear();
        self.pinned_bytes = 0;
        self.changed.clear();
        self.evicted.clear();
    }

    fn touch(&mut self, pos: ColumnPos) -> Option<()> {
        self.contains(pos).then(|| {
            let stamp = self.stamp();
            self.unlink(pos);
            self.link(pos, Some(stamp));
        })
    }

    /// Counts a stored column and queues it for eviction unless it is pinned.
    fn link(&mut self, pos: ColumnPos, stamp: Option<u64>) {
        let rank = self.rank(pos);
        let Some(entry) = self.entries.get_mut(&pos) else {
            return;
        };
        entry.stamp = stamp;
        let bytes = entry_bytes(&entry.summary);
        if self.pinned.contains(&pos) {
            self.pinned_bytes += bytes;
            return;
        }
        self.bytes += bytes;
        if let Some(stamp) = stamp {
            self.recent.insert(stamp, pos);
        } else {
            self.settled.entry(rank).or_default().insert(pos);
        }
    }

    /// Undoes [`Self::link`], before the column changes, leaves or is pinned or unpinned.
    fn unlink(&mut self, pos: ColumnPos) {
        let rank = self.rank(pos);
        let Some(entry) = self.entries.get(&pos) else {
            return;
        };
        let bytes = entry_bytes(&entry.summary);
        if self.pinned.contains(&pos) {
            self.pinned_bytes -= bytes;
            return;
        }
        self.bytes -= bytes;
        if let Some(stamp) = entry.stamp {
            self.recent.remove(&stamp);
        } else if let Some(columns) = self.settled.get_mut(&rank) {
            columns.remove(&pos);
            if columns.is_empty() {
                self.settled.remove(&rank);
            }
        }
    }

    fn stamp(&mut self) -> u64 {
        self.next_stamp += 1;
        self.next_stamp
    }

    /// Where a settled column waits for eviction, the greatest going first.
    fn rank(&self, pos: ColumnPos) -> (i64, RegionPos) {
        let region = RegionPos::of(pos);
        (region.distance_squared(self.centre), region)
    }

    /// A settled column of the region farthest from the centre.
    fn farthest(&self) -> Option<ColumnPos> {
        let (_, columns) = self.settled.last_key_value()?;
        columns.last().copied()
    }

    /// Drops columns until the rest fit; `written` is the live write needing room.
    fn evict_to_budget(&mut self, written: Option<ColumnPos>) {
        while self.bytes > self.budget_bytes {
            let oldest = || self.recent.first_key_value().map(|(_, pos)| *pos);
            let Some(pos) = self.farthest().or_else(oldest) else {
                break;
            };
            self.discard(pos, written);
        }
    }

    /// Drops one column for the budget.
    fn discard(&mut self, pos: ColumnPos, written: Option<ColumnPos>) {
        self.unlink(pos);
        self.entries.remove(&pos);
        self.changed.remove(&pos);
        self.evicted.push((pos, written));
    }
}

/// Bytes charged for one entry: its encoding plus map and recency bookkeeping.
fn entry_bytes(summary: &EncodedSummary) -> usize {
    summary.bytes.len()
        + std::mem::size_of::<(ColumnPos, Entry)>()
        + std::mem::size_of::<(u64, ColumnPos)>()
}
