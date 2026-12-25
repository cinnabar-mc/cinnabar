use super::*;
use bedrock_protocol_1_26_70::enums::HeightMapDataType;
use bedrock_protocol_1_26_70::types::HeightmapData;
use protocol::{SubChunkResult, into_world_event};
use std::hint::black_box;

const COLUMN_SECTIONS: i8 = 24;
const CACHED_SECTIONS: i8 = 8;
const BLOB_BYTES: usize = 4096;

/// One section body; every column and section differs.
fn section_blob(column: i32, section: i8) -> Vec<u8> {
    let mut blob = vec![section as u8; BLOB_BYTES];
    blob[..4].copy_from_slice(&column.to_le_bytes());
    blob
}

fn height_maps() -> HeightmapData {
    HeightmapData {
        height_map_type: HeightMapDataType::HasData,
        subchunk_height_map: Some(std::array::from_fn(|_| vec![wire::I8(7); 16])),
        render_height_map_type: HeightMapDataType::HasData,
        subchunk_render_height_map: Some(std::array::from_fn(|_| vec![wire::I8(8); 16])),
    }
}

/// Encodes and decodes `packet`, so its bodies are slices of one frame as a session delivers them.
fn received(packet: SubChunk) -> protocol::Packet {
    let mut batch = Vec::new();
    crate::codec::encode_entry(&protocol::Packet::new(packet), &mut batch).expect("encode reply");
    crate::raw_packet::decode_batch_body(batch.into(), usize::MAX)
        .expect("frame reply")
        .next()
        .expect("one reply")
        .decode()
        .expect("decode reply")
}

/// The reply for one streamed column: cached ground sections, two of them with height maps and
/// one with a block-entity tail, below open air.
fn column_reply(column: i32) -> SubChunk {
    let entries = (0..COLUMN_SECTIONS)
        .map(|section| {
            if section >= CACHED_SECTIONS {
                return sub_chunk_entry(
                    (0, section, 0),
                    SubChunkRequestResult::SuccessAllAir,
                    None,
                    None,
                );
            }
            let tail = if section == 3 {
                b"block-entity".to_vec()
            } else {
                Vec::new()
            };
            let mut entry = sub_chunk_entry(
                (0, section, 0),
                SubChunkRequestResult::Success,
                Some(tail),
                Some(client_blob_hash(&section_blob(column, section))),
            );
            if section >= CACHED_SECTIONS - 2 {
                entry.height_map_data = height_maps();
            }
            entry
        })
        .collect();
    cached_sub_chunk_packet(entries)
}

/// What a resolved `reply` must look like, spelled out from the blobs it references.
fn expected_resolution(reply: &SubChunk, blobs: &[Vec<u8>]) -> SubChunk {
    let mut expected = reply.clone();
    expected.cache_enabled = false;
    for entry in &mut expected.sub_chunk_data {
        let mut body = entry
            .blob_id
            .take()
            .filter(|_| entry.sub_chunk_request_result == SubChunkRequestResult::Success)
            .map(|hash| {
                blobs
                    .iter()
                    .find(|blob| client_blob_hash(blob) == hash.0)
                    .expect("referenced blob")
                    .clone()
            })
            .unwrap_or_default();
        body.extend_from_slice(entry.serialized_sub_chunk.as_deref().unwrap_or_default());
        entry.serialized_sub_chunk = Some(body.into());
    }
    expected
}

fn column_blobs(column: i32) -> Vec<Vec<u8>> {
    (0..CACHED_SECTIONS)
        .map(|section| section_blob(column, section))
        .collect()
}

fn seeded_cache(blobs: &[Vec<u8>]) -> ClientBlobCache {
    let cache = ClientBlobCache::default();
    for blob in blobs {
        cache.insert(blob).expect("seed blob");
    }
    cache
}

/// Every entry kind survives resolution with its position, height maps and body, whether the
/// blobs were cached before the reply or arrived after it. Each column resolves on its own.
#[test]
fn resolved_reply_keeps_every_entry_and_only_adds_its_blobs() {
    let blobs = column_blobs(1);
    let mut reply = column_reply(1);
    let blob = client_blob_hash(&blobs[0]);
    reply.sub_chunk_data.extend([
        sub_chunk_entry((1, 0, -1), SubChunkRequestResult::Success, None, Some(blob)),
        sub_chunk_entry(
            (1, 1, -1),
            SubChunkRequestResult::Success,
            Some(b"inline".to_vec()),
            None,
        ),
        sub_chunk_entry((1, 2, -1), SubChunkRequestResult::Success, None, None),
        sub_chunk_entry(
            (1, 3, -1),
            SubChunkRequestResult::SuccessAllAir,
            None,
            Some(u64::MAX),
        ),
        sub_chunk_entry(
            (1, 4, -1),
            SubChunkRequestResult::LevelChunkDoesntExist,
            None,
            None,
        ),
    ]);
    let expected = expected_resolution(&reply, &blobs);

    let mut cached = BlobCacheResolver::new(seeded_cache(&blobs));
    cached
        .accept_cached_packet(received(reply.clone()))
        .expect("accept fully cached reply");
    let mut fetched = BlobCacheResolver::new(ClientBlobCache::default());
    fetched
        .accept_cached_packet(received(reply))
        .expect("accept uncached reply");
    let bodies = blobs
        .iter()
        .map(|blob| (client_blob_hash(blob), blob.clone()))
        .collect();
    fetched
        .accept_miss_response(miss_response(bodies))
        .expect("accept blobs");

    for mut resolver in [cached, fetched] {
        let (first, second) = expected
            .sub_chunk_data
            .split_at(usize::from(COLUMN_SECTIONS.unsigned_abs()));
        for entries in [first, second] {
            let packet = pop_packet(&mut resolver, "resolved column");
            let column = SubChunk {
                sub_chunk_data: entries.to_vec(),
                ..expected.clone()
            };
            assert_eq!(*packet.data, packets::Packet::SubChunk(column));
        }
        let stats = resolver.stats();
        assert_eq!(stats.reconstructed_sub_chunks, 2);
        assert_eq!(stats.cache_pinned_bytes, 0);
        assert_eq!(stats.pending_transactions, 0);
        assert!(resolver.pop_ready().is_none());
    }
}

