//! Client blob-cache behaviour against the 1.26.60 LevelChunk, SubChunk and cache packets.
//!
//! LevelChunk states cache participation with `cache_enabled` and always writes `SubChunkCount + 1`
//! blob hashes; SubChunk has one entry type whose optional `blob_id` is the only cache marker.

use bedrock_protocol_1_26_70::enums::SubChunkRequestResult;
use bedrock_protocol_1_26_70::packets::{
    self, ClientCacheMissResponse, LevelChunk, SetTime, SubChunk,
};
use bedrock_protocol_1_26_70::types::{
    ChunkPos, DimensionType, MissingBlobData, SubChunkData, SubChunkMetadata, SubChunkPos,
    SubChunkPosOffset,
};
use bedrock_protocol_1_26_70::wire;
use protocol::{
    BlobCacheError, BlobCacheLimits, BlobCacheReady, BlobCacheResolver, BlockUpdateEvent,
    ChunkResyncEvent, ClientBlobCache, SetTimeEvent, WorldEvent, client_blob_hash,
};
use std::sync::{Arc, Barrier};

#[path = "blob_cache/head_of_line.rs"]
mod head_of_line;
#[path = "blob_cache/ordinary_pressure.rs"]
mod ordinary_pressure;
#[path = "blob_cache/outstanding_recovery.rs"]
mod outstanding_recovery;
#[path = "blob_cache/replacements.rs"]
mod replacements;
#[path = "blob_cache/reply_ownership.rs"]
mod reply_ownership;
#[path = "blob_cache/resolver_lifecycle.rs"]
mod resolver_lifecycle;

fn limits(bytes: usize) -> BlobCacheLimits {
    BlobCacheLimits {
        trim_trigger_bytes: bytes,
        trim_floor_bytes: bytes.saturating_mul(4) / 5,
    }
}

/// Wraps raw blob IDs in the per-sub-chunk metadata records 1.26.40 uses.
pub(crate) fn cache_metadata(hashes: Vec<u64>) -> Vec<SubChunkMetadata> {
    hashes.into_iter().map(SubChunkMetadata).collect()
}

/// Builds a cache-enabled LevelChunk whose hash count is consistent with
/// `sub_chunks_count`, which the resolver requires to be `hashes.len() - 1`.
pub(crate) fn cached_level_chunk(x: i32, z: i32, hashes: Vec<u64>, tail: &[u8]) -> LevelChunk {
    let sub_chunks_count = u32::try_from(hashes.len().saturating_sub(1)).expect("fixture count");
    LevelChunk {
        chunk_position: ChunkPos {
            x: wire::ZigZag32(x),
            z: wire::ZigZag32(z),
        },
        dimension_id: DimensionType(0),
        sub_chunks_count: wire::VarUInt(sub_chunks_count),
        cache_enabled: true,
        cache_metadata: cache_metadata(hashes),
        serialized_chunk_data: bytes::Bytes::copy_from_slice(tail),
        ..Default::default()
    }
}

fn cached_level(hashes: Vec<u64>, tail: &[u8]) -> protocol::Packet {
    cached_level_at(4, hashes, tail)
}

fn cached_level_at(x: i32, hashes: Vec<u64>, tail: &[u8]) -> protocol::Packet {
    protocol::Packet::new(cached_level_chunk(x, -7, hashes, tail))
}

/// Builds one sub-chunk entry; `blob_id` present means the payload is cached.
pub(crate) fn sub_chunk_entry(
    offset: (i8, i8, i8),
    result: SubChunkRequestResult,
    payload: Option<Vec<u8>>,
    blob_id: Option<u64>,
) -> SubChunkData {
    let (x, y, z) = offset;
    SubChunkData {
        sub_chunk_pos_offset: SubChunkPosOffset {
            subchunk_offset_x: wire::I8(x),
            subchunk_offset_y: wire::I8(y),
            subchunk_offset_z: wire::I8(z),
        },
        sub_chunk_request_result: result,
        serialized_sub_chunk: payload.map(bytes::Bytes::from),
        blob_id: blob_id.map(wire::U64LE),
        ..Default::default()
    }
}

pub(crate) fn cached_sub_chunk_packet(entries: Vec<SubChunkData>) -> SubChunk {
    SubChunk {
        cache_enabled: true,
        dimension_type: DimensionType(0),
        center_pos: SubChunkPos {
            subchunk_position_x: wire::I32LE(4),
            subchunk_position_y: wire::I32LE(-4),
            subchunk_position_z: wire::I32LE(9),
        },
        sub_chunk_data: entries,
    }
}

fn cached_subchunk(hash: u64, tail: &[u8]) -> protocol::Packet {
    protocol::Packet::new(cached_sub_chunk_packet(vec![
        sub_chunk_entry(
            (0, 1, -1),
            SubChunkRequestResult::Success,
            Some(tail.to_vec()),
            Some(hash),
        ),
        // An all-air entry still carries a blob ID on the wire; the resolver
        // must ignore it because only `Success` entries reference a blob.
        sub_chunk_entry(
            (1, 2, 0),
            SubChunkRequestResult::SuccessAllAir,
            None,
            Some(u64::MAX),
        ),
    ]))
}

