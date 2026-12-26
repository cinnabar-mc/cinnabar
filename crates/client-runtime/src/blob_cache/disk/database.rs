use super::*;
use anyhow::{Context, Result};
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use std::{collections::BTreeSet, path::Path};

pub(super) const BLOBS: TableDefinition<u64, &[u8]> = TableDefinition::new("blobs-v1");
// Length and a persisted logical access timestamp; survives wall-clock changes and restarts.
pub(super) const ACCESS: TableDefinition<u64, (u64, u64)> = TableDefinition::new("access-v1");
pub(super) type ReadBatch = redb::ReadOnlyTable<u64, &'static [u8]>;
const RECORD_BYTES: u64 = 32;
const PAGE_CACHE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub(super) struct Entry {
    pub(super) bytes: u64,
    pub(super) stamp: u64,
}

pub(super) struct Store {
    pub(super) db: Database,
    pub(super) index: HashMap<u64, Entry>,
    pub(super) ages: BTreeSet<(u64, u64)>, // Access stamp, then hash for ties.
    cap: u64,
    compact_above: u64,
    #[cfg(test)]
    pub(super) read_batches: std::cell::Cell<usize>,
    pub(super) bytes: u64,
}

impl Store {
    /// Opens and scans only the metadata table; no blob body is trusted by its index entry.
    pub(super) fn open(path: &Path, cap: u64) -> Result<Self> {
        std::fs::create_dir_all(path.parent().context("blob cache path has no parent")?)?;
        let backend = file::CappedFile::open(path, cap)?;
        let db = Database::builder()
            .set_cache_size(PAGE_CACHE_BYTES)
            .create_with_backend(backend)?;
        let transaction = db.begin_write()?;
        transaction.open_table(BLOBS)?;
        transaction.open_table(ACCESS)?;
        transaction.commit()?;
        let mut store = Self {
            db,
            index: HashMap::new(),
            ages: BTreeSet::new(),
            cap,
            compact_above: next_compaction(cap, 0),
            #[cfg(test)]
            read_batches: Default::default(),
            bytes: 0,
        };
        let read = store.db.begin_read()?;
        let access = read.open_table(ACCESS)?;
        for record in access.iter()? {
            let (hash, value) = record?;
            let (bytes, stamp) = value.value();
            anyhow::ensure!(
                store.index.len() < MAX_DISK_ENTRIES,
                "blob cache index exceeds its entry limit"
            );
            anyhow::ensure!(
                bytes <= protocol::MAX_CLIENT_BLOB_RECONSTRUCTED_BYTES as u64,
                "blob cache entry exceeds its body limit"
            );
            store.record(hash.value(), Entry { bytes, stamp });
        }
        drop(access);
        drop(read);
        // Reapply current limits when opening a store written under a different configuration.
        store.flush(HashMap::new(), HashMap::new())?;
        Ok(store)
    }

    /// Replaces the previous age and charge together, including on a rewrite.
    fn record(&mut self, hash: u64, entry: Entry) {
        if let Some(old) = self.index.insert(hash, entry) {
            self.ages.remove(&(old.stamp, hash));
            self.bytes -= old.bytes + RECORD_BYTES;
        }
        self.ages.insert((entry.stamp, hash));
        self.bytes += entry.bytes + RECORD_BYTES;
    }

    /// The table holds redb's read transaction open until the batch ends.
    pub(super) fn read_batch(&self) -> Result<ReadBatch> {
        #[cfg(test)]
        self.read_batches.set(self.read_batches.get() + 1);
        Ok(self.db.begin_read()?.open_table(BLOBS)?)
    }

    /// Opens a standalone snapshot for tests that inspect a single committed body.
    #[cfg(test)]
    pub(super) fn read(&self, hash: u64) -> Result<Option<Arc<[u8]>>> {
        self.read_in(&self.read_batch()?, hash)
    }

    /// Checks the indexed size before copying a body out of the snapshot.
    pub(super) fn read_in(&self, table: &ReadBatch, hash: u64) -> Result<Option<Arc<[u8]>>> {
        let Some(entry) = self.index.get(&hash) else {
            return Ok(None);
        };
        Self::read_indexed(table, hash, entry.bytes)
    }

