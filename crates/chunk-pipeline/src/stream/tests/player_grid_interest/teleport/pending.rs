use super::*;

/// A crack after a deferred local teleport sees terrain staged for the destination.
#[test]
fn deferred_teleport_block_crack_uses_staged_destination_column() {
    for with_radius in [true, false] {
        let mut stream = stream_after_publisher_shrink();
        if !with_radius {
            stream.retention.chunk_radius = None;
        }
        let column = ChunkKey::new(0, -9, -16);
        let mut payload = vec![9, 1, (-4_i8) as u8, 1, 0];
        payload.extend(biome_payload(0, 1));
        stream
            .submit(
                4,
                WorldEvent::LevelChunk(LevelChunkEvent {
                    dimension: 0,
                    x: column.x,
                    z: column.z,
                    mode: LevelChunkMode::Inline { count: 1 },
                    payload,
                }),
            )
            .unwrap();
        stream.submit(5, landing_teleport()).unwrap();
        let position = [column.x * 16, -64, column.z * 16];
        stream
            .submit(
                6,
                WorldEvent::BlockCrack(BlockCrackEvent {
                    position,
                    action: BlockCrackAction::Start {
                        progress_per_tick: 7,
                    },
                }),
            )
            .unwrap();
        stream
            .submit(
                7,
                WorldEvent::BlockCrack(BlockCrackEvent {
                    position,
                    action: BlockCrackAction::UpdateSpeed {
                        progress_per_tick: 9,
                    },
                }),
            )
            .unwrap();
        complete_pending_decode_jobs(&mut stream);
        stream.take_committed_ui();
        let snapshot = stream.block_crack_snapshot();
        assert_eq!(snapshot.entries.len(), 1, "with_radius = {with_radius}");
        assert_eq!(snapshot.entries[0].position, position);
        assert_eq!(snapshot.entries[0].server_value, 9);
        assert_eq!(snapshot.status.unsupported_targets, 0);
        assert_eq!(snapshot.status.orphan_updates, 0);
    }
}

#[test]
fn landing_keeps_center_of_preload_for_wider_view() {
    let mut stream = stream_after_publisher_shrink();
    let landing = ChunkKey::new(0, 128, 128);
    let radius = 24;
    let columns = std::iter::once(landing).chain(
        (-radius..=radius)
            .flat_map(|x| (-radius..=radius).map(move |z| (x, z)))
            .filter(|&offset| offset != (0, 0))
            .map(|(x, z)| ChunkKey::new(0, landing.x + x, landing.z + z)),
    );
    let mut sequence = 4;
    for column in columns {
        announce_landing_column(&mut stream, sequence, column);
        complete_pending_decode_jobs(&mut stream);
        sequence += 1;
    }
    assert!(stream.tracked_columns().is_empty());
    stream
        .submit(
            sequence,
            WorldEvent::MovePlayer(MovePlayerEvent {
                runtime_id: 1,
                position: [(landing.x * 16) as f32, 69.62, (landing.z * 16) as f32],
                mode: MovePlayerMode::Teleport,
                teleported: true,
                ..Default::default()
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.pop_next_request().unwrap().chunk, landing);
}

#[test]
fn landing_radius_expansion_claims_preload_outside_initial_grid() {
    let mut stream = stream_after_publisher_shrink();
    stream.submit(4, WorldEvent::ChunkRadiusUpdated(2)).unwrap();
    let outer = ChunkKey::new(0, -4, -16);
    let unrelated = ChunkKey::new(0, 41, 42);
    announce_landing_column(&mut stream, 5, outer);
    announce_landing_column(&mut stream, 6, unrelated);
    complete_pending_decode_jobs(&mut stream);
    stream.submit(7, landing_teleport()).unwrap();
    assert!(stream.take_requests().is_empty());
    stream.submit(8, WorldEvent::ChunkRadiusUpdated(8)).unwrap();
    stream
        .submit(
            9,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [-130, 69, -241],
                radius_blocks: 128,
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.pop_next_request().unwrap().chunk, outer);
    assert_eq!(stream.tracked_columns(), BTreeSet::from([outer]));
}

#[test]
fn walking_after_landing_claims_an_already_announced_column() {
    let mut stream = stream_after_publisher_shrink();
    stream.submit(4, landing_teleport()).unwrap();
    let landing = ChunkKey::new(0, -9, -16);
    let edge = stream.retained_radius().unwrap() + world::CHUNK_VIEW_SLACK + 1;
    let next = ChunkKey::new(0, landing.x + edge, landing.z);
    announce_landing_column(&mut stream, 5, next);
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.take_requests().is_empty());

    stream.take_committed_controls();
    assert!(stream.retain_local([-128.0, 69.62, -240.5]));
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.pop_next_request().unwrap().chunk, next);
    submit_landing_reply(
        &mut stream,
        6,
        SubChunkKey::from_chunk(next, -4),
        non_air_landing_reply(),
    );
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.authority.terrain().is_chunk_loaded(next));
}