fn cached_subchunk_multi_column(hash: u64, tail: &[u8]) -> protocol::Packet {
    protocol::Packet::new(cached_sub_chunk_packet(vec![
        sub_chunk_entry(
            (0, 1, 0),
            SubChunkRequestResult::Success,
            Some(tail.to_vec()),
            Some(hash),
        ),
        sub_chunk_entry(
            (3, 3, 4),
            SubChunkRequestResult::Success,
            Some(tail.to_vec()),
            Some(hash),
        ),
    ]))
}

/// A single-blob cached column: no sub-chunks and exactly one hash, the biome blob.
fn cached_request_level(x: i32, hash: u64) -> protocol::Packet {
    protocol::Packet::new(cached_level_chunk(x, 0, vec![hash], b""))
}

/// Builds a miss response for one blob.
pub(crate) fn miss_response(blobs: Vec<(u64, Vec<u8>)>) -> ClientCacheMissResponse {
    ClientCacheMissResponse {
        missing_blobs: blobs
            .into_iter()
            .map(|(blob_id, blob_data)| MissingBlobData {
                blob_id: wire::U64LE(blob_id),
                blob_data: blob_data.into(),
            })
            .collect(),
    }
}

/// Pops one reconstructed SubChunk reply and returns the column of its first entry.
fn pop_sub_chunk_column(resolver: &mut BlobCacheResolver) -> (i32, i32) {
    let packet = pop_packet(resolver, "reconstructed terrain");
    let packets::Packet::SubChunk(packet) = &*packet.data else {
        panic!("expected SubChunk, got {packet:?}");
    };
    let offset = &packet.sub_chunk_data[0].sub_chunk_pos_offset;
    (
        packet.center_pos.subchunk_position_x.0 + i32::from(offset.subchunk_offset_x.0),
        packet.center_pos.subchunk_position_z.0 + i32::from(offset.subchunk_offset_z.0),
    )
}

fn pop_packet(resolver: &mut BlobCacheResolver, label: &str) -> protocol::Packet {
    resolver
        .pop_ready()
        .unwrap_or_else(|| panic!("{label}"))
        .into_packet()
        .unwrap_or_else(|| panic!("{label} was not a packet"))
}

#[test]
fn world_events_are_independent_of_cached_transaction_pressure() {
    let bounded = limits(256);
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::with_limits(bounded));
    let missing = client_blob_hash(b"head-miss");
    resolver
        .accept_cached_packet(cached_request_level(1, missing))
        .expect("unresolved cached FIFO head");
    resolver
        .accept_world_event(WorldEvent::SetTime(SetTimeEvent { time: 1 }), 8)
        .expect("event at the exact transaction boundary");

    resolver
        .accept_world_event(WorldEvent::SetTime(SetTimeEvent { time: 2 }), 8)
        .expect("well-formed event pressure must be recoverable");

    assert_eq!(resolver.stats().pending_transactions, 1);
    assert_eq!(resolver.stats().pending_resets, 0);
    assert_eq!(resolver.stats().skipped_world_events, 0);
    for time in [1, 2] {
        assert!(matches!(
            resolver.pop_ready(),
            Some(BlobCacheReady::WorldEvent(WorldEvent::SetTime(
                SetTimeEvent { time: actual }
            ))) if actual == time
        ));
    }
}

#[test]
fn cache_miss_response_resolves_after_independent_world_events() {
    let payload = b"head-miss";
    let hash = client_blob_hash(payload);
    let bounded = limits(256);
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::with_limits(bounded));
    resolver
        .accept_cached_packet(cached_request_level(1, hash))
        .expect("unresolved cached FIFO head");
    resolver
        .accept_world_event(WorldEvent::SetTime(SetTimeEvent { time: 1 }), 8)
        .expect("event at the exact transaction boundary");
    resolver
        .accept_world_event(WorldEvent::SetTime(SetTimeEvent { time: 2 }), 8)
        .expect("second event is also independent");

    for time in [1, 2] {
        assert!(matches!(
            resolver.pop_ready(),
            Some(BlobCacheReady::WorldEvent(WorldEvent::SetTime(
                SetTimeEvent { time: actual }
            ))) if actual == time
        ));
    }

    resolver
        .accept_miss_response(miss_response(vec![(hash, payload.to_vec())]))
        .expect("authorized miss response remains admissible under pressure");

    let resolved = pop_packet(&mut resolver, "resolved cached FIFO head");
    assert!(matches!(&*resolved.data, packets::Packet::LevelChunk(_)));
    assert!(resolver.pop_ready().is_none());
    assert_eq!(resolver.stats().skipped_world_events, 0);
}

#[test]
fn bedrock_blob_ids_are_seed_zero_xxhash64() {
    assert_eq!(client_blob_hash(b""), 0xef46_db37_51d8_e999);
    assert_eq!(client_blob_hash(b"hello"), 0x26c7_827d_889f_6da3);
    assert_eq!(client_blob_hash(b"subchunk-a"), 0x283c_6a98_a9b9_fd25);
    assert_eq!(client_blob_hash(b"subchunk-b"), 0x9e95_2256_92d7_18f4);
    assert_eq!(client_blob_hash(b"biome-data"), 0xdd63_3fd0_a101_21df);
}

