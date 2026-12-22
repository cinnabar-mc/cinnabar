use super::*;
use protocol::{SubChunkBatchEvent, SubChunkEntryEvent, SubChunkResult, SubChunkUnavailable};
use std::collections::BTreeMap;

/// Terrain a server would send for one slot: a cached body or all air.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Terrain {
    Blob(u64),
    Air,
}

/// Builds one cached reply naming absolute sub-chunk slots.
fn reply(slots: &[([i8; 3], Terrain)]) -> protocol::Packet {
    let entries = slots
        .iter()
        .map(|([x, y, z], terrain)| {
            let (result, blob) = match terrain {
                Terrain::Blob(hash) => (SubChunkRequestResult::Success, Some(*hash)),
                Terrain::Air => (SubChunkRequestResult::SuccessAllAir, None),
            };
            sub_chunk_entry((*x, *y, *z), result, Some(Vec::new()), blob)
        })
        .collect();
    let mut packet = cached_sub_chunk_packet(entries);
    packet.center_pos = SubChunkPos::default();
    protocol::Packet::new(packet)
}

/// Drains every ready item, returning published slots in order and failing on a recovery.
fn published(resolver: &mut BlobCacheResolver) -> Vec<([i32; 3], SubChunkRequestResult)> {
    let mut slots = Vec::new();
    while let Some(ready) = resolver.pop_ready() {
        match ready {
            BlobCacheReady::Packet(packet) => {
                let packets::Packet::SubChunk(packet) = &*packet.data else {
                    panic!("unexpected packet {packet:?}");
                };
                slots.extend(packet.sub_chunk_data.iter().map(|entry| {
                    let offset = &entry.sub_chunk_pos_offset;
                    (
                        [
                            packet.center_pos.subchunk_position_x.0
                                + i32::from(offset.subchunk_offset_x.0),
                            packet.center_pos.subchunk_position_y.0
                                + i32::from(offset.subchunk_offset_y.0),
                            packet.center_pos.subchunk_position_z.0
                                + i32::from(offset.subchunk_offset_z.0),
                        ],
                        entry.sub_chunk_request_result,
                    )
                }));
            }
            BlobCacheReady::WorldEvent(event) => panic!("unexpected event {event:?}"),
        }
    }
    slots
}

fn column_update(x: i32, z: i32) -> WorldEvent {
    WorldEvent::BlockUpdates(vec![BlockUpdateEvent {
        dimension: 0,
        position: [x * 16, 0, z * 16],
        layer: 0,
        network_id: 123,
    }])
}

fn inline_entry(position: [i32; 3], result: SubChunkResult) -> SubChunkEntryEvent {
    SubChunkEntryEvent {
        position,
        result,
        diagnostics: None,
    }
}