/// A column dropped after reconstruction because ready output is full still names each of its
/// sections for recovery, releases its blobs, and resolves normally when it is sent again. The
/// reply's other column still fits and publishes.
#[test]
fn reply_over_the_ready_budget_recovers_exact_sections_and_can_be_retried() {
    let filler = vec![0x44; protocol::MAX_CLIENT_BLOB_READY_BYTES / 2 + 1];
    let body = vec![0x55; protocol::MAX_CLIENT_BLOB_READY_BYTES / 4 + 1];
    let cache = seeded_cache(&[filler.clone(), body.clone()]);
    let mut resolver = BlobCacheResolver::new(cache);
    resolver
        .accept_cached_packet(cached_request_level(51, client_blob_hash(&filler)))
        .expect("first output fits the ready budget");

    let reply = cached_subchunk_multi_column(client_blob_hash(&body), b"tail");
    let packets::Packet::SubChunk(sent) = &*reply.data else {
        panic!("expected SubChunk")
    };
    let expected = expected_resolution(sent, std::slice::from_ref(&body));
    let column = |index: usize| {
        packets::Packet::SubChunk(SubChunk {
            sub_chunk_data: vec![expected.sub_chunk_data[index].clone()],
            ..expected.clone()
        })
    };
    let mut status = resolver
        .accept_cached_packet(reply.clone())
        .expect("a full ready budget is not fatal");
    let admission = status.take_admission().expect("the fitting column");
    assert_eq!(admission.positions.as_slice(), [[4, -3, 9]]);
    let stats = resolver.stats();
    assert_eq!(stats.cached_packet_ready_pressure, 1);
    assert_eq!(stats.abandoned_cached_transactions, 1);
    assert_eq!(stats.cache_pinned_bytes, 0);
    let recovery = resolver
        .pop_ready()
        .and_then(BlobCacheReady::into_world_event);
    assert_eq!(
        recovery,
        Some(WorldEvent::ChunkResync(ChunkResyncEvent {
            dimension: 0,
            x: 7,
            z: 13,
            requested_sub_chunks: None,
            requested_sub_chunk_ys: Some(vec![-1]),
        }))
    );
    pop_packet(&mut resolver, "first output");
    assert_eq!(*pop_packet(&mut resolver, "fitting column").data, column(0));

    let status = resolver
        .accept_cached_packet(reply)
        .expect("accept the retried reply");
    assert!(status.accepted());
    for index in [0, 1] {
        assert_eq!(
            *pop_packet(&mut resolver, "retried column").data,
            column(index)
        );
    }
    assert!(resolver.pop_ready().is_none());
}

fn single_body_event(body: bytes::Bytes) -> Vec<u8> {
    let mut packet = cached_sub_chunk_packet(vec![SubChunkData {
        serialized_sub_chunk: Some(body),
        ..sub_chunk_entry((0, 0, 0), SubChunkRequestResult::Success, None, None)
    }]);
    packet.cache_enabled = false;
    let Ok(Some(WorldEvent::SubChunks(mut event))) =
        into_world_event(protocol::Packet::new(packet), 0)
    else {
        panic!("expected SubChunks")
    };
    let Some(SubChunkResult::Success { payload }) = event.entries.pop().map(|entry| entry.result)
    else {
        panic!("expected a body")
    };
    payload
}

/// A section body reuses an allocation of its own, never aliases a shared one, and never keeps
/// the rest of a received batch alive.
#[test]
fn section_body_retains_only_its_own_bytes() {
    let owned = vec![0x11; BLOB_BYTES];
    let allocation = owned.as_ptr();
    let payload = single_body_event(owned.into());
    assert_eq!(payload.as_ptr(), allocation);
    assert_eq!(payload, vec![0x11; BLOB_BYTES]);

    let batch: Vec<u8> = (0..1_u32 << 18).flat_map(u32::to_le_bytes).collect();
    let expected = batch[1000..5096].to_vec();
    let batch = bytes::Bytes::from(batch);
    let shared = single_body_event(batch.slice(1000..5096));
    assert_eq!(shared, expected);
    assert!(!batch.as_ptr_range().contains(&shared.as_ptr()));

    let last = batch.slice(1000..5096);
    drop(batch);
    let detached = single_body_event(last);
    assert_eq!(detached, expected);
    assert_eq!(detached.capacity(), expected.len());
}