#[test]
fn shared_cache_concurrent_inserts_do_not_lose_committed_entries() {
    for round in 0..32_u8 {
        let cache = ClientBlobCache::with_limits(limits(1_024));
        let barrier = Arc::new(Barrier::new(16));
        let threads: Vec<_> = (0..16_u8)
            .map(|index| {
                let cache = cache.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let payload = [round, index, index.wrapping_mul(17)];
                    barrier.wait();
                    let hash = cache.insert(&payload).expect("concurrent insert");
                    (hash, payload)
                })
            })
            .collect();
        let inserted: Vec<_> = threads
            .into_iter()
            .map(|thread| thread.join().expect("insert thread"))
            .collect();
        assert_eq!(cache.entry_count(), inserted.len());
        for (hash, _) in inserted {
            assert!(cache.contains(hash));
        }
    }
}

#[test]
fn concurrent_classification_pins_every_reported_hit_atomically() {
    for _ in 0..2_000 {
        let cache = ClientBlobCache::with_limits(limits(8));
        let a = client_blob_hash(b"a");
        let b = client_blob_hash(b"b");
        cache.insert(b"a").expect("seed hit");
        let barrier = Arc::new(Barrier::new(2));
        let resolver_cache = cache.clone();
        let resolver_barrier = barrier.clone();
        let resolver_thread = std::thread::spawn(move || {
            let mut resolver = BlobCacheResolver::new(resolver_cache);
            resolver_barrier.wait();
            let status = resolver
                .accept_cached_packet(cached_level(vec![a, b, a], b""))
                .expect("classify cached packet");
            (resolver, status)
        });
        let insert_cache = cache.clone();
        let insert_thread = std::thread::spawn(move || {
            barrier.wait();
            insert_cache.insert(b"c")
        });
        let (mut resolver, status) = resolver_thread.join().expect("resolver thread");
        let _ = insert_thread.join().expect("insert thread");
        if status.have().contains(&a) {
            assert!(cache.contains(a), "a reported hit must remain pinned");
        }
        resolver.reset_pending();
    }
}

#[test]
fn cached_inline_level_chunk_classifies_unique_hashes_and_reconstructs_wire_order() {
    let first = b"subchunk-a";
    let missing = b"subchunk-b";
    let first_hash = client_blob_hash(first);
    let missing_hash = client_blob_hash(missing);
    let cache = ClientBlobCache::with_limits(limits(128));
    cache.insert(first).expect("seed hit");
    let mut resolver = BlobCacheResolver::new(cache);

    let status = resolver
        .accept_cached_packet(cached_level(
            vec![first_hash, missing_hash, first_hash],
            b"tail",
        ))
        .expect("accept cached level chunk");
    assert_eq!(status.have(), [first_hash]);
    assert_eq!(status.missing(), [missing_hash]);
    assert!(resolver.pop_ready().is_none());

    resolver
        .accept_miss_response(miss_response(vec![(missing_hash, missing.to_vec())]))
        .expect("resolve miss");
    let packet = pop_packet(&mut resolver, "resolved packet");
    let packets::Packet::LevelChunk(packet) = *packet.data else {
        panic!("expected level chunk")
    };
    // Reconstruction clears the cache marker instead of dropping an optional
    // `blobs` block: 1.26.40 always writes the hash vector, so "not cached"
    // means `cache_enabled == false` with an empty `cache_metadata`.
    assert!(!packet.cache_enabled);
    assert!(packet.cache_metadata.is_empty());
    assert_eq!(
        packet.serialized_chunk_data,
        [
            first.as_slice(),
            missing.as_slice(),
            first.as_slice(),
            &b"tail"[..]
        ]
        .concat()
    );
    assert_eq!(resolver.stats().reconstructed_level_chunks, 1);
    assert_eq!(resolver.stats().hashes_classified, 2);
}

/// A sub-chunk-limited column splices its biome blob before the inline tail.
///
/// The limit is the optional `client_request_sub_chunk_limit`; the column carries one biome blob
/// and one inline tail byte.
#[test]
fn sub_chunk_limited_level_chunk_reconstructs_biome_before_uncached_tail() {
    let biome = b"biome-data";
    let hash = client_blob_hash(biome);
    let cache = ClientBlobCache::with_limits(limits(128));
    cache.insert(biome).expect("seed biome");
    let mut resolver = BlobCacheResolver::new(cache);
    let packet: protocol::Packet = protocol::Packet::new(LevelChunk {
        client_request_sub_chunk_limit: Some(wire::ZigZag32(7)),
        ..cached_level_chunk(1, 2, vec![hash], &[0])
    });

    let status = resolver.accept_cached_packet(packet).expect("cached biome");
    assert_eq!(status.have(), [hash]);
    let packet = pop_packet(&mut resolver, "hit resolves immediately");
    let packets::Packet::LevelChunk(packet) = *packet.data else {
        panic!("expected level chunk")
    };
    assert_eq!(
        packet.serialized_chunk_data,
        [biome.as_slice(), &[0][..]].concat()
    );
    assert_eq!(
        packet.client_request_sub_chunk_limit,
        Some(wire::ZigZag32(7)),
        "reconstruction must not disturb the sub-chunk limit"
    );
}

