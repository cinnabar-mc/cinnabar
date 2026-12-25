//! Columns writeback had no room for: what to queue again, and which older copies are outdated.

use super::*;
use crate::config::MAX_REFUSED_REGIONS;

/// One region's refused columns.
struct RefusedRegion {
    /// First version refused, so the region waiting longest is queued first.
    since: u64,
    /// Newest refused version of each column.
    columns: BTreeMap<ColumnPos, u64>,
    /// The summary store may still hold some of them, so they can be queued again.
    retry: bool,
}

/// Refused column versions of each world, in at most [`MAX_REFUSED_REGIONS`] regions.
#[derive(Default)]
pub(super) struct RefusedWrites(BTreeMap<(WorldKey, RegionPos), RefusedRegion>);

impl RefusedWrites {
    /// Remembers a version writeback did not take; `retry` when the store holds it. At the
    /// limit the oldest region is forgotten, those that cannot be queued again first.
    pub(super) fn record(&mut self, world: WorldKey, pos: ColumnPos, version: u64, retry: bool) {
        let key = (world, RegionPos::of(pos));
        if self.0.len() >= MAX_REFUSED_REGIONS
            && !self.0.contains_key(&key)
            && let Some(oldest) = self
                .0
                .iter()
                .min_by_key(|(_, region)| (region.retry, region.since))
                .map(|(key, _)| *key)
        {
            self.0.remove(&oldest);
        }
        let region = self.0.entry(key).or_insert_with(|| RefusedRegion {
            since: version,
            columns: BTreeMap::new(),
            retry,
        });
        if retry && !region.retry {
            region.since = version;
            region.retry = true;
        }
        let newest = region.columns.entry(pos).or_insert(version);
        *newest = version.max(*newest);
    }

    /// True when a version of the column newer than `version` was refused.
    pub(super) fn outranks(&self, world: WorldKey, pos: ColumnPos, version: u64) -> bool {
        self.0
            .get(&(world, RegionPos::of(pos)))
            .and_then(|region| region.columns.get(&pos))
            .is_some_and(|refused| *refused > version)
    }

    /// Forgets a column's refusal once a version at least as new is queued.
    pub(super) fn settle(&mut self, world: WorldKey, pos: ColumnPos, version: u64) {
        let key = (world, RegionPos::of(pos));
        let Some(region) = self.0.get_mut(&key) else {
            return;
        };
        if region
            .columns
            .get(&pos)
            .is_some_and(|refused| *refused <= version)
        {
            region.columns.remove(&pos);
            if region.columns.is_empty() {
                self.0.remove(&key);
            }
        }
    }

    /// The region that has waited longest to be queued again.
    fn next_retry(&self) -> Option<(WorldKey, RegionPos)> {
        self.0
            .iter()
            .filter(|(_, region)| region.retry)
            .min_by_key(|(_, region)| region.since)
            .map(|(key, _)| *key)
    }

    /// True while a refused column may still be queued again.
    pub(super) fn has_retries(&self) -> bool {
        self.next_retry().is_some()
    }

    /// Forgets every world except `kept`.
    pub(super) fn retain_worlds(&mut self, kept: [Option<WorldKey>; 2]) {
        self.0.retain(|(world, _), _| kept.contains(&Some(*world)));
    }
}

impl FarTerrainCache {
    /// Queues refused columns again from memory, one region at a time, while writeback has
    /// room. Only the current world's columns are in memory, so only its regions wait here.
    pub(super) fn retry_refused(&mut self, budget: &mut SummaryBudget) {
        let Some(namespace) = self.namespace else {
            return;
        };
        while let Some(key) = self.refused.next_retry() {
            if !self.has_write_room(namespace, key.1) {
                return;
            }
            for (pos, column) in self.refused_in_memory(key) {
                if !budget.take(column.summary.bytes.len()) {
                    return;
                }
                self.try_queue_write(namespace, pos, &column, None);
            }
            // Whatever is left was evicted: it cannot be written, but still outranks disk.
            if let Some(region) = self.refused.0.get_mut(&key) {
                region.retry = false;
            }
        }
    }

    /// Hands refused columns to the retiring visit before the store holding them is cleared.
    pub(super) fn retire_refused(&mut self, columns: &mut Vec<(ColumnPos, Versioned)>) {
        while let Some(key) = self.refused.next_retry() {
            for (pos, column) in self.refused_in_memory(key) {
                retain_unresolved(columns, pos, column);
            }
            if let Some(region) = self.refused.0.get_mut(&key) {
                region.retry = false;
            }
        }
    }

    /// A refused region's columns that the store still holds.
    fn refused_in_memory(&self, key: (WorldKey, RegionPos)) -> Vec<(ColumnPos, Versioned)> {
        self.refused.0.get(&key).map_or_else(Vec::new, |region| {
            region
                .columns
                .keys()
                .filter_map(|&pos| Some((pos, self.store.versioned(pos)?)))
                .collect()
        })
    }
}