/// The recorded spawn sequence: two multi-column replies with 16 and 2 missing bodies, then one
/// all-air reply for each missing slot and no miss response.
#[test]
fn replacement_replies_release_spawn_columns_without_recovery() {
    let cache = ClientBlobCache::default();
    let resident = Terrain::Blob(cache.insert(b"resident section").unwrap());
    let missing = |index: usize| {
        Terrain::Blob(client_blob_hash(
            format!("withheld section {index}").as_bytes(),
        ))
    };
    let mut resolver = BlobCacheResolver::new(cache);

    let first_columns = [(-1, -1), (-1, 0), (-1, 1), (0, 0)];
    let mut first = Vec::new();
    for index in 0..45_usize {
        let (x, z) = first_columns[index % 4];
        let slot = [x, i8::try_from(index / 4).unwrap(), z];
        first.push((slot, if index < 16 { missing(index) } else { resident }));
    }
    let second_columns = [(0, -1), (0, 1), (1, -1), (1, 0)];
    let mut second = Vec::new();
    for index in 0..48_usize {
        let (x, z) = second_columns[index % 4];
        let slot = [x, i8::try_from(index / 4).unwrap(), z];
        second.push((
            slot,
            match index {
                0 | 4 => missing(16 + index),
                1..=3 | 5..=14 => resident,
                _ => Terrain::Air,
            },
        ));
    }

    let mut status = resolver.accept_cached_packet(reply(&first)).unwrap();
    assert_eq!((status.missing().len(), status.have().len()), (16, 1));
    assert!(status.take_recovery().is_none());
    assert!(published(&mut resolver).is_empty());
    let status = resolver.accept_cached_packet(reply(&second)).unwrap();
    assert_eq!((status.missing().len(), status.have().len()), (2, 1));
    let complete = published(&mut resolver);
    assert_eq!(
        complete.len(),
        36,
        "the three columns with every body publish while a fourth waits"
    );
    assert!(complete.iter().all(
        |([x, _, z], _)| (*x, *z) != (0, -1) && second_columns.contains(&(*x as i8, *z as i8))
    ));

    let mut replaced = complete;
    for (slot, terrain) in first.iter().chain(&second) {
        if matches!(terrain, Terrain::Blob(_)) && *terrain != resident {
            resolver
                .accept_cached_packet(reply(&[(*slot, Terrain::Air)]))
                .unwrap();
            let ready = published(&mut resolver);
            assert!(
                ready.contains(&(slot.map(i32::from), SubChunkRequestResult::SuccessAllAir)),
                "the replacement for {slot:?} publishes at once"
            );
            replaced.extend(ready);
        }
    }

    let expected = first
        .iter()
        .chain(&second)
        .map(|(slot, terrain)| {
            (
                slot.map(i32::from),
                if *terrain == resident {
                    SubChunkRequestResult::Success
                } else {
                    SubChunkRequestResult::SuccessAllAir
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(replaced.len(), 93, "every slot publishes exactly once");
    assert_eq!(replaced.into_iter().collect::<BTreeMap<_, _>>(), expected);
    let stats = resolver.stats();
    assert_eq!(stats.pending_transactions, 0);
    assert_eq!(stats.retained_cached_transactions, 0);
    assert_eq!(stats.abandoned_cached_transactions, 0);
    assert_eq!(stats.recovery_requests, 0);
    assert_eq!(stats.cache_pinned_bytes, 0);
}

/// Withheld bodies that arrive after their slot was replaced only fill the cache.
#[test]
fn late_body_for_a_replaced_slot_never_publishes() {
    let body = b"stale section";
    let hash = client_blob_hash(body);
    let cache = ClientBlobCache::default();
    let mut resolver = BlobCacheResolver::new(cache.clone());
    let slot = [4, -3, 9];
    resolver
        .accept_cached_packet(reply(&[(slot, Terrain::Blob(hash))]))
        .unwrap();
    resolver
        .accept_cached_packet(reply(&[(slot, Terrain::Air)]))
        .unwrap();
    assert_eq!(
        published(&mut resolver),
        [([4, -3, 9], SubChunkRequestResult::SuccessAllAir)]
    );

    assert!(
        resolver
            .accept_miss_response(miss_response(vec![(hash, body.to_vec())]))
            .unwrap()
    );
    assert!(cache.contains(hash));
    assert!(published(&mut resolver).is_empty());
    assert_eq!(resolver.stats().skipped_miss_responses, 0);
}

/// A replacement that needs its own body takes over only once that body arrives.
#[test]
fn unresolved_replacement_takes_over_when_its_own_body_arrives_first() {
    let [old, new] = [b"old section".as_slice(), b"new section"];
    let slot = [4, -3, 9];
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());
    for body in [old, new] {
        resolver
            .accept_cached_packet(reply(&[(slot, Terrain::Blob(client_blob_hash(body)))]))
            .unwrap();
    }
    assert_eq!(resolver.stats().pending_transactions, 2);
    resolver
        .accept_miss_response(miss_response(vec![(client_blob_hash(new), new.to_vec())]))
        .unwrap();
    let packet = pop_packet(&mut resolver, "the newer reply");
    let packets::Packet::SubChunk(packet) = &*packet.data else {
        panic!("expected SubChunk");
    };
    assert_eq!(
        packet.sub_chunk_data[0].serialized_sub_chunk.as_deref(),
        Some(new)
    );
    resolver
        .accept_miss_response(miss_response(vec![(client_blob_hash(old), old.to_vec())]))
        .unwrap();
    assert!(resolver.pop_ready().is_none());
    assert_eq!(resolver.stats().pending_transactions, 0);
}

/// Old and new bodies in one response publish only the new terrain, whatever their order.
#[test]
fn bodies_arriving_together_publish_only_the_newest_terrain() {
    let [old, new, sibling] = [b"old section".as_slice(), b"new section", b"sibling"];
    let body = |body: &[u8]| (client_blob_hash(body), body.to_vec());
    for bodies in [[old, sibling, new], [new, sibling, old]] {
        let missing = |body| Terrain::Blob(client_blob_hash(body));
        let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());
        resolver
            .accept_cached_packet(reply(&[
                ([4, 0, 9], missing(old)),
                ([4, 1, 9], missing(sibling)),
            ]))
            .unwrap();
        resolver
            .accept_cached_packet(reply(&[([4, 0, 9], missing(new))]))
            .unwrap();
        resolver
            .accept_miss_response(miss_response(bodies.map(body).to_vec()))
            .unwrap();
        for expected in [sibling, new] {
            let packet = pop_packet(&mut resolver, "resolved terrain");
            let packets::Packet::SubChunk(packet) = &*packet.data else {
                panic!("expected SubChunk");
            };
            assert_eq!(packet.sub_chunk_data.len(), 1);
            assert_eq!(
                packet.sub_chunk_data[0].serialized_sub_chunk.as_deref(),
                Some(expected)
            );
        }
        assert!(resolver.pop_ready().is_none());
        assert_eq!(resolver.stats().pending_transactions, 0);
        assert_eq!(resolver.stats().cache_pinned_bytes, 0);
        assert_eq!(resolver.stats().recovery_requests, 0);
    }
}

/// Replacing one slot keeps the other slots of the same reply, including a shared body.
#[test]
fn replaced_slot_leaves_its_siblings_waiting_for_their_own_bodies() {
    let shared = b"shared section";
    let hash = client_blob_hash(shared);
    let own = b"own section";
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());
    resolver
        .accept_cached_packet(reply(&[
            ([4, 0, 9], Terrain::Blob(client_blob_hash(own))),
            ([4, 1, 9], Terrain::Blob(hash)),
            ([7, 1, 9], Terrain::Blob(hash)),
        ]))
        .unwrap();
    resolver
        .accept_cached_packet(reply(&[([4, 1, 9], Terrain::Air)]))
        .unwrap();
    assert_eq!(
        published(&mut resolver),
        [([4, 1, 9], SubChunkRequestResult::SuccessAllAir)],
        "a sibling's missing body does not hold the replacement"
    );
    assert_eq!(resolver.stats().pending_transactions, 2);

    resolver
        .accept_miss_response(miss_response(vec![(hash, shared.to_vec())]))
        .unwrap();
    assert_eq!(
        published(&mut resolver),
        [([7, 1, 9], SubChunkRequestResult::Success)]
    );
    resolver
        .accept_miss_response(miss_response(vec![(client_blob_hash(own), own.to_vec())]))
        .unwrap();
    assert_eq!(
        published(&mut resolver),
        [([4, 0, 9], SubChunkRequestResult::Success)]
    );
    assert_eq!(resolver.stats().cache_pinned_bytes, 0);
    assert_eq!(resolver.stats().recovery_requests, 0);
}

/// Inline replies replace waiting slots too, and their other columns do not wait together.
#[test]
fn inline_reply_replaces_waiting_slots_by_column() {
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());
    let missing = |body: &[u8]| Terrain::Blob(client_blob_hash(body));
    resolver
        .accept_cached_packet(reply(&[([4, 0, 9], missing(b"replaced"))]))
        .unwrap();
    resolver
        .accept_cached_packet(protocol::Packet::new(cached_level_chunk(
            7,
            9,
            vec![client_blob_hash(b"missing biome")],
            b"",
        )))
        .unwrap();
    let air = |x| inline_entry([x, 0, 9], SubChunkResult::AllAir);
    resolver
        .accept_world_event(
            WorldEvent::SubChunks(SubChunkBatchEvent {
                dimension: 0,
                entries: vec![air(7), air(4)],
            }),
            64,
        )
        .unwrap();
    let Some(BlobCacheReady::WorldEvent(WorldEvent::SubChunks(batch))) = resolver.pop_ready()
    else {
        panic!("the replaced column publishes at once");
    };
    assert_eq!(batch.entries, [air(4)]);
    assert!(
        resolver.pop_ready().is_none(),
        "column 7 still waits for its earlier full column"
    );
    assert_eq!(resolver.stats().pending_transactions, 1);
    assert_eq!(resolver.stats().ordinary_ready_events, 1);
}

