use super::*;
use anyhow::Result;
use database::Store;
use std::{sync::mpsc, time::Instant};

/// Owns all filesystem work and converts a terminal storage failure into memory-only operation.
pub(super) fn run(
    path: PathBuf,
    cap: u64,
    limits: BlobCacheLimits,
    cache: WeakClientBlobCache,
    shared: Arc<Shared>,
) {
    if let Err(error) = service(&path, cap, limits, &cache, &shared) {
        tracing::warn!(%error, path = %path.display(), "blob disk cache unavailable; using memory only");
        let mut mailbox = shared.mailbox.lock().unwrap_or_else(|e| e.into_inner());
        mailbox.failed = true;
        mailbox.keys.clear();
        mailbox.writes.clear();
        mailbox.write_order.clear();
        mailbox.touches.clear();
        mailbox.reads.clear();
        mailbox.queued_bytes = 0;
        mailbox.read_hashes = 0;
    }
}

/// Loads the key index, warms recent bodies, and services reads ahead of batched writes.
fn service(
    path: &std::path::Path,
    cap: u64,
    limits: BlobCacheLimits,
    cache: &WeakClientBlobCache,
    shared: &Shared,
) -> Result<()> {
    let mut store = Store::open(path, cap)?;
    {
        let mut mailbox = shared.mailbox.lock().unwrap_or_else(|e| e.into_inner());
        let previous = store.ages.last().map_or(0, |entry| entry.0);
        mailbox.clock = mailbox.clock.saturating_add(previous);
        for (_, stamp) in mailbox.writes.values_mut() {
            *stamp = stamp.saturating_add(previous)
        }
        for stamp in mailbox.touches.values_mut() {
            *stamp = stamp.saturating_add(previous)
        }
        mailbox.keys.extend(store.index.keys().copied());
        mailbox.ready = true;
    }
    let mut warm_bytes = 0u64;
    let mut selected = Vec::new();
    for &(_, hash) in store.ages.iter().rev() {
        if selected.len() >= protocol::MAX_CLIENT_BLOB_CACHE_ENTRIES / 2 {
            break;
        }
        let bytes = store.index[&hash].bytes;
        if warm_bytes.saturating_add(bytes) <= limits.trim_floor_bytes as u64 {
            warm_bytes += bytes;
            selected.push(hash);
        }
    }
    let reader = ReadAhead::start();
    let mut last_flush = Instant::now();
    let mut last_sync = last_flush;
    let mut deferred = false;
    // Admit older selected bodies first, so the memory LRU retains the newest bodies longest.
    // Once a join starts demand reads, stop warming to avoid evicting its requested working set.
    if !selected.is_empty() {
        let batch = store.read_batch()?;
        while let Some(hash) = selected.pop() {
            if service_reads(&mut store, cache, shared, reader.as_ref())? {
                break;
            }
            let payload = store.read_in(&batch, hash)?;
            admit(&mut store, cache, shared, hash, payload)?;
            if shared
                .mailbox
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .stopping
            {
                break;
            }
        }
    }
    loop {
        service_reads(&mut store, cache, shared, reader.as_ref())?;
        let (writes, touches, stopping) = {
            let mut mailbox = shared.mailbox.lock().unwrap_or_else(|e| e.into_inner());
            let due = last_flush.elapsed() >= FLUSH_INTERVAL
                || mailbox.queued_bytes >= WRITE_BATCH_BYTES
                || mailbox.writes.len() >= WRITE_BATCH_ENTRIES
                || mailbox.stopping;
            if !due {
                if !mailbox.reads.is_empty() {
                    drop(mailbox);
                    continue;
                }
                let wait = FLUSH_INTERVAL.saturating_sub(last_flush.elapsed());
                let _ = shared
                    .wake
                    .wait_timeout(mailbox, wait)
                    .unwrap_or_else(|e| e.into_inner());
                continue;
            }
            // Some bodies arrived before the startup index or the previous commit was visible.
            let mut writes = mailbox.take_writes();
            writes.retain(|hash, (_, stamp)| {
                if !mailbox.keys.contains(hash) {
                    return true;
                }
                let age = mailbox.touches.entry(*hash).or_default();
                *age = (*age).max(*stamp);
                false
            });
            (
                writes,
                std::mem::take(&mut mailbox.touches),
                mailbox.stopping,
            )
        };
        let checkpoint = stopping || last_sync.elapsed() >= FLUSH_INTERVAL;
        if !writes.is_empty() || !touches.is_empty() || (deferred && checkpoint) {
            let written = writes.keys().copied().collect::<Vec<_>>();
            let evicted = if checkpoint {
                last_sync = Instant::now();
                deferred = false;
                store.flush(writes, touches)?
            } else {
                deferred = true;
                store.commit_batch(writes, touches, redb::Durability::None)?
            };
            // Access-only batches neither scan the index nor compact blob pages.
            if !written.is_empty() {
                store.compact_if_needed(path)?;
                let mut mailbox = shared.mailbox.lock().unwrap_or_else(|e| e.into_inner());
                for hash in evicted {
                    mailbox.keys.remove(&hash);
                }
                for hash in written {
                    if store.index.contains_key(&hash) {
                        mailbox.keys.insert(hash);
                    }
                }
            }
        }
        last_flush = Instant::now();
        if stopping {
            return Ok(());
        }
    }
}