    /// Reads from the same immutable transaction on either I/O worker.
    pub(super) fn read_indexed(
        table: &ReadBatch,
        hash: u64,
        bytes: u64,
    ) -> Result<Option<Arc<[u8]>>> {
        let Some(value) = table.get(hash)? else {
            return Ok(None);
        };
        if value.value().len() as u64 != bytes {
            return Ok(None);
        }
        Ok(Some(Arc::from(value.value())))
    }

    /// Deletes a corrupt or incomplete entry atomically; a later request follows the miss path.
    pub(super) fn remove(&mut self, hash: u64) -> Result<()> {
        let write = self.db.begin_write()?;
        write.open_table(BLOBS)?.remove(hash)?;
        write.open_table(ACCESS)?.remove(hash)?;
        write.commit()?;
        if let Some(entry) = self.index.remove(&hash) {
            self.ages.remove(&(entry.stamp, hash));
            self.bytes -= entry.bytes + RECORD_BYTES;
        }
        Ok(())
    }

    /// Commits a coalesced insert/access batch and evicts oldest access stamps in that transaction.
    pub(super) fn flush(
        &mut self,
        writes: HashMap<u64, (Arc<[u8]>, u64)>,
        touches: HashMap<u64, u64>,
    ) -> Result<Vec<u64>> {
        self.commit_batch(writes, touches, redb::Durability::Immediate)
    }

    /// Burst writes can share a durable checkpoint with the next timed flush or shutdown.
    pub(super) fn commit_batch(
        &mut self,
        writes: HashMap<u64, (Arc<[u8]>, u64)>,
        touches: HashMap<u64, u64>,
        durability: redb::Durability,
    ) -> Result<Vec<u64>> {
        let mut evicted = Vec::new();
        let mut write = self.db.begin_write()?;
        write.set_durability(durability)?;
        {
            let mut blobs = write.open_table(BLOBS)?;
            let mut access = write.open_table(ACCESS)?;
            for (hash, (payload, stamp)) in writes {
                if payload.len() as u64 + RECORD_BYTES > self.cap / 4 {
                    continue;
                }
                let entry = Entry {
                    bytes: payload.len() as u64,
                    stamp,
                };
                blobs.insert(hash, payload.as_ref())?;
                access.insert(hash, (entry.bytes, entry.stamp))?;
                self.record(hash, entry);
            }
            for (hash, stamp) in touches {
                if let Some(entry) = self.index.get_mut(&hash)
                    && stamp > entry.stamp
                {
                    access.insert(hash, (entry.bytes, stamp))?;
                    self.ages.remove(&(entry.stamp, hash));
                    self.ages.insert((stamp, hash));
                    entry.stamp = stamp;
                }
            }
            // Trim only the dimension under pressure. A single large body can use the entire tier.
            let high = self.cap / 4;
            let low = high - high / 8;
            let byte_target = if self.bytes > high
                && self
                    .ages
                    .last()
                    .is_some_and(|(_, hash)| self.index[hash].bytes + RECORD_BYTES <= low)
            {
                low
            } else {
                high
            };
            let entry_target = if self.index.len() > MAX_DISK_ENTRIES {
                MAX_DISK_ENTRIES - MAX_DISK_ENTRIES / 8
            } else {
                MAX_DISK_ENTRIES
            };
            while self.bytes > byte_target || self.index.len() > entry_target {
                let (_, hash) = self.ages.pop_first().expect("nonempty blob cache");
                let entry = self.index.remove(&hash).expect("selected victim");
                self.bytes -= entry.bytes + RECORD_BYTES;
                blobs.remove(hash)?;
                access.remove(hash)?;
                evicted.push(hash);
            }
        }
        write.commit()?;
        Ok(evicted)
    }

    /// Retry only after meaningful growth, even if redb could not shrink the file.
    pub(super) fn compact_if_needed(&mut self, path: &Path) -> Result<bool> {
        if std::fs::metadata(path)?.len() <= self.compact_above {
            return Ok(false);
        }
        self.db.compact()?;
        self.compact_above = next_compaction(self.cap, std::fs::metadata(path)?.len());
        Ok(true)
    }
}

/// Require new allocations after an ineffective compaction, with half the file reserved for growth.
pub(super) fn next_compaction(cap: u64, remaining: u64) -> u64 {
    (cap / 2).max(remaining.saturating_add(cap / 16))
}