/// A reply without terrain neither replaces a waiting slot nor overtakes it.
#[test]
fn failed_reply_keeps_waiting_behind_the_slot_it_names() {
    let body = b"waiting section";
    let hash = client_blob_hash(body);
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());
    resolver
        .accept_cached_packet(reply(&[([4, 0, 9], Terrain::Blob(hash))]))
        .unwrap();
    let failed = WorldEvent::SubChunks(SubChunkBatchEvent {
        dimension: 0,
        entries: vec![inline_entry(
            [4, 0, 9],
            SubChunkResult::Unavailable(SubChunkUnavailable::ChunkNotFound),
        )],
    });
    resolver.accept_world_event(failed.clone(), 64).unwrap();
    assert!(resolver.pop_ready().is_none());
    assert_eq!(resolver.stats().pending_transactions, 1);
    resolver
        .accept_miss_response(miss_response(vec![(hash, body.to_vec())]))
        .unwrap();
    let _ = pop_packet(&mut resolver, "the waiting terrain");
    assert!(
        matches!(resolver.pop_ready(), Some(BlobCacheReady::WorldEvent(event)) if event == failed)
    );
}

/// Block updates keep their place between the terrain sent before and after them.
#[test]
fn replacement_stays_behind_an_earlier_block_update() {
    let body = b"sibling section";
    let hash = client_blob_hash(body);
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());
    resolver
        .accept_cached_packet(reply(&[
            ([4, 0, 9], Terrain::Blob(client_blob_hash(b"replaced"))),
            ([4, 1, 9], Terrain::Blob(hash)),
        ]))
        .unwrap();
    resolver
        .accept_world_event(column_update(4, 9), size_of::<BlockUpdateEvent>())
        .unwrap();
    resolver
        .accept_cached_packet(reply(&[([4, 0, 9], Terrain::Air)]))
        .unwrap();
    assert!(resolver.pop_ready().is_none());

    resolver
        .accept_miss_response(miss_response(vec![(hash, body.to_vec())]))
        .unwrap();
    let _ = pop_packet(&mut resolver, "the sibling's terrain");
    assert!(matches!(
        resolver.pop_ready(),
        Some(BlobCacheReady::WorldEvent(WorldEvent::BlockUpdates(_)))
    ));
    assert_eq!(
        published(&mut resolver),
        [([4, 0, 9], SubChunkRequestResult::SuccessAllAir)]
    );
}