#[test]
fn cached_subchunk_attaches_block_entity_tail_and_ignores_all_air_blob_id() {
    let subchunk = b"subchunk";
    let nbt_tail = b"block-entity-nbt";
    let hash = client_blob_hash(subchunk);
    let cache = ClientBlobCache::with_limits(limits(128));
    let mut resolver = BlobCacheResolver::new(cache);

    let status = resolver
        .accept_cached_packet(cached_subchunk(hash, nbt_tail))
        .expect("accept cached subchunk");
    assert_eq!(status.missing(), [hash]);
    assert!(status.have().is_empty());
    let air = pop_packet(&mut resolver, "the all-air column does not wait");
    let packets::Packet::SubChunk(air) = *air.data else {
        panic!("expected subchunk")
    };
    resolver
        .accept_miss_response(miss_response(vec![(hash, subchunk.to_vec())]))
        .expect("resolve subchunk");

    let packet = pop_packet(&mut resolver, "resolved subchunk");
    let packets::Packet::SubChunk(packet) = *packet.data else {
        panic!("expected subchunk")
    };
    // There is only one entry type now, so "the cache marker is removed" means
    // `cache_enabled` is cleared and every entry's `blob_id` is `None`; the
    // result enum is no longer translated between two parallel shapes.
    assert!(!packet.cache_enabled, "cache marker must be removed");
    let entries = [&packet.sub_chunk_data[0], &air.sub_chunk_data[0]];
    assert_eq!(
        (packet.sub_chunk_data.len(), air.sub_chunk_data.len()),
        (1, 1)
    );
    assert!(entries.iter().all(|entry| entry.blob_id.is_none()));
    assert_eq!(
        entries[0].sub_chunk_request_result,
        SubChunkRequestResult::Success
    );
    assert_eq!(
        entries[0].serialized_sub_chunk.as_deref(),
        Some(
            [subchunk.as_slice(), nbt_tail.as_slice()]
                .concat()
                .as_slice()
        )
    );
    assert_eq!(
        entries[1].sub_chunk_request_result,
        SubChunkRequestResult::SuccessAllAir
    );
    assert_eq!(entries[1].serialized_sub_chunk.as_deref(), Some(&[][..]));
    assert_eq!(resolver.stats().reconstructed_sub_chunks, 2);
}

#[test]
fn ordinary_packets_and_later_ready_chunks_bypass_unresolved_chunks() {
    let a = b"missing-a";
    let b = b"cached-b";
    let ah = client_blob_hash(a);
    let bh = client_blob_hash(b);
    let cache = ClientBlobCache::with_limits(limits(128));
    cache.insert(b).expect("seed b hit");
    let mut resolver = BlobCacheResolver::new(cache);
    resolver
        .accept_cached_packet(cached_level(vec![ah, ah, ah], b"A"))
        .expect("pending A");
    resolver
        .accept_passthrough(
            protocol::Packet::new(SetTime {
                time: wire::ZigZag32(42),
            }),
            8,
        )
        .expect("ordinary packet");
    let b_status = resolver
        .accept_cached_packet(cached_level_at(5, vec![bh, bh, bh], b"B"))
        .expect("hit B");
    assert_eq!(b_status.have(), [bh]);
    let ordinary = pop_packet(&mut resolver, "ordinary packet is immediately ready");
    let b_packet = pop_packet(&mut resolver, "later cached hit is ready");
    assert!(matches!(
        &*ordinary.data,
        packets::Packet::SetTime(SetTime {
            time: wire::ZigZag32(42)
        })
    ));
    assert!(matches!(&*b_packet.data, packets::Packet::LevelChunk(_)));

    resolver
        .accept_miss_response(miss_response(vec![(ah, a.to_vec())]))
        .expect("resolve A");

    let a_packet = pop_packet(&mut resolver, "A resolves last");
    assert!(matches!(&*a_packet.data, packets::Packet::LevelChunk(_)));
}

#[test]
fn invalid_miss_is_atomic_abandons_pending_and_does_not_poison_cache() {
    let wanted = b"wanted";
    let hash = client_blob_hash(wanted);
    let cache = ClientBlobCache::with_limits(limits(128));
    let mut resolver = BlobCacheResolver::new(cache.clone());
    resolver
        .accept_cached_packet(cached_level(vec![hash, hash, hash], b"tail"))
        .expect("pending transaction");

    resolver
        .accept_miss_response(miss_response(vec![(hash, b"poison".to_vec())]))
        .expect("hash mismatch is rejected without ending the session");
    assert!(!cache.contains(hash));
    assert_eq!(resolver.stats().pending_transactions, 0);
    assert!(matches!(
        resolver.pop_ready(),
        Some(BlobCacheReady::WorldEvent(WorldEvent::ChunkResync(_)))
    ));
    assert_eq!(resolver.stats().rejected_blobs, 1);
    assert_eq!(resolver.stats().skipped_miss_responses, 1);
    assert_eq!(resolver.stats().pending_resets, 0);
}

