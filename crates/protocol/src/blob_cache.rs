use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::mem::size_of;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, MutexGuard};

use bedrock_protocol_1_26_70::enums::SubChunkRequestResult;
use bedrock_protocol_1_26_70::packets::{self, ClientCacheMissResponse, LevelChunk, SubChunk};
use bedrock_protocol_1_26_70::types::{DimensionType, MissingBlobData, SubChunkData};
#[cfg(test)]
use bedrock_protocol_1_26_70::wire;
use thiserror::Error;

/// Unwraps the dimension ID 1.26.40 wraps in a `DimensionType` newtype.
pub(crate) fn dimension_id(dimension: &DimensionType) -> i32 {
    dimension.0
}

use crate::{
    ChunkResyncEvent, LevelChunkEvent, Packet, SubChunkBatchEvent, SubChunkEntryEvent,
    SubChunkReplyAdmissionEvent, SubChunkResult, WorldEvent,
};
use bytes::Bytes;

#[cfg(test)]
static RECOVERY_ORDER_COMPARISONS: AtomicUsize = AtomicUsize::new(0);

mod persistence;
pub use persistence::{BlobCacheStore, WeakClientBlobCache};
mod requested_hashes;
use requested_hashes::RequestedBlobHashes;

mod resolver;
pub use resolver::{BlobCacheReady, BlobCacheStatus};

/// Independent ceiling on retained blob-entry metadata, including tiny payloads.
pub const MAX_CLIENT_BLOB_CACHE_ENTRIES: usize = 65_536;

pub const CLIENT_BLOB_CACHE_TRIM_TRIGGER_BYTES: usize = 100 * 1024 * 1024;
pub const CLIENT_BLOB_CACHE_TRIM_FLOOR_BYTES: usize = 80 * 1024 * 1024;
/// Mojang's cache design limits each `ClientCacheBlobStatusPacket` to 4,095 IDs:
/// <https://gist.github.com/Tomcc/4be79d3eafcd158c5059abd4ab2e8d35>.
pub const MAX_CLIENT_BLOB_HASHES_PER_PACKET: usize = 4_095;
/// Cinnabar's own memory-safety bound, not a Bedrock protocol limit.
///
/// Version-matched BDS 1.26.32.2 at radius 16 legitimately drove more than 256 cached packet
/// transactions concurrently; healthy pre-pressure runs measured high-water marks of 845 and
/// 1,194. Retaining 2,048 transactions covers that observed vanilla burst while the independent
/// 64 MiB aggregate byte bound below remains the primary remotely controlled memory ceiling.
pub const MAX_CLIENT_BLOB_PENDING_TRANSACTIONS: usize = 2_048;
/// Cinnabar's maximum aggregate accounted bytes across retained cached transactions.
///
/// This is a Cinnabar memory-safety bound, not a vanilla or protocol limit. It independently
/// charges decoded packet containers and inline payload capacities retained while cache misses are
/// unresolved, even when reconstruction size is unknown and no cached payload is staged.
pub const MAX_CLIENT_BLOB_PENDING_BYTES: usize = 64 * 1024 * 1024;
/// Shared payload is charged once across all pins, independently of transaction metadata.
/// This is Cinnabar's safety ceiling, not a vanilla cache-size rule.
const MAX_CLIENT_BLOB_PINNED_BYTES: usize = MAX_CLIENT_BLOB_PENDING_BYTES;
/// Cinnabar's maximum queued chunk-resync events awaiting emission and conservatively reserved
/// by retained cached transactions. This matches the transaction ceiling so a legitimate
/// version-matched BDS burst does not become recovery pressure before it becomes transaction
/// pressure. `pop_ready` drains recovery ahead of cached output, and duplicate column recoveries
/// coalesce, keeping the concrete queue bounded independently from the reservation count.
pub const MAX_CLIENT_BLOB_RECOVERY_READY_EVENTS: usize = 2_048;
/// Ordinary decoded work is retained independently from cache transactions. At its quota,
/// bounded raw read-ahead receives missing bodies while retaining later ordinary packets.
pub const MAX_CLIENT_BLOB_ORDINARY_READY_EVENTS: usize = 64;
/// The transport retains at most 16 MiB of deferred raw packet data. Two frames of headroom cover
/// decoded container allocation overhead without coupling ordinary traffic to cache limits.
pub const MAX_CLIENT_BLOB_ORDINARY_READY_BYTES: usize = 32 * 1024 * 1024;
/// Cinnabar's maximum aggregate payload bytes allocated while reconstructing one cached packet.
///
/// This is a Cinnabar memory-safety bound, not a vanilla or protocol limit. It matches the
/// independently bounded 32 MiB ordinary-ready byte lane so one remotely controlled cached packet
/// cannot allocate more payload memory than that entire lane. Every blob reference contributes its
/// payload length, including duplicate references, because reconstruction copies each occurrence.
pub const MAX_CLIENT_BLOB_RECONSTRUCTED_BYTES: usize = 32 * 1024 * 1024;
/// Cinnabar's maximum pinned cache payload retained for one unresolved transaction.
///
/// This is a Cinnabar memory-safety bound, not a vanilla or protocol limit. Unique cached blob
/// payloads are charged on initial classification and as solicited misses arrive.
pub const MAX_CLIENT_BLOB_STAGED_BYTES_PER_TRANSACTION: usize = 32 * 1024 * 1024;
/// Cinnabar's maximum aggregate accounted bytes across retained reconstructed outputs.
///
/// This is a Cinnabar memory-safety bound, not a vanilla or protocol limit. Accounted bytes include
/// reconstructed payload capacities and their decoded packet containers.
pub const MAX_CLIENT_BLOB_READY_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobCacheLimits {
    pub trim_trigger_bytes: usize,
    pub trim_floor_bytes: usize,
}