/// Splitting a reply by column cannot push the ordinary lane past its event quota.
#[test]
fn inline_reply_stays_whole_when_its_columns_exceed_the_ordinary_quota() {
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());
    for _ in 0..protocol::MAX_CLIENT_BLOB_ORDINARY_READY_EVENTS - 1 {
        resolver
            .accept_world_event(column_update(40, 40), size_of::<BlockUpdateEvent>())
            .unwrap();
    }
    let reply = WorldEvent::SubChunks(SubChunkBatchEvent {
        dimension: 0,
        entries: vec![
            inline_entry([4, 0, 9], SubChunkResult::AllAir),
            inline_entry([7, 0, 9], SubChunkResult::AllAir),
        ],
    });
    resolver.accept_world_event(reply.clone(), 64).unwrap();
    assert_eq!(
        resolver.stats().ordinary_ready_events,
        protocol::MAX_CLIENT_BLOB_ORDINARY_READY_EVENTS
    );
    let mut last = None;
    while let Some(ready) = resolver.pop_ready() {
        last = Some(ready);
    }
    assert!(matches!(last, Some(BlobCacheReady::WorldEvent(event)) if event == reply));
}

/// Small columns that publish at once cannot take a blocked column's payload charge with them.
#[test]
fn split_inline_reply_charges_each_column_for_its_own_payload() {
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());
    resolver
        .accept_cached_packet(protocol::Packet::new(cached_level_chunk(
            4,
            9,
            vec![client_blob_hash(b"missing biome")],
            b"",
        )))
        .unwrap();
    let payload_bytes = 1024 * 1024;
    let mut blocked_bytes = 0;
    loop {
        let mut entries = vec![inline_entry(
            [4, 0, 9],
            SubChunkResult::Success {
                payload: vec![0; payload_bytes],
            },
        )];
        entries.extend((10..17).map(|x| inline_entry([x, 0, 9], SubChunkResult::AllAir)));
        let reply = WorldEvent::SubChunks(SubChunkBatchEvent {
            dimension: 0,
            entries,
        });
        match resolver.accept_world_event(reply, payload_bytes + 128) {
            Ok(()) => blocked_bytes += payload_bytes,
            Err(error) => {
                assert!(matches!(error, BlobCacheError::OrdinaryLaneFull { .. }));
                break;
            }
        }
        while resolver.pop_ready().is_some() {}
        let charged = resolver.stats().ordinary_ready_bytes;
        assert!(
            (blocked_bytes..=protocol::MAX_CLIENT_BLOB_ORDINARY_READY_BYTES).contains(&charged),
            "{blocked_bytes} payload bytes stay queued but only {charged} are charged"
        );
    }
    assert!(blocked_bytes > 0);
}

/// Every column of a cached reply needs its own transaction slot.
#[test]
fn cached_reply_is_refused_when_its_columns_exceed_the_transaction_bound() {
    let mut resolver = BlobCacheResolver::new(ClientBlobCache::default());
    for _ in 0..protocol::MAX_CLIENT_BLOB_PENDING_TRANSACTIONS - 1 {
        resolver.accept_cached_packet(reply(&[])).unwrap();
    }
    let missing = |body: &[u8]| Terrain::Blob(client_blob_hash(body));
    let mut status = resolver
        .accept_cached_packet(reply(&[
            ([4, 0, 9], missing(b"first column")),
            ([7, 0, 9], missing(b"second column")),
        ]))
        .unwrap();
    assert!(!status.accepted());
    assert!(status.take_admission().is_none());
    assert_eq!(
        resolver.stats().retained_cached_transactions,
        protocol::MAX_CLIENT_BLOB_PENDING_TRANSACTIONS - 1
    );
}
