//! Shared, bounded plaintext storage with persistent per-entry content hashes.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

use crate::{AdmissionError, fingerprint::hash_bytes};

/// Each admitted stack retains at most 64 MiB of plaintext, evicting in insertion order.
/// Cloned packs share the budget; composing independently admitted stacks keeps their budgets.
/// Hashes survive eviction and are bounded by the admitted entry count. Active readers and
/// returned file copies own their bytes separately from this retained-storage budget.
pub(crate) const MAX_CACHED_READ_BYTES: usize = 64 * 1024 * 1024;

/// Inflated `__brarchive` container blocks retained for member reads. Kept separate from the
/// file budget so caching a member cannot evict the block it was copied from.
pub(crate) const MAX_CACHED_CONTAINER_BYTES: usize = 16 * 1024 * 1024;

type Bytes = Arc<[u8]>;
type Fingerprint = Result<[u8; 32], AdmissionError>;

#[derive(Debug, Default)]
pub(crate) struct Retained {
    files: HashMap<usize, (Bytes, Arc<CachedEntry>)>,
    order: VecDeque<usize>,
    bytes: usize,
}

#[derive(Debug)]
pub(crate) struct ReadCache {
    budget: usize,
    fingerprints: bool,
    next_id: AtomicUsize,
    retained: Mutex<Retained>,
}

#[derive(Debug)]
pub(crate) struct CachedEntry {
    id: usize,
    loading: Mutex<()>,
    pub(crate) fingerprint: OnceLock<Fingerprint>,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) reads: AtomicUsize,
}

impl Default for ReadCache {
    fn default() -> Self {
        Self::new(MAX_CACHED_READ_BYTES)
    }
}

impl ReadCache {
    /// Returns retained payload bytes for deterministic budget checks.
    #[cfg(test)]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.retained
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .bytes
    }

    /// Creates a cache whose retained payloads never exceed `budget` bytes.
    pub(crate) fn new(budget: usize) -> Self {
        Self {
            budget,
            fingerprints: true,
            next_id: AtomicUsize::new(0),
            retained: Mutex::default(),
        }
    }

    /// Skips hashing payloads whose fingerprints are never requested.
    pub(crate) fn without_fingerprints(mut self) -> Self {
        self.fingerprints = false;
        self
    }

    /// Detaches every retained payload without freeing it; later reads inflate again.
    pub(crate) fn take_retained(&self) -> Retained {
        std::mem::take(&mut *self.retained.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Drops the retained payloads of entries that will never be read.
    pub(crate) fn discard(&self, entries: &[Arc<CachedEntry>]) {
        let mut retained = self.retained.lock().unwrap_or_else(|e| e.into_inner());
        let Retained {
            files,
            order,
            bytes,
        } = &mut *retained;
        for entry in entries {
            *bytes -= files
                .remove(&entry.id)
                .map_or(0, |(payload, _)| payload.len());
        }
        order.retain(|id| files.contains_key(id));
    }

    /// Assigns a distinct entry identity shared by logical aliases and cloned packs.
    pub(crate) fn entry(&self) -> Arc<CachedEntry> {
        Arc::new(CachedEntry {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            loading: Mutex::default(),
            fingerprint: OnceLock::new(),
            #[cfg(any(test, feature = "test-support"))]
            reads: AtomicUsize::new(0),
        })
    }

    /// Reads under the entry lock so concurrent subscribers inflate and decrypt only once.
    pub(crate) fn read(
        &self,
        entry: &Arc<CachedEntry>,
        load: impl FnOnce() -> Result<Box<[u8]>, AdmissionError>,
    ) -> Result<Bytes, AdmissionError> {
        let _guard = entry.loading.lock().unwrap_or_else(|e| e.into_inner());
        self.load(entry, load)
    }

    /// Computes the fingerprint only on demand or when the byte budget evicts a file.
    pub(crate) fn fingerprint(
        &self,
        entry: &Arc<CachedEntry>,
        load: impl FnOnce() -> Result<Box<[u8]>, AdmissionError>,
    ) -> Fingerprint {
        let _guard = entry.loading.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&result) = entry.fingerprint.get() {
            return result;
        }
        let bytes = self.load(entry, load)?;
        *entry.fingerprint.get_or_init(|| Ok(hash_bytes(&bytes)))
    }

    /// Loads a missing payload while its caller holds only this entry's lock.
    fn load(
        &self,
        entry: &Arc<CachedEntry>,
        load: impl FnOnce() -> Result<Box<[u8]>, AdmissionError>,
    ) -> Result<Bytes, AdmissionError> {
        if let Some(&Err(error)) = entry.fingerprint.get() {
            return Err(error);
        }
        if let Some(bytes) = self
            .retained
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .files
            .get(&entry.id)
            .map(|(bytes, _)| Arc::clone(bytes))
        {
            return Ok(bytes);
        }
        #[cfg(any(test, feature = "test-support"))]
        entry.reads.fetch_add(1, Ordering::Relaxed);
        let bytes: Bytes = load().map(Arc::from).inspect_err(|&error| {
            let _ = entry.fingerprint.set(Err(error));
        })?;
        if bytes.len() <= self.budget && self.budget != 0 {
            let mut retired = Vec::new();
            let mut retained = self.retained.lock().unwrap_or_else(|e| e.into_inner());
            while retained.bytes + bytes.len() > self.budget {
                let oldest = retained.order.pop_front().expect("retained payload exists");
                let payload = retained.files.remove(&oldest).expect("queued entry");
                retained.bytes -= payload.0.len();
                retired.push(payload);
            }
            retained.bytes += bytes.len();
            retained.order.push_back(entry.id);
            retained
                .files
                .insert(entry.id, (Arc::clone(&bytes), Arc::clone(entry)));
            drop(retained);
            if self.fingerprints {
                for (payload, old) in retired {
                    old.fingerprint.get_or_init(|| Ok(hash_bytes(&payload)));
                }
            }
        }
        Ok(bytes)
    }
}