#[test]
fn cache_pressure_never_refuses_a_requested_blob() {
    let bounded = limits(0);
    let payload = b"admit-even-above-trigger";
    let hash = client_blob_hash(payload);
    let cache = ClientBlobCache::with_limits(bounded);
    let mut resolver = BlobCacheResolver::new(cache.clone());
    resolver
        .accept_cached_packet(cached_level(vec![hash, hash, hash], b""))
        .expect("pending transaction");

    resolver
        .accept_miss_response(miss_response(vec![(hash, payload.to_vec())]))
        .expect("cache pressure never refuses a well-formed requested blob");

    assert_eq!(resolver.stats().pending_transactions, 0);
    assert_eq!(resolver.stats().miss_response_cache_pressure, 0);
    assert_eq!(resolver.stats().admitted_blobs, 1);
    assert!(
        !cache.contains(hash),
        "released payload obeys the zero-byte cache limit"
    );
    let packet = pop_packet(
        &mut resolver,
        "pressure still reconstructs the requested packet",
    );
    let packets::Packet::LevelChunk(packet) = *packet.data else {
        panic!("expected LevelChunk")
    };
    assert_eq!(packet.serialized_chunk_data, payload.repeat(3));
}

#[test]
fn lru_eviction_never_removes_a_blob_pinned_by_a_pending_transaction() {
    let a = b"aaaaaaaa";
    let b = b"bbbbbbbb";
    let c = b"cccccccc";
    let ah = client_blob_hash(a);
    let bh = client_blob_hash(b);
    let ch = client_blob_hash(c);
    let cache = ClientBlobCache::with_limits(limits(16));
    cache.insert(a).expect("insert a");
    cache.insert(b).expect("insert b");
    let mut resolver = BlobCacheResolver::new(cache.clone());

    let status = resolver
        .accept_cached_packet(cached_level(vec![ah, ch, ah], b""))
        .expect("pin a while c is missing");
    assert_eq!(status.have(), [ah]);
    assert_eq!(status.missing(), [ch]);
    resolver
        .accept_miss_response(miss_response(vec![(ch, c.to_vec())]))
        .expect("insert c");

    assert!(cache.contains(ah));
    assert!(cache.contains(ch));
    assert!(!cache.contains(bh));
    assert_eq!(resolver.stats().evictions, 1);
}

#[test]
fn semantic_shape_skips_truthfully_classify_every_referenced_hash() {
    let cache = ClientBlobCache::with_limits(limits(16));
    let hit = cache.insert(b"hit").expect("seed semantic-shape hit");
    let miss = client_blob_hash(b"miss");

    // A recoverable semantic shape skip: the sub-chunk count disagrees with the
    // hash vector (gophertunnel requires exactly `SubChunkCount + 1` hashes).
    let packets: [protocol::Packet; 1] = [protocol::Packet::new(LevelChunk {
        sub_chunks_count: wire::VarUInt(0),
        ..cached_level_chunk(4, -7, vec![hit, miss], b"")
    })];

    for packet in packets {
        let mut resolver = BlobCacheResolver::new(cache.clone());
        let status = resolver
            .accept_cached_packet(packet)
            .expect("semantic shape must recover without disconnecting");
        assert_eq!(status.have(), [hit]);
        assert_eq!(status.missing(), [miss]);
        assert_eq!(
            status.classified_hashes(),
            2,
            "every referenced hash must be classified on every skip path"
        );
        assert_eq!(status.recovery.map(|recovery| recovery.x), Some(4));
        assert_eq!(resolver.stats().pending_transactions, 0);
        assert_eq!(resolver.stats().skipped_cached_packets, 1);
    }
    cache
        .insert(b"12345")
        .expect("cache storage has no per-blob maximum");
}

#[test]
fn resolved_transaction_is_not_outstanding_while_ready_bytes_remain_accounted() {
    let cache = ClientBlobCache::with_limits(limits(256));
    let hash = cache.insert(b"hit").expect("seed hit");
    let mut resolver = BlobCacheResolver::new(cache);
    resolver
        .accept_cached_packet(cached_level(vec![hash, hash, hash], b""))
        .expect("hit-only transaction");

    assert_eq!(resolver.stats().pending_transactions, 0);
    assert!(resolver.stats().pending_bytes > 0);
    let _ = pop_packet(&mut resolver, "ready packet");
    assert_eq!(resolver.stats().pending_transactions, 0);
    assert_eq!(resolver.stats().pending_bytes, 0);
}

#[test]
fn ready_queue_retained_bytes_track_live_entries_and_compact_when_empty() {
    let bounded = limits(64);
    let cache = ClientBlobCache::with_limits(bounded);
    let hash = cache.insert(b"hit").expect("seed hit");

    let mut one = BlobCacheResolver::new(cache.clone());
    one.accept_cached_packet(cached_level(vec![hash, hash, hash], b""))
        .expect("single ready transaction");
    let one_ready_bytes = one.stats().pending_bytes;

    let mut high_water = BlobCacheResolver::new(cache);
    for _ in 0..8 {
        high_water
            .accept_cached_packet(cached_level(vec![hash, hash, hash], b""))
            .expect("grow ready queue");
    }
    for _ in 0..7 {
        let _ = pop_packet(&mut high_water, "drain high-water ready transaction");
    }
    assert_eq!(high_water.stats().pending_transactions, 0);
    assert!(
        high_water.stats().pending_bytes >= one_ready_bytes,
        "the remaining ready transaction must stay charged until it is consumed"
    );
    let _ = pop_packet(&mut high_water, "final high-water transaction");
    assert_eq!(high_water.stats().pending_bytes, 0);
}