/// Resolves one reply through to its world event, as the session does.
fn resolve_to_event(resolver: &mut BlobCacheResolver, reply: protocol::Packet) -> WorldEvent {
    resolver
        .accept_cached_packet_with_size(reply, 1024)
        .expect("accept reply");
    let packet = pop_packet(resolver, "resolved reply");
    into_world_event(packet, 0)
        .expect("normalize reply")
        .expect("world event")
}

/// Each section body is allocated once on its way from the cache to the world event, and the
/// decoded entries and height maps are never duplicated.
#[test]
fn cached_reply_allocates_each_body_once() {
    let mut resolver = BlobCacheResolver::new(seeded_cache(&column_blobs(1)));
    let reply = received(column_reply(1));
    let (event, allocations) = test_alloc::measure(|| resolve_to_event(&mut resolver, reply));
    assert!(matches!(event, WorldEvent::SubChunks(_)));
    let bodies = usize::from(CACHED_SECTIONS.unsigned_abs()) * BLOB_BYTES;
    assert!(allocations.bytes < bodies * 3 / 2, "{allocations:?}");
    assert!(allocations.calls < 40, "{allocations:?}");
}

const BENCH_REPLIES: i32 = 256;

#[inline(never)]
fn bench_cached_sub_chunks(resolver: &mut BlobCacheResolver, replies: Vec<protocol::Packet>) {
    for reply in replies {
        black_box(resolve_to_event(resolver, reply));
    }
}

#[inline(never)]
fn bench_fetched_sub_chunks(
    resolver: &mut BlobCacheResolver,
    replies: Vec<(protocol::Packet, ClientCacheMissResponse)>,
) {
    for (reply, blobs) in replies {
        resolver
            .accept_cached_packet_with_size(reply, 1024)
            .expect("accept reply");
        resolver.accept_miss_response(blobs).expect("accept blobs");
        let packet = pop_packet(resolver, "resolved reply");
        black_box(into_world_event(packet, 0).expect("normalize reply"));
    }
}

#[inline(never)]
fn bench_cached_level_chunks(resolver: &mut BlobCacheResolver, replies: Vec<protocol::Packet>) {
    for reply in replies {
        resolver
            .accept_cached_packet_with_size(reply, 1024)
            .expect("accept column");
        black_box(resolver.pop_ready_ingress().expect("resolved column"));
    }
}

#[inline(never)]
fn bench_uncached_sub_chunks(replies: Vec<protocol::Packet>) {
    for reply in replies {
        black_box(into_world_event(reply, 0).expect("normalize reply"));
    }
}

/// Costs of turning cached and uncached column replies into world events.
#[test]
#[ignore = "benchmark"]
fn column_reply_cost() {
    let report = |name: &str, allocations: test_alloc::Allocations| {
        eprintln!(
            "COLUMN_REPLY {name} replies={BENCH_REPLIES} calls={} bytes={}",
            allocations.calls, allocations.bytes
        );
    };
    let columns = 0..BENCH_REPLIES;
    let blobs: Vec<_> = columns.clone().flat_map(column_blobs).collect();
    let cache = seeded_cache(&blobs);

    let replies = columns.clone().map(|x| received(column_reply(x))).collect();
    let mut resolver = BlobCacheResolver::new(cache.clone());
    let ((), cost) = test_alloc::measure(|| bench_cached_sub_chunks(&mut resolver, replies));
    report("cached_sub_chunks", cost);

    let replies = columns
        .clone()
        .map(|x| {
            let bodies = column_blobs(x)
                .into_iter()
                .map(|blob| (client_blob_hash(&blob), blob))
                .collect();
            (received(column_reply(x)), miss_response(bodies))
        })
        .collect();
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());
    let ((), cost) = test_alloc::measure(|| bench_fetched_sub_chunks(&mut resolver, replies));
    report("fetched_sub_chunks", cost);

    let replies = columns
        .clone()
        .map(|x| {
            let hashes = column_blobs(x)
                .iter()
                .map(|b| client_blob_hash(b))
                .collect();
            cached_level_at(x, hashes, b"border and block entities")
        })
        .collect();
    let mut resolver = BlobCacheResolver::new(cache);
    let ((), cost) = test_alloc::measure(|| bench_cached_level_chunks(&mut resolver, replies));
    report("cached_level_chunks", cost);

    let replies = columns
        .map(|x| received(expected_resolution(&column_reply(x), &column_blobs(x))))
        .collect();
    let ((), cost) = test_alloc::measure(|| bench_uncached_sub_chunks(replies));
    report("uncached_sub_chunks", cost);
}