#[test]
fn staged_synced_block_update_fences_actor_visibility() {
    let mut stream = stream_after_publisher_shrink();
    let column = ChunkKey::new(0, -9, -16);
    let section = SubChunkKey::from_chunk(column, 4);
    announce_landing_column(&mut stream, 4, column);
    complete_pending_decode_jobs(&mut stream);
    let sync = protocol::ActorBlockSyncMessage {
        actor_unique_id: 2,
        message: 2,
    };
    stream
        .submit(
            5,
            WorldEvent::SyncedBlockUpdates(vec![SyncedBlockUpdateEvent {
                update: BlockUpdateEvent {
                    dimension: 0,
                    position: [column.x * 16, 64, column.z * 16],
                    layer: 0,
                    network_id: 1,
                },
                flags: 3,
                sync,
            }]),
        )
        .unwrap();
    assert!(stream.actor_block_sync_fences().is_empty());
    stream.submit(6, landing_teleport()).unwrap();
    complete_pending_decode_jobs(&mut stream);
    let fences = stream.actor_block_sync_fences();
    assert_eq!(fences.len(), 1);
    assert_eq!(fences[0].key, section);
    assert_eq!(fences[0].sync, sync);
}

/// Encodes and acknowledges the currently queued request for the landing.
pub(super) fn dispatch_landing(stream: &mut WorldStream, column: ChunkKey, at: Instant) {
    let batch = stream
        .prepare_sub_chunk_request([column.x, 0, column.z], 1)
        .unwrap();
    stream.record_sub_chunk_request_transport_pending(&batch, 0);
    stream.acknowledge_sub_chunk_request_sent(&batch.receipt, at);
}

#[test]
fn replacement_landing_request_rejects_superseded_reply_before_dispatch() {
    let (mut stream, landing) = replayed_landing_request();
    let key = SubChunkKey::from_chunk(landing, -4);
    let now = Instant::now();
    // Drain the first visit's write, then dispatch the request that the next announcement replaces.
    submit_landing_reply(&mut stream, 9, key, SubChunkResult::AllAir);
    dispatch_landing(&mut stream, landing, now);
    complete_pending_decode_jobs(&mut stream);
    announce_landing_column(&mut stream, 10, landing);
    complete_pending_decode_jobs(&mut stream);
    submit_landing_reply(&mut stream, 11, key, SubChunkResult::AllAir);
    complete_pending_decode_jobs(&mut stream);
    assert!(!stream.residency.known_air.contains(&key));
    assert!(stream.requests.is_expected(key));

    dispatch_landing(&mut stream, landing, now);
    submit_landing_reply(&mut stream, 12, key, non_air_landing_reply());
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.authority.terrain().is_chunk_loaded(landing));
}

#[test]
fn completed_landing_retires_unanswered_retry_or_confirmation() {
    for confirmation in [false, true] {
        let (mut stream, landing) = replayed_landing_request();
        let key = SubChunkKey::from_chunk(landing, -4);
        let now = Instant::now();
        let mut sequence = 9;
        if !confirmation {
            submit_landing_reply(&mut stream, sequence, key, SubChunkResult::AllAir);
            sequence += 1;
        }
        dispatch_landing(&mut stream, landing, now);
        complete_pending_decode_jobs(&mut stream);
        if confirmation {
            // Two equal replies complete the slot with the confirmation still in flight.
            submit_landing_reply(&mut stream, sequence, key, non_air_landing_reply());
            sequence += 1;
            complete_pending_decode_jobs(&mut stream);
        } else {
            stream.expire_sub_chunk_deadlines(now + SUB_CHUNK_RESPONSE_TIMEOUT);
        }
        dispatch_landing(&mut stream, landing, now);

        submit_landing_reply(&mut stream, sequence, key, non_air_landing_reply());
        complete_pending_decode_jobs(&mut stream);
        assert!(stream.authority.terrain().is_chunk_loaded(landing));
        stream
            .submit(
                sequence + 1,
                WorldEvent::MovePlayer(MovePlayerEvent {
                    runtime_id: 1,
                    position: PLAYER_POSITION,
                    mode: MovePlayerMode::Teleport,
                    teleported: true,
                    ..Default::default()
                }),
            )
            .unwrap();
        announce_landing_column(&mut stream, sequence + 2, landing);
        stream.submit(sequence + 3, landing_teleport()).unwrap();
        complete_pending_decode_jobs(&mut stream);
        dispatch_landing(&mut stream, landing, now);
        submit_landing_reply(&mut stream, sequence + 4, key, SubChunkResult::AllAir);
        complete_pending_decode_jobs(&mut stream);
        assert!(
            stream.requests.is_expected(key),
            "confirmation = {confirmation}"
        );
        assert!(!stream.residency.known_air.contains(&key));
        submit_landing_reply(&mut stream, sequence + 5, key, non_air_landing_reply());
        complete_pending_decode_jobs(&mut stream);
        assert!(stream.requests.is_expected(key));
        assert!(!stream.residency.known_air.contains(&key));
        dispatch_landing(&mut stream, landing, now);
        submit_landing_reply(&mut stream, sequence + 6, key, non_air_landing_reply());
        complete_pending_decode_jobs(&mut stream);
        assert!(stream.authority.terrain().is_chunk_loaded(landing));
    }
}