#[test]
fn passthrough_items_are_excluded_from_cache_transaction_stats() {
    let cache = ClientBlobCache::with_limits(limits(128));
    let hash = cache.insert(b"hit").expect("seed hit");
    let mut resolver = BlobCacheResolver::new(cache);
    resolver
        .accept_cached_packet(cached_level(vec![hash, hash, hash], b""))
        .expect("ready cached packet");
    resolver
        .accept_passthrough(
            protocol::Packet::new(SetTime {
                time: wire::ZigZag32(7),
            }),
            8,
        )
        .expect("ready passthrough");

    assert_eq!(resolver.stats().pending_transactions, 0);
    let _ = pop_packet(&mut resolver, "cached first");
    assert_eq!(resolver.stats().pending_transactions, 0);
    let _ = pop_packet(&mut resolver, "passthrough second");
    assert_eq!(resolver.stats().pending_transactions, 0);
}

#[test]
fn lunar_sized_many_small_blobs_are_not_charged_as_worst_case_blobs() {
    let cache = ClientBlobCache::with_limits(limits(4_096));
    let mut hashes = Vec::new();
    let mut expected = Vec::new();
    // A LevelChunk carries at most 64 sub-chunk blobs plus its biome blob on the wire.
    for value in 0..65_u16 {
        let payload = value.to_le_bytes();
        hashes.push(cache.insert(&payload).expect("seed small blob"));
        expected.extend_from_slice(&payload);
    }
    let packet: protocol::Packet = protocol::Packet::new(cached_level_chunk(0, 0, hashes, b"tail"));
    let mut resolver = BlobCacheResolver::new(cache);

    resolver
        .accept_cached_packet(packet)
        .expect("65 small Lunar-style blobs fit retained and reconstructed limits");
    let packet = pop_packet(&mut resolver, "many-small ready packet");
    let packets::Packet::LevelChunk(packet) = *packet.data else {
        panic!("expected level chunk")
    };
    expected.extend_from_slice(b"tail");
    assert_eq!(packet.serialized_chunk_data, expected);
}

#[test]
fn blob_status_round_trips_exact_have_and_missing_hashes_on_the_wire() {
    let hit = b"wire-hit";
    let miss = b"wire-miss";
    let hit_hash = client_blob_hash(hit);
    let miss_hash = client_blob_hash(miss);
    let cache = ClientBlobCache::with_limits(limits(128));
    cache.insert(hit).expect("seed hit");
    let mut resolver = BlobCacheResolver::new(cache);
    let status = resolver
        .accept_cached_packet(cached_level(vec![hit_hash, miss_hash, hit_hash], b""))
        .expect("classify status");
    let packets = status.into_packets();
    assert_eq!(packets.len(), 1);
    let encoded =
        protocol::encode(&protocol::Packet::new(packets[0].clone())).expect("encode status");
    let decoded = protocol::decode_batch(encoded).expect("decode status");
    let packets::Packet::ClientCacheBlobStatus(status) = &*decoded[0].data else {
        panic!("expected cache blob status")
    };

    assert_eq!(status.found_ids, vec![wire::U64LE(hit_hash)]);
    assert_eq!(status.missing_ids, vec![wire::U64LE(miss_hash)]);
}

#[test]
fn blob_status_splits_4096_wire_hashes_at_4095_ids_without_omission() {
    let missing = (0..4_095_u64).collect::<Vec<_>>();
    let cache = ClientBlobCache::default();
    let hit = cache.insert(b"split-hit").expect("seed split hit");
    let mut hashes = missing.clone();
    hashes.push(hit);
    let mut resolver = BlobCacheResolver::new(cache);
    // One SubChunk reply may carry up to 8192 entries, each naming its own blob.
    let entries = hashes
        .iter()
        .enumerate()
        .map(|(index, hash)| {
            let offset = |shift: usize| i8::try_from((index >> shift) & 0xf).expect("nibble");
            sub_chunk_entry(
                (offset(0), offset(4), offset(8)),
                SubChunkRequestResult::Success,
                Some(Vec::new()),
                Some(*hash),
            )
        })
        .collect();
    let status = resolver
        .accept_cached_packet(protocol::Packet::new(cached_sub_chunk_packet(entries)))
        .expect("classify every referenced hash through the only status-producing path");
    let packets = status.into_packets();

    assert_eq!(packets.len(), 2);
    assert!(
        packets
            .iter()
            .all(|packet| packet.missing_ids.len() + packet.found_ids.len() <= 4_095)
    );
    assert_eq!(
        packets
            .iter()
            .flat_map(|packet| packet.missing_ids.iter().map(|id| id.0))
            .collect::<Vec<_>>(),
        missing
    );
    assert_eq!(
        packets
            .iter()
            .flat_map(|packet| packet.found_ids.iter().map(|id| id.0))
            .collect::<Vec<_>>(),
        vec![hit]
    );
}