impl Default for BlobCacheLimits {
    fn default() -> Self {
        Self {
            trim_trigger_bytes: CLIENT_BLOB_CACHE_TRIM_TRIGGER_BYTES,
            trim_floor_bytes: CLIENT_BLOB_CACHE_TRIM_FLOOR_BYTES,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BlobCacheStats {
    pub hashes_classified: u64,
    pub hits: u64,
    pub misses: u64,
    /// Absent hash references suppressed because another pending transaction already owns them.
    pub redundant_missing_requests: u64,
    pub admitted_blobs: u64,
    pub rejected_blobs: u64,
    pub evictions: u64,
    pub pending_transactions: usize,
    pub pending_bytes: usize,
    pub cache_pinned_bytes: usize,
    pub cache_payload_bytes: usize,
    /// Hash-table element capacity, excluding allocator and control-byte overhead.
    pub cache_metadata_capacity_bytes: usize,
    pub miss_response_peak_bytes: usize,
    pub retained_cached_transactions: usize,
    pub ordinary_ready_events: usize,
    pub ordinary_ready_bytes: usize,
    pub recovery_ready_events: usize,
    pub recovery_ready_bytes: usize,
    pub pending_resets: u64,
    pub skipped_packets: u64,
    pub skipped_world_events: u64,
    pub skipped_cached_packets: u64,
    pub skipped_miss_responses: u64,
    pub empty_miss_responses: u64,
    pub cached_packet_semantic_shape: u64,
    pub cached_packet_transaction_pressure: u64,
    pub cached_packet_pending_pressure: u64,
    pub cached_packet_reconstruction_pressure: u64,
    pub cached_packet_staged_pressure: u64,
    pub cached_packet_ready_pressure: u64,
    /// Responses with unneeded blobs; useful entries in mixed responses may still be admitted.
    pub miss_response_unsolicited: u64,
    pub miss_response_integrity_rejection: u64,
    pub miss_response_cache_pressure: u64,
    pub abandoned_cached_transactions: u64,
    /// Distinct recovery events queued after coalescing.
    ///
    /// Two abandoned transactions recovering the same column produce one
    /// `recovery_ready` entry and increment this once, so it tracks live
    /// recovery traffic rather than pre-coalescing demand. A recovery returned
    /// inline on a status packet is counted when it is queued.
    pub recovery_requests: u64,
    pub ordinary_backpressure: u64,
    /// Times retained ordinary work had no abandonable cached blocker, counted once per episode.
    pub ordinary_lane_stalls: u64,
    pub reconstructed_level_chunks: u64,
    pub reconstructed_sub_chunks: u64,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum BlobCacheError {
    #[error("cached LevelChunk hash count {actual} does not match expected {expected}")]
    InvalidLevelChunkHashCount { actual: usize, expected: usize },
    #[error("cached LevelChunk has invalid sub-chunk count {0}")]
    InvalidLevelChunkCount(u32),
    #[error("packet is not a cached LevelChunk or SubChunk")]
    NotCachedPacket,
    #[error("cache miss response contains unsolicited hash {0:#018x}")]
    UnsolicitedBlob(u64),
    #[error("cache miss response hash {claimed:#018x} disagrees with payload hash {actual:#018x}")]
    HashMismatch { claimed: u64, actual: u64 },
    #[error("cache miss response contains conflicting payloads for hash {0:#018x}")]
    ConflictingDuplicate(u64),
    #[error("cached transaction references a missing blob after resolution: {0:#018x}")]
    MissingResolvedBlob(u64),
    #[error("cached pinned payload exceeds the aggregate safety ceiling")]
    PinnedPayloadPressure,
    #[error("cached blob entry metadata exceeds the safety ceiling")]
    CacheEntryPressure,
    #[error("cached payload byte accounting overflowed")]
    ByteCountOverflow,
    #[error(
        "ordinary resolver lane is full at {events} events / {bytes} bytes (maximum {max_events} events / {max_bytes} bytes)"
    )]
    OrdinaryLaneFull {
        events: usize,
        bytes: usize,
        max_events: usize,
        max_bytes: usize,
    },
}

#[derive(Debug, Clone)]
struct CacheEntry {
    payload: Arc<[u8]>,
    last_used: u64,
}

#[derive(Debug, Clone, Default)]
struct CacheStore {
    entries: HashMap<u64, CacheEntry>,
    pins: HashMap<u64, usize>,
    total_bytes: usize,
    pinned_bytes: usize,
    trim_pending: bool,
    clock: u64,
}

#[derive(Debug, Clone)]
pub struct ClientBlobCache {
    limits: BlobCacheLimits,
    store: Arc<Mutex<CacheStore>>,
    persistence: Option<Arc<dyn BlobCacheStore>>,
}

impl Default for ClientBlobCache {
    fn default() -> Self {
        Self::with_limits(BlobCacheLimits::default())
    }
}

impl ClientBlobCache {
    #[must_use]
    pub fn with_limits(limits: BlobCacheLimits) -> Self {
        Self {
            limits,
            store: Arc::new(Mutex::new(CacheStore::default())),
            persistence: None,
        }
    }

    #[must_use]
    pub const fn limits(&self) -> BlobCacheLimits {
        self.limits
    }

    pub fn insert(&self, payload: &[u8]) -> Result<u64, BlobCacheError> {
        let hash = client_blob_hash(payload);
        let mut store = self.lock();
        insert_verified(&mut store, self.limits, hash, payload)?;
        let payload = store.entries.get(&hash).map(|entry| entry.payload.clone());
        drop(store);
        if let Some(payload) = payload {
            self.persist(hash, payload);
        }
        Ok(hash)
    }

    #[must_use]
    pub fn contains(&self, hash: u64) -> bool {
        self.lock().entries.contains_key(&hash)
    }

    #[must_use]
    pub fn entry_count(&self) -> usize {
        self.lock().entries.len()
    }

    #[must_use]
    pub fn total_bytes(&self) -> usize {
        self.lock().total_bytes
    }

    fn lock(&self) -> MutexGuard<'_, CacheStore> {
        self.store.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn get(&self, hash: u64) -> Option<Arc<[u8]>> {
        let mut store = self.lock();
        store.clock = store.clock.saturating_add(1);
        let clock = store.clock;
        let entry = store.entries.get_mut(&hash)?;
        entry.last_used = clock;
        let payload = entry.payload.clone();
        drop(store);
        self.touch(&[hash]);
        Some(payload)
    }

    fn classify(&self, hashes: &[u64], pin: bool) -> (Vec<u64>, Vec<u64>, usize) {
        let mut store = self.lock();
        let mut have = Vec::new();
        let mut missing = Vec::new();
        let mut staged_bytes = 0usize;
        for &hash in hashes {
            if let Some(payload_len) = store.entries.get(&hash).map(|entry| entry.payload.len()) {
                store.clock = store.clock.saturating_add(1);
                let clock = store.clock;
                if let Some(entry) = store.entries.get_mut(&hash) {
                    entry.last_used = clock;
                }
                have.push(hash);
                staged_bytes = staged_bytes.saturating_add(payload_len);
            } else {
                missing.push(hash);
            }
            if pin {
                if !store.pins.contains_key(&hash) {
                    store.pinned_bytes = store.pinned_bytes.saturating_add(
                        store
                            .entries
                            .get(&hash)
                            .map_or(0, |entry| entry.payload.len()),
                    );
                }
                *store.pins.entry(hash).or_default() += 1;
            }
        }
        drop(store);
        self.touch(&have);
        (have, missing, staged_bytes)
    }

    /// Adds one pin to each hash that a classification has already pinned and charged.
    fn pin_again(&self, hashes: &[u64]) {
        let mut store = self.lock();
        for hash in hashes {
            *store.pins.entry(*hash).or_default() += 1;
        }
    }

    /// Releases pins and trims only released entries when a pinned burst exceeded the trigger.
    fn unpin_all(&self, hashes: &[u64]) {
        let mut store = self.lock();
        for &hash in hashes {
            let remove = if let Some(count) = store.pins.get_mut(&hash) {
                *count = count.saturating_sub(1);
                *count == 0
            } else {
                false
            };
            if remove {
                store.pins.remove(&hash);
                let payload_len = store
                    .entries
                    .get(&hash)
                    .map_or(0, |entry| entry.payload.len());
                store.pinned_bytes = store.pinned_bytes.saturating_sub(payload_len);
                if store.trim_pending {
                    store.entries.remove(&hash);
                    store.total_bytes = store.total_bytes.saturating_sub(payload_len);
                    let floor = self
                        .limits
                        .trim_floor_bytes
                        .min(self.limits.trim_trigger_bytes);
                    store.trim_pending = store.total_bytes > floor
                        || store.entries.len() > MAX_CLIENT_BLOB_CACHE_ENTRIES / 2;
                }
            }
        }
    }
}

#[must_use]
pub fn client_blob_hash(payload: &[u8]) -> u64 {
    xxhash_rust::xxh64::xxh64(payload, 0)
}

#[derive(Debug)]
enum PendingPacket {
    LevelChunk(Box<LevelChunk>),
    SubChunk(Box<SubChunk>),
}

#[derive(Debug)]
struct PendingTransaction {
    packet: PendingPacket,
    hashes: Vec<u64>,
    unique_hashes: Vec<u64>,
    owned_hashes: Vec<u64>,
    unresolved_hashes: usize,
    staged_bytes: usize,
    columns: Vec<ColumnKey>,
    accounted_bytes: usize,
}

/// Live dependents of one missing body and whether an earlier status still owns its fetch.
#[derive(Debug, Default)]
struct PendingBlob {
    transactions: HashSet<u64>,
    status_outstanding: bool,
}

#[derive(Debug)]
struct ReadyTransaction {
    value: ResolverReady,
    columns: Vec<ColumnKey>,
    accounted_bytes: usize,
    sequence: u64,
}

#[derive(Debug)]
struct ImmediateReady {
    value: ResolverReady,
    columns: Vec<ColumnKey>,
    accounted_bytes: usize,
    sequence: u64,
}

#[derive(Debug)]
pub(crate) enum ResolverReady {
    Packet(Packet),
    WorldEvent(WorldEvent),
    LevelChunkBytes(LevelChunkEvent, Bytes),
}

impl From<BlobCacheReady> for ResolverReady {
    fn from(value: BlobCacheReady) -> Self {
        match value {
            BlobCacheReady::Packet(packet) => Self::Packet(packet),
            BlobCacheReady::WorldEvent(event) => Self::WorldEvent(event),
        }
    }
}

impl ResolverReady {
    fn into_public(self) -> BlobCacheReady {
        match self {
            Self::Packet(packet) => BlobCacheReady::Packet(packet),
            Self::WorldEvent(event) => BlobCacheReady::WorldEvent(event),
            Self::LevelChunkBytes(mut event, payload) => {
                event.payload = payload.to_vec();
                BlobCacheReady::WorldEvent(WorldEvent::LevelChunk(event))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ColumnKey {
    dimension: i32,
    x: i32,
    z: i32,
}

impl Ord for ColumnKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        #[cfg(test)]
        RECOVERY_ORDER_COMPARISONS.fetch_add(1, AtomicOrdering::Relaxed);
        self.dimension
            .cmp(&other.dimension)
            .then_with(|| self.x.cmp(&other.x))
            .then_with(|| self.z.cmp(&other.z))
    }
}

impl PartialOrd for ColumnKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug)]
struct RecoveryReady {
    dimension: i32,
    x: i32,
    z: i32,
    requested_sub_chunks: Option<usize>,
    requested_sub_chunk_ys: Option<BTreeSet<i32>>,
}

impl RecoveryReady {
    fn from_event(event: ChunkResyncEvent) -> (ColumnKey, Self) {
        let key = ColumnKey {
            dimension: event.dimension,
            x: event.x,
            z: event.z,
        };
        let ys = event
            .requested_sub_chunk_ys
            .map(|ys| ys.into_iter().collect());
        (
            key,
            Self {
                dimension: event.dimension,
                x: event.x,
                z: event.z,
                requested_sub_chunks: event.requested_sub_chunks,
                requested_sub_chunk_ys: ys,
            },
        )
    }

    fn into_event(self) -> ChunkResyncEvent {
        ChunkResyncEvent {
            dimension: self.dimension,
            x: self.x,
            z: self.z,
            requested_sub_chunks: self.requested_sub_chunks,
            requested_sub_chunk_ys: self
                .requested_sub_chunk_ys
                .map(|ys| ys.into_iter().collect()),
        }
    }
}

#[derive(Debug)]
pub struct BlobCacheResolver {
    cache: ClientBlobCache,
    requested_hashes: RequestedBlobHashes,
    pending: HashMap<u64, PendingTransaction>,
    pending_order: BTreeSet<u64>,
    /// Only SubChunk replies can be fetched again through exact scheduler recovery.
    retryable_pending: BTreeSet<u64>,
    pending_by_hash: HashMap<u64, PendingBlob>,
    resolved_pending: BTreeSet<u64>,
    ready: BTreeMap<u64, ReadyTransaction>,
    immediate_ready: BTreeMap<u64, ImmediateReady>,
    recovery_ready: BTreeMap<ColumnKey, RecoveryReady>,
    fast_transfer_reset_armed: bool,
    /// Set while retained ordinary work has no abandonable blocker, so each episode counts once.
    ordinary_lane_stalled: bool,
    next_ready_sequence: u64,
    stats: BlobCacheStats,
    /// Sum of every `pending_by_hash` set's capacity, updated at each index mutation so
    /// accounting refreshes do not walk the index.
    pending_hash_set_capacity: usize,
    /// Sum of `accounted_bytes` across `pending`, updated with every insert, removal and charge.
    pending_accounted_bytes: usize,
    /// Sum of `accounted_bytes` across `ready`, updated with every insert and removal.
    ready_accounted_bytes: usize,
    /// Sum of `columns.len()` across `pending` and `ready`, the recovery slots they reserve.
    retained_column_slots: usize,
    trace_origins: Option<TraceOrigins>, // optional latency and capture provenance
}

/// Numeric packet provenance for retained resolver items, released as each item leaves.
#[derive(Debug, Default)]
struct TraceOrigins {
    current: crate::packet_tap::PacketOrigin,
    by_sequence: HashMap<u64, crate::packet_tap::PacketOrigin>,
    popped: crate::packet_tap::PacketOrigin,
}

fn ready_value_accounted_bytes(value: &ResolverReady) -> Result<usize, BlobCacheError> {
    let ResolverReady::Packet(packet) = value else {
        return Err(BlobCacheError::NotCachedPacket);
    };
    match &*packet.data {
        packets::Packet::LevelChunk(packet) => {
            // 1.26.40 writes the blob hashes unconditionally rather than
            // nesting them behind an optional, so they are always accounted.
            let hash_bytes = packet
                .cache_metadata
                .capacity()
                .checked_mul(size_of::<u64>())
                .ok_or(BlobCacheError::ByteCountOverflow)?;
            size_of::<LevelChunk>()
                .checked_add(packet.serialized_chunk_data.len())
                .and_then(|bytes| bytes.checked_add(hash_bytes))
                .ok_or(BlobCacheError::ByteCountOverflow)
        }
        packets::Packet::SubChunk(packet) => {
            // Caching is now a packet-level flag plus a per-entry optional
            // blob ID rather than two separate entry types, so an already
            // resolved reply is one whose cache flag is clear.
            if packet.cache_enabled {
                return Err(BlobCacheError::NotCachedPacket);
            }
            let entries = &packet.sub_chunk_data;
            entries
                .capacity()
                .checked_mul(size_of::<SubChunkData>())
                .and_then(|bytes| bytes.checked_add(size_of::<SubChunk>()))
                .and_then(|bytes| {
                    entries.iter().try_fold(bytes, |total, entry| {
                        total.checked_add(
                            entry
                                .serialized_sub_chunk
                                .as_ref()
                                .map_or(0, bytes::Bytes::len),
                        )
                    })
                })
                .ok_or(BlobCacheError::ByteCountOverflow)
        }
        _ => Err(BlobCacheError::NotCachedPacket),
    }
}

/// Validates one insertion before changing cache metadata.
fn insert_verified(
    store: &mut CacheStore,
    limits: BlobCacheLimits,
    hash: u64,
    payload: &[u8],
) -> Result<(), BlobCacheError> {
    if let Some(existing) = store.entries.get(&hash) {
        return if existing.payload.as_ref() == payload {
            Ok(())
        } else {
            Err(BlobCacheError::ConflictingDuplicate(hash))
        };
    }
    insert_shared(store, limits, hash, Arc::from(payload))
}

/// Admits a shared verified body under the existing pin and memory limits.
fn insert_shared(
    store: &mut CacheStore,
    limits: BlobCacheLimits,
    hash: u64,
    payload: Arc<[u8]>,
) -> Result<(), BlobCacheError> {
    if let Some(existing) = store.entries.get(&hash) {
        if existing.payload.as_ref() != payload.as_ref() {
            return Err(BlobCacheError::ConflictingDuplicate(hash));
        }
        return Ok(());
    }
    if store.entries.len() >= MAX_CLIENT_BLOB_CACHE_ENTRIES {
        trim_if_needed(store, limits, hash);
        if store.entries.len() >= MAX_CLIENT_BLOB_CACHE_ENTRIES {
            return Err(BlobCacheError::CacheEntryPressure);
        }
    }
    let total_bytes = store
        .total_bytes
        .checked_add(payload.len())
        .ok_or(BlobCacheError::ByteCountOverflow)?;
    let pinned_bytes = if store.pins.contains_key(&hash) {
        let projected = store.pinned_bytes.saturating_add(payload.len());
        if projected > MAX_CLIENT_BLOB_PINNED_BYTES {
            return Err(BlobCacheError::PinnedPayloadPressure);
        }
        projected
    } else {
        store.pinned_bytes
    };
    store.clock = store.clock.saturating_add(1);
    store.total_bytes = total_bytes;
    store.pinned_bytes = pinned_bytes;
    store.entries.insert(
        hash,
        CacheEntry {
            payload,
            last_used: store.clock,
        },
    );
    trim_if_needed(store, limits, hash);
    Ok(())
}

/// Evicts least-recently-used unpinned entries down to the floor, choosing
/// every victim from one sorted pass; returns the entries examined.
fn trim_if_needed(store: &mut CacheStore, limits: BlobCacheLimits, inserted_hash: u64) -> usize {
    let entry_pressure = store.entries.len() >= MAX_CLIENT_BLOB_CACHE_ENTRIES;
    let byte_pressure = store.total_bytes > limits.trim_trigger_bytes;
    if !entry_pressure && !byte_pressure {
        return 0;
    }
    let floor = if byte_pressure {
        limits.trim_floor_bytes.min(limits.trim_trigger_bytes)
    } else {
        store.total_bytes
    };
    let entry_floor = if entry_pressure {
        MAX_CLIENT_BLOB_CACHE_ENTRIES / 2
    } else {
        store.entries.len()
    };
    let mut victims = store
        .entries
        .iter()
        .filter(|(candidate, _)| {
            **candidate != inserted_hash && !store.pins.contains_key(candidate)
        })
        .map(|(&candidate, entry)| (entry.last_used, candidate))
        .collect::<Vec<_>>();
    let examined = store.entries.len();
    victims.sort_unstable();
    for (_, evict) in victims {
        if store.total_bytes <= floor && store.entries.len() <= entry_floor {
            break;
        }
        let removed = store.entries.remove(&evict).expect("selected cache entry");
        store.total_bytes = store.total_bytes.saturating_sub(removed.payload.len());
    }
    store.trim_pending = store.total_bytes > limits.trim_trigger_bytes
        || store.entries.len() >= MAX_CLIENT_BLOB_CACHE_ENTRIES;
    examined
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod perf_tests;

#[cfg(test)]
mod pressure_tests;