/// A server can finish the newer request before the one issued on the first visit.
#[test]
fn reordered_return_replies_must_not_publish_retired_terrain() {
    let (mut stream, landing) = replayed_landing_request();
    let key = SubChunkKey::from_chunk(landing, -4);
    dispatch_landing(&mut stream, landing, Instant::now());
    submit_landing_reply(&mut stream, 9, key, non_air_landing_reply());
    complete_pending_decode_jobs(&mut stream);
    submit_landing_reply(&mut stream, 10, key, SubChunkResult::AllAir);
    complete_pending_decode_jobs(&mut stream);
    assert!(!stream.residency.known_air.contains(&key));
    assert!(stream.requests.is_expected(key));
    for sequence in [11, 12] {
        dispatch_landing(&mut stream, landing, Instant::now());
        submit_landing_reply(&mut stream, sequence, key, non_air_landing_reply());
        complete_pending_decode_jobs(&mut stream);
    }
    assert!(stream.authority.terrain().sub_chunk(key).is_some());
    assert!(stream.authority.terrain().is_chunk_loaded(landing));
    assert_eq!(stream.outstanding_sub_chunk_count(), 0);
}

/// A delayed solid section cannot create a collision wall at an empty destination.
#[test]
fn fresh_air_preceding_retired_solid_waits_for_confirmation() {
    let (mut stream, landing) = replayed_landing_request();
    let key = SubChunkKey::from_chunk(landing, -4);
    let now = Instant::now();
    dispatch_landing(&mut stream, landing, now);
    submit_landing_reply(&mut stream, 9, key, SubChunkResult::AllAir);
    complete_pending_decode_jobs(&mut stream);
    dispatch_landing(&mut stream, landing, now);
    submit_landing_reply(&mut stream, 10, key, non_air_landing_reply());
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.requests.is_expected(key));
    assert!(stream.authority.terrain().sub_chunk(key).is_none());
    for sequence in [11, 12] {
        dispatch_landing(&mut stream, landing, now);
        submit_landing_reply(&mut stream, sequence, key, SubChunkResult::AllAir);
        complete_pending_decode_jobs(&mut stream);
    }
    assert!(stream.residency.known_air.contains(&key));
    assert!(stream.authority.terrain().is_chunk_loaded(landing));
    assert_eq!(stream.outstanding_sub_chunk_count(), 0);
}

/// An unstable section must eventually yield to timeout recovery.
#[test]
fn contradictory_replies_do_not_request_immediate_confirmation_forever() {
    let (mut stream, landing) = replayed_landing_request();
    let key = SubChunkKey::from_chunk(landing, -4);
    let now = Instant::now();
    let mut sequence = 9;
    while let Some(batch) = stream.prepare_sub_chunk_request([landing.x, 0, landing.z], 1) {
        assert!(sequence < 20);
        stream.record_sub_chunk_request_transport_pending(&batch, 0);
        stream.acknowledge_sub_chunk_request_sent(&batch.receipt, now);
        let result = if sequence & 1 == 0 {
            non_air_landing_reply()
        } else {
            SubChunkResult::AllAir
        };
        submit_landing_reply(&mut stream, sequence, key, result);
        complete_pending_decode_jobs(&mut stream);
        sequence += 1;
    }
    assert!(sequence > 11);
    assert!(stream.requests.is_expected(key));
    assert!(!stream.residency.known_air.contains(&key));
    assert!(stream.authority.terrain().sub_chunk(key).is_none());
    stream.expire_sub_chunk_deadlines(now + SUB_CHUNK_RESPONSE_TIMEOUT);
    assert!(!stream.requests.is_expected(key));
    assert!(!stream.authority.terrain().is_chunk_loaded(landing));
}