#[test]
fn unrequested_only_and_conflicting_miss_responses_are_atomic_skips() {
    let wanted = b"wanted";
    let wanted_hash = client_blob_hash(wanted);

    let exercise = |blobs: Vec<(u64, Vec<u8>)>, expected_pending| {
        let cache = ClientBlobCache::with_limits(limits(128));
        let mut resolver = BlobCacheResolver::new(cache.clone());
        resolver
            .accept_cached_packet(cached_level(
                vec![wanted_hash, wanted_hash, wanted_hash],
                b"",
            ))
            .expect("pending wanted blob");
        resolver
            .accept_miss_response(miss_response(blobs))
            .expect("semantically invalid response is a recoverable skip");
        assert!(!cache.contains(wanted_hash));
        assert_eq!(resolver.stats().pending_transactions, expected_pending);
        assert_eq!(resolver.stats().skipped_miss_responses, 1);
        assert_eq!(
            matches!(
                resolver.pop_ready(),
                Some(BlobCacheReady::WorldEvent(WorldEvent::ChunkResync(_)))
            ),
            expected_pending == 0
        );
        resolver.stats().rejected_blobs
    };

    let unsolicited = b"unsolicited";
    assert_eq!(
        exercise(
            vec![(client_blob_hash(unsolicited), unsolicited.to_vec())],
            1,
        ),
        0
    );
    assert_eq!(
        exercise(
            vec![
                (wanted_hash, wanted.to_vec()),
                (wanted_hash, b"different".to_vec()),
            ],
            0,
        ),
        2
    );
    assert_eq!(
        exercise(
            vec![
                (wanted_hash, wanted.to_vec()),
                (wanted_hash, b"poison".to_vec()),
            ],
            0,
        ),
        2
    );
    assert_eq!(
        exercise(
            vec![
                (wanted_hash, wanted.to_vec()),
                (wanted_hash, b"poison".to_vec()),
                (client_blob_hash(unsolicited), unsolicited.to_vec()),
            ],
            0,
        ),
        3
    );
}

#[test]
fn cache_accepts_a_blob_larger_than_its_total_byte_trigger() {
    let oversized = vec![0x5a; 9];
    let cache = ClientBlobCache::with_limits(limits(8));

    let hash = cache
        .insert(&oversized)
        .expect("vanilla has no per-blob maximum");

    assert!(cache.contains(hash));
    assert_eq!(cache.total_bytes(), oversized.len());
}

#[test]
fn cache_trims_from_trigger_to_lower_floor_in_lru_order() {
    let cache = ClientBlobCache::with_limits(limits(10));
    let a = cache.insert(b"aaaaaa").expect("insert six-byte a");
    let b = cache.insert(b"bb").expect("insert two-byte b");

    let mut resolver = BlobCacheResolver::new(cache.clone());
    resolver
        .accept_cached_packet(cached_request_level(0, a))
        .expect("touch a as a cache hit");
    let _ = pop_packet(&mut resolver, "consume a cache hit");

    let c = cache.insert(b"ccc").expect("insert past trim trigger");

    assert!(
        !cache.contains(b),
        "the least-recently-used entry goes first"
    );
    assert!(
        !cache.contains(a),
        "trimming continues below the trigger until the lower floor is reached"
    );
    assert!(cache.contains(c), "the triggering insert is never refused");
    assert_eq!(cache.total_bytes(), 3);
}

#[test]
fn distinct_transactions_publish_out_of_order() {
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());
    let fixtures: Vec<_> = (0..8_u16)
        .map(|index| {
            let payload = index.to_le_bytes().to_vec();
            let hash = client_blob_hash(&payload);
            (i32::from(index), hash, payload)
        })
        .collect();

    for (x, hash, _) in &fixtures {
        let status = resolver
            .accept_cached_packet(cached_request_level(*x, *hash))
            .expect("sample transaction is below the Cinnabar safety bound");
        assert_eq!(status.missing(), [*hash]);
    }
    assert_eq!(resolver.stats().pending_transactions, 8);
    assert!(resolver.stats().pending_bytes > 0);

    for (expected_x, hash, payload) in fixtures.iter().skip(1).rev() {
        resolver
            .accept_miss_response(miss_response(vec![(*hash, payload.clone())]))
            .expect("out-of-order response remains authorized");
        let packet = pop_packet(&mut resolver, "out-of-order completed request column");
        let packets::Packet::LevelChunk(packet) = *packet.data else {
            panic!("expected LevelChunk")
        };
        assert_eq!(packet.chunk_position.x.0, *expected_x);
    }
    let (_, first_hash, first_payload) = &fixtures[0];
    resolver
        .accept_miss_response(miss_response(vec![(*first_hash, first_payload.clone())]))
        .expect("resolve remaining transaction");
    let packet = pop_packet(&mut resolver, "remaining request column");
    let packets::Packet::LevelChunk(packet) = *packet.data else {
        panic!("expected LevelChunk")
    };
    assert_eq!(packet.chunk_position.x.0, fixtures[0].0);
    assert_eq!(resolver.stats().pending_transactions, 0);
    assert_eq!(resolver.stats().pending_bytes, 0);
}