/// One speculative body per database. The owner still verifies and admits in request order.
struct ReadAhead {
    requests: mpsc::SyncSender<Option<ReadJob>>,
    answers: mpsc::Receiver<Result<Option<Arc<[u8]>>>>,
    worker: Option<JoinHandle<()>>,
}

struct ReadJob {
    batch: Arc<database::ReadBatch>,
    hash: u64,
    bytes: u64,
}

impl Drop for ReadAhead {
    fn drop(&mut self) {
        let _ = self.requests.send(None);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl ReadAhead {
    /// A missing helper leaves demand reads on the existing disk worker.
    fn start() -> Option<Self> {
        let (requests, inbox) = mpsc::sync_channel::<Option<ReadJob>>(1);
        let (outbox, answers) = mpsc::sync_channel(1);
        let worker = std::thread::Builder::new()
            .name("blob-read-ahead".into())
            .spawn(move || {
                while let Ok(Some(job)) = inbox.recv() {
                    let body = Store::read_indexed(&job.batch, job.hash, job.bytes);
                    drop(job);
                    if outbox.send(body).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            requests,
            answers,
            worker: Some(worker),
        })
    }
}

/// Drains a bounded read batch without holding the mailbox or protocol cache lock during I/O.
fn service_reads(
    store: &mut Store,
    cache: &WeakClientBlobCache,
    shared: &Shared,
    reader: Option<&ReadAhead>,
) -> Result<bool> {
    let requests = {
        let mut mailbox = shared.mailbox.lock().unwrap_or_else(|e| e.into_inner());
        mailbox.read_hashes = 0;
        std::mem::take(&mut mailbox.reads)
    };
    if requests.is_empty() {
        return Ok(false);
    }
    let batch = Arc::new(store.read_batch()?);
    for request in requests {
        let mut prefetched = None;
        service_request(request, |hash, next| {
            let payload = if let Some(payload) = prefetched.take() {
                payload
            } else if let (Some(reader), Some(next)) = (reader, next)
                && let Some(entry) = store.index.get(&next)
                && entry.bytes + store.index.get(&hash).map_or(0, |entry| entry.bytes)
                    <= MAX_QUEUED_BYTES as u64
                && reader
                    .requests
                    .send(Some(ReadJob {
                        batch: Arc::clone(&batch),
                        hash: next,
                        bytes: entry.bytes,
                    }))
                    .is_ok()
            {
                let body = store.read_in(&batch, hash)?;
                let admitted = admit(store, cache, shared, hash, body)?;
                // Drain even on expiry so a subsequent request cannot receive this answer.
                prefetched = Some(reader.answers.recv()?);
                return Ok(admitted);
            } else {
                store.read_in(&batch, hash)
            };
            admit(store, cache, shared, hash, payload?)
        })?;
    }
    Ok(true)
}

/// Stops a request between loads when its caller no longer waits for the prefetched bodies.
fn service_request(
    request: ReadRequest,
    mut load: impl FnMut(u64, Option<u64>) -> Result<bool>,
) -> Result<()> {
    let mut hashes = request.hashes.into_iter().peekable();
    while let Some(hash) = hashes.next() {
        if request.done.is_closed() {
            break;
        }
        load(hash, hashes.peek().copied())?;
    }
    let _ = request.done.send(());
    Ok(())
}

/// Validates before admitting a disk body and removes corrupt records without session errors.
fn admit(
    store: &mut Store,
    cache: &WeakClientBlobCache,
    shared: &Shared,
    hash: u64,
    payload: Option<Arc<[u8]>>,
) -> Result<bool> {
    let Some(payload) = payload else {
        store.remove(hash)?;
        shared
            .mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys
            .remove(&hash);
        return Ok(false);
    };
    match cache.admit(hash, payload) {
        Ok(admitted) => Ok(admitted),
        Err(protocol::BlobCacheError::HashMismatch { .. }) => {
            store.remove(hash)?;
            shared
                .mailbox
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .keys
                .remove(&hash);
            Ok(false)
        }
        Err(_) => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consecutive_requests_share_one_snapshot_and_validate_each_body() {
        let temp = tempfile::tempdir().unwrap();
        let mut store =
            Store::open(&temp.path().join("blobs.redb"), CLIENT_BLOB_DISK_CAP_BYTES).unwrap();
        let cache = ClientBlobCache::default();
        let shared = Shared::default();
        let hashes = [b"one", b"two", b"bad"].map(|bytes| protocol::client_blob_hash(bytes));
        let writes = HashMap::from([
            (hashes[0], (Arc::<[u8]>::from(*b"one"), 1)),
            (hashes[1], (Arc::from(*b"two"), 2)),
            (hashes[2], (Arc::from(*b"???"), 3)),
        ]);
        store.flush(writes, HashMap::new()).unwrap();
        let mut waiting = Vec::new();
        for hashes in [vec![hashes[0], hashes[2]], vec![hashes[1]]] {
            let (done, receiver) = oneshot::channel();
            shared
                .mailbox
                .lock()
                .unwrap()
                .reads
                .push_back(ReadRequest { hashes, done });
            waiting.push(receiver);
        }
        let reader = ReadAhead::start().unwrap();
        assert!(service_reads(&mut store, &cache.downgrade(), &shared, Some(&reader)).unwrap());
        assert!(!service_reads(&mut store, &cache.downgrade(), &shared, Some(&reader)).unwrap());
        assert_eq!(store.read_batches.get(), 1);
        assert!(waiting.iter_mut().all(|done| done.try_recv().is_ok()));
        assert!(cache.contains(hashes[0]) && cache.contains(hashes[1]));
        assert!(!cache.contains(hashes[2]) && !store.index.contains_key(&hashes[2]));
    }

    /// Expiration during the first load prevents all remaining reads without relying on timing.
    #[test]
    fn blob_cache_prefetch_stops_when_request_expires_during_load() {
        let (done, receiver) = oneshot::channel();
        let request = ReadRequest {
            hashes: vec![1, 2, 3],
            done,
        };
        let mut receiver = Some(receiver);
        let mut loaded = Vec::new();
        service_request(request, |hash, next| {
            assert_eq!(next, Some(2));
            loaded.push(hash);
            drop(receiver.take());
            Ok(true)
        })
        .unwrap();
        assert_eq!(loaded, [1]);
    }
}