#[test]
fn one_response_resolves_every_transaction_waiting_for_the_same_blob() {
    let payload = b"shared-response";
    let hash = client_blob_hash(payload);
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());
    for (index, x) in [1, 2].into_iter().enumerate() {
        let status = resolver
            .accept_cached_packet(cached_request_level(x, hash))
            .expect("authorize shared miss");
        if index == 0 {
            assert_eq!(status.missing(), [hash]);
        } else {
            assert!(status.missing().is_empty());
            assert!(status.have().is_empty());
            assert!(status.into_packets().is_empty());
        }
    }
    assert_eq!(resolver.stats().redundant_missing_requests, 1);

    let response = || miss_response(vec![(hash, payload.to_vec())]);
    resolver
        .accept_miss_response(response())
        .expect("the server sends the requested blob once");
    assert_eq!(resolver.stats().pending_transactions, 0);
    let _ = pop_packet(&mut resolver, "first shared transaction");
    let _ = pop_packet(&mut resolver, "second shared transaction");
    assert_eq!(resolver.stats().pending_transactions, 0);
    assert_eq!(resolver.stats().pending_bytes, 0);
}

#[test]
fn abandoning_a_hash_owner_promotes_waiter_and_keeps_late_response_authorized() {
    let payload = b"orphaned-waiter";
    let hash = client_blob_hash(payload);
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());

    resolver
        .accept_cached_packet(cached_request_level(21, hash))
        .expect("authorize the real hash owner");
    let waiter = resolver
        .accept_cached_packet(cached_request_level(22, hash))
        .expect("register a waiter without re-requesting the hash");
    assert!(waiter.into_packets().is_empty());
    resolver
        .accept_world_event(
            WorldEvent::BlockUpdates(vec![BlockUpdateEvent {
                dimension: 0,
                position: [21 * 16, 0, 0],
                layer: 0,
                network_id: 0,
            }]),
            1,
        )
        .expect("retain the ordinary event that abandons only the owner column");

    assert!(
        resolver
            .unblock_ordinary_lane()
            .expect("owner abandonment remains non-fatal")
    );
    assert_eq!(resolver.stats().pending_transactions, 1);
    match resolver.pop_ready() {
        Some(BlobCacheReady::WorldEvent(WorldEvent::ChunkResync(recovery))) => {
            assert_eq!(recovery.x, 21);
            assert_eq!(recovery.requested_sub_chunks, None);
            assert_eq!(recovery.requested_sub_chunk_ys, None);
        }
        other => panic!("expected recovery for abandoned owner, got {other:?}"),
    }

    resolver
        .accept_miss_response(miss_response(vec![(hash, payload.to_vec())]))
        .expect("a late response remains authorized by the promoted waiter");
    assert_eq!(resolver.stats().pending_transactions, 0);
    let packet = pop_packet(&mut resolver, "promoted waiter column");
    let packets::Packet::LevelChunk(packet) = *packet.data else {
        panic!("expected the promoted waiter to reconstruct as a LevelChunk");
    };
    assert_eq!(packet.chunk_position.x.0, 22);
    assert!(matches!(
        resolver.pop_ready(),
        Some(BlobCacheReady::WorldEvent(WorldEvent::BlockUpdates(_)))
    ));
    assert!(resolver.pop_ready().is_none());
    assert_eq!(resolver.stats().recovery_requests, 1);
}

/// A cached chunk awaiting its blob keeps the core frame and slot it arrived in, not those of
/// the miss response that resolved it, and the event behind it keeps its own.
#[test]
fn resolved_items_keep_the_trace_origin_they_arrived_with() {
    let payload = b"traced-blob";
    let hash = client_blob_hash(payload);
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());
    resolver.trace_origin(crate::packet_tap::PacketOrigin {
        trace: (3, 1),
        capture_sequence: 11,
    });
    resolver
        .accept_cached_packet(cached_level(vec![hash], b""))
        .expect("accept cached level chunk");
    resolver.trace_origin(crate::packet_tap::PacketOrigin {
        trace: (4, 0),
        capture_sequence: 12,
    });
    resolver
        .accept_world_event(WorldEvent::SetTime(SetTimeEvent { time: 1 }), 8)
        .expect("independent event");
    resolver.trace_origin(crate::packet_tap::PacketOrigin {
        trace: (5, 2),
        capture_sequence: 13,
    });
    resolver
        .accept_miss_response(miss_response(vec![(hash, payload.to_vec())]))
        .expect("resolve miss");

    let mut origins = Vec::new();
    while let Some((ready, _)) = resolver.pop_ready_ingress() {
        let chunk = matches!(ready, crate::blob_cache::ResolverReady::Packet(_));
        let origin = resolver.popped_trace_origin();
        origins.push((chunk, origin.trace, origin.capture_sequence));
    }
    origins.sort();
    assert_eq!(origins, [(false, (4, 0), 12), (true, (3, 1), 11)]);
}
