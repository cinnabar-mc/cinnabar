use super::*;

/// A server can announce the landing column before either change to the client's view.
#[test]
fn early_destination_columns_survive_a_local_teleport() {
    let mut stream = stream_after_publisher_shrink();
    let destination = ChunkKey::new(0, -9, -16);
    for (sequence, x, z) in [(4, -9, -16), (5, -10, -17), (6, 41, 42)] {
        stream
            .submit(
                sequence,
                request_level_chunk_event(
                    0,
                    x,
                    z,
                    LevelChunkMode::LimitedRequests { highest: 9 },
                    1,
                ),
            )
            .unwrap();
    }
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.outstanding_sub_chunk_count(), 0);
    assert!(stream.tracked_columns().is_empty());

    stream.submit(7, landing_teleport()).unwrap();
    stream
        .submit(
            8,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [-129, 68, -240],
                radius_blocks: 128,
            }),
        )
        .unwrap();
    stream.poll([-129.5, 69.62, -240.5], 0);
    assert_eq!(stream.outstanding_sub_chunk_count(), 18);
    assert_eq!(
        stream.required_columns(),
        &BTreeSet::from([destination, ChunkKey::new(0, -10, -17)])
    );
    let request = stream.pop_next_request().unwrap();
    assert_eq!(request.chunk, destination);
    assert_eq!(request.position_count(), 9);
}

/// Lands just across a negative chunk boundary from the published block coordinate.
fn landing_teleport() -> WorldEvent {
    WorldEvent::MovePlayer(MovePlayerEvent {
        runtime_id: 1,
        position: [-129.5, 69.62, -240.5],
        mode: MovePlayerMode::Teleport,
        teleported: true,
        ..Default::default()
    })
}

/// A continuous preload may fill more than one decode window before the teleport.
#[test]
fn landing_keeps_first_column_in_a_large_preload() {
    let mut stream = stream_after_publisher_shrink();
    let landing = ChunkKey::new(0, -9, -16);
    let columns = std::iter::once(landing)
        .chain(
            (-3..=3)
                .flat_map(|dx| (-3..=3).map(move |dz| (dx, dz)))
                .filter_map(|(dx, dz)| {
                    (dx != 0 || dz != 0).then_some(ChunkKey::new(0, landing.x + dx, landing.z + dz))
                }),
        )
        .take(MAX_ADMITTED_HEAVY_EVENTS + 1)
        .collect::<Vec<_>>();
    for (offset, &column) in columns.iter().enumerate() {
        announce_landing_column(&mut stream, 4 + offset as u64, column);
        complete_pending_decode_jobs(&mut stream);
    }
    assert!(stream.tracked_columns().is_empty());
    stream
        .submit(4 + columns.len() as u64, landing_teleport())
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(
        stream
            .take_requests()
            .into_iter()
            .map(|request| request.chunk)
            .collect::<Vec<_>>(),
        columns,
    );
}

/// An unrelated announcement outside both destination scopes stays inactive.
#[test]
fn landing_keeps_columns_brought_into_scope_by_publisher() {
    let mut stream = stream_after_publisher_shrink();
    let landing = ChunkKey::new(0, -9, -16);
    let outside_publisher = ChunkKey::new(0, 41, 42);
    announce_landing_column(&mut stream, 4, landing);
    announce_landing_column(&mut stream, 5, outside_publisher);
    complete_pending_decode_jobs(&mut stream);
    stream
        .submit(
            6,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [-130, 68, -241],
                radius_blocks: 32,
            }),
        )
        .unwrap();
    stream.submit(7, landing_teleport()).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(
        stream
            .take_requests()
            .into_iter()
            .map(|request| request.chunk)
            .collect::<Vec<_>>(),
        [landing]
    );
    assert_eq!(stream.required_columns(), &BTreeSet::from([landing]));
    assert!(!stream.tracked_columns().contains(&outside_publisher));
}

/// Returning to a column cannot give the previous visit's reply authority over a fresh request.
#[test]
fn landing_ignores_reply_queued_before_return_request_is_sent() {
    let (mut stream, landing) = replayed_landing_request();
    let key = SubChunkKey::from_chunk(landing, -4);
    let center = [landing.x, 0, landing.z];
    submit_landing_reply(&mut stream, 9, key, SubChunkResult::AllAir);
    let fresh = stream
        .prepare_sub_chunk_request(center, 1)
        .expect("the stale reply must leave the fresh request dispatchable");
    stream.record_sub_chunk_request_transport_pending(&fresh, 0);
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.requests.is_expected(key));
    assert!(!stream.residency.known_air.contains(&key));

    submit_landing_reply(&mut stream, 10, key, non_air_landing_reply());
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.authority.terrain().sub_chunk(key).is_some());
    assert!(stream.authority.terrain().is_chunk_loaded(landing));
    assert_eq!(stream.outstanding_sub_chunk_count(), 0);

    // Walking across the boundary moves the stream grid and lets the next column load.
    let edge = stream.retained_radius().unwrap() + world::CHUNK_VIEW_SLACK + 1;
    let next = ChunkKey::new(0, landing.x + edge, landing.z);
    assert!(!stream.column_is_data_interesting(next));
    stream.take_committed_controls();
    assert!(stream.retain_local([-128.0, 69.62, -240.5]));
    announce_landing_column(&mut stream, 11, next);
    complete_pending_decode_jobs(&mut stream);
    let next_key = SubChunkKey::from_chunk(next, -4);
    let next_request = stream.prepare_sub_chunk_request(center, 1).unwrap();
    assert_eq!(
        next_request.receipt.members[0].position,
        [next_key.x, next_key.y, next_key.z]
    );
    stream.record_sub_chunk_request_transport_pending(&next_request, 0);
    submit_landing_reply(&mut stream, 12, next_key, SubChunkResult::AllAir);
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.authority.terrain().is_chunk_loaded(landing));
    assert!(stream.authority.terrain().is_chunk_loaded(next));
}

/// Evicts a dispatched request and returns to the same column with new, unsent demand.
fn replayed_landing_request() -> (WorldStream, ChunkKey) {
    let mut stream = stream_after_publisher_shrink();
    let landing = ChunkKey::new(0, -9, -16);
    let center = [landing.x, 0, landing.z];
    announce_landing_column(&mut stream, 4, landing);
    stream.submit(5, landing_teleport()).unwrap();
    complete_pending_decode_jobs(&mut stream);
    let first = stream.prepare_sub_chunk_request(center, 1).unwrap();
    stream.record_sub_chunk_request_transport_pending(&first, 0);
    stream.acknowledge_sub_chunk_request_sent(&first.receipt, Instant::now());

    stream
        .submit(
            6,
            WorldEvent::MovePlayer(MovePlayerEvent {
                runtime_id: 1,
                position: PLAYER_POSITION,
                mode: MovePlayerMode::Teleport,
                teleported: true,
                ..Default::default()
            }),
        )
        .unwrap();
    assert!(!stream.tracked_columns().contains(&landing));
    announce_landing_column(&mut stream, 7, landing);
    stream.submit(8, landing_teleport()).unwrap();
    complete_pending_decode_jobs(&mut stream);
    (stream, landing)
}

/// A decoded terrain fixture distinguishable from an old all-air reply.
fn non_air_landing_reply() -> SubChunkResult {
    SubChunkResult::Success {
        payload: include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../world/fixtures/uniform_non_air.bin"
        ))
        .to_vec(),
    }
}

/// Submits one early announcement with a single requested section.
fn announce_landing_column(stream: &mut WorldStream, sequence: u64, column: ChunkKey) {
    stream
        .submit(
            sequence,
            request_level_chunk_event(
                column.dimension,
                column.x,
                column.z,
                LevelChunkMode::LimitedRequests { highest: 1 },
                1,
            ),
        )
        .unwrap();
}

/// Submits a reply through normal ingress so its decode can finish after dispatch.
fn submit_landing_reply(
    stream: &mut WorldStream,
    sequence: u64,
    key: SubChunkKey,
    result: SubChunkResult,
) {
    stream
        .submit(
            sequence,
            WorldEvent::SubChunks(SubChunkBatchEvent {
                dimension: key.dimension,
                entries: vec![SubChunkEntryEvent {
                    position: [key.x, key.y, key.z],
                    result,
                    diagnostics: None,
                }],
            }),
        )
        .unwrap();
}

/// A replacement owns the request even if later decodes have reserved every slot.
#[test]
fn landing_uses_latest_announcement_after_queue_pressure() {
    let mut stream = stream_after_publisher_shrink();
    for (sequence, highest) in [(4, 2), (5, 9)] {
        stream
            .submit(
                sequence,
                request_level_chunk_event(
                    0,
                    -9,
                    -16,
                    LevelChunkMode::LimitedRequests { highest },
                    1,
                ),
            )
            .unwrap();
    }
    complete_pending_decode_jobs(&mut stream);
    for offset in 0..OUTBOUND_REQUEST_CAPACITY {
        stream.requests.queue.reserve(7 + offset as u64);
    }
    stream.submit(6, landing_teleport()).unwrap();
    assert_eq!(stream.outstanding_sub_chunk_count(), 9);
    assert!(stream.pop_next_request().is_none());
    for offset in 0..OUTBOUND_REQUEST_CAPACITY {
        stream.cancel_request_reservation(7 + offset as u64);
    }
    let request = stream.pop_next_request().unwrap();
    assert_eq!(request.chunk, ChunkKey::new(0, -9, -16));
    assert_eq!(request.position_count(), 9);
    assert!(stream.pop_next_request().is_none());
}

/// A different publisher scope or enough radius confirmations supersede an unclaimed burst.
#[test]
fn stale_announcements_do_not_follow_the_player() {
    for republish in [false, true] {
        let mut stream = stream_after_publisher_shrink();
        stream
            .submit(
                4,
                request_level_chunk_event(
                    0,
                    -9,
                    -16,
                    LevelChunkMode::LimitedRequests { highest: 9 },
                    1,
                ),
            )
            .unwrap();
        complete_pending_decode_jobs(&mut stream);
        let next = if republish {
            stream
                .submit(
                    5,
                    WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                        center: [-576, 64, -512],
                        radius_blocks: 32,
                    }),
                )
                .unwrap();
            6
        } else {
            let next = 5 + MAX_ADMITTED_HEAVY_EVENTS as u64;
            for sequence in 5..next {
                stream
                    .submit(sequence, WorldEvent::ChunkRadiusUpdated(8))
                    .unwrap();
            }
            next
        };
        stream.submit(next, landing_teleport()).unwrap();
        assert_eq!(stream.publisher.center, Some([-130, 69, -241]));
        assert!(stream.tracked_columns().is_empty());
        assert!(stream.pop_next_request().is_none());
    }
}

/// A continuous stream of unrelated announcements cannot retain more than one view.
#[test]
fn continuous_preload_has_a_column_limit() {
    let mut stream = stream_after_publisher_shrink();
    let capacity = crate::stream::cohort::EarlyColumns::CAPACITY as i32;
    for x in 0..=capacity {
        assert!(stream.stage_early_column(
            ChunkKey::new(0, x, 0),
            crate::stream::cohort::EarlyColumnSnapshot::Recovery(None),
            Some(4 + x as u64),
        ));
    }
    assert!(
        stream
            .publisher
            .early_columns
            .remove(ChunkKey::new(0, 0, 0))
            .is_none()
    );
    assert!(
        stream
            .publisher
            .early_columns
            .remove(ChunkKey::new(0, capacity, 0))
            .is_some()
    );
    assert_eq!(
        stream
            .publisher
            .early_columns
            .take_matching(|_| true)
            .count(),
        capacity as usize - 1,
    );
    assert!(stream.tracked_columns().is_empty());
}

/// Local movement can admit a live update before the next publisher update.
#[test]
fn newly_interesting_column_preserves_a_live_block_entity() {
    let mut stream = stream_after_publisher_shrink();
    let key = ChunkKey::new(0, -21, -32);
    announce_landing_column(&mut stream, 4, key);
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.tracked_columns().is_empty());
    stream.retain_for_local_player(
        stream.authority.actor_session_id(),
        0,
        stream.authority.form_dimension_epoch(),
        [-495.0, 43.62, -511.0],
    );
    let position = [key.x * 16, -64, key.z * 16];
    let entity = BlockEntityKey::new(0, position[0], position[1], position[2]);
    stream
        .submit(
            5,
            WorldEvent::BlockEntityUpdate(BlockEntityUpdateEvent {
                dimension: 0,
                position,
                nbt: block_entity_nbt("Chest", position),
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.authority.terrain().block_entity(entity).is_some());
    stream
        .submit(
            6,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: position,
                radius_blocks: 128,
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.pop_next_request().unwrap().chunk, key);
    assert_eq!(
        stream
            .authority
            .terrain()
            .block_entity(entity)
            .unwrap()
            .id(),
        Some("Chest")
    );
}

/// Repeating the source publisher does not tell us where the preload belongs.
#[test]
fn landing_keeps_preload_after_source_publisher_repeats() {
    let mut stream = stream_after_publisher_shrink();
    let landing = ChunkKey::new(0, -9, -16);
    announce_landing_column(&mut stream, 4, landing);
    announce_landing_column(&mut stream, 5, ChunkKey::new(0, 41, 42));
    complete_pending_decode_jobs(&mut stream);

    stream
        .submit(
            6,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [-512, 64, -512],
                radius_blocks: 32,
            }),
        )
        .unwrap();
    assert!(stream.tracked_columns().is_empty());
    stream.submit(7, landing_teleport()).unwrap();
    complete_pending_decode_jobs(&mut stream);
    let requests = stream.take_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].chunk, landing);
    assert_eq!(stream.tracked_columns(), BTreeSet::from([landing]));
}

/// A publisher confirmation claims the columns a wider grant brought into its scope.
#[test]
fn repeated_publisher_claims_preload_in_expanded_radius() {
    let mut stream = stream_after_publisher_shrink();
    stream.submit(4, landing_teleport()).unwrap();
    let publisher = WorldEvent::PublisherUpdate(PublisherUpdateEvent {
        center: [-130, 69, -241],
        radius_blocks: 128,
    });
    stream.submit(5, publisher.clone()).unwrap();
    stream.submit(6, WorldEvent::ChunkRadiusUpdated(2)).unwrap();
    stream.take_committed_controls();
    assert!(stream.retain_local([-128.0, 69.62, -240.5]));

    let newly_active = ChunkKey::new(0, -2, -16);
    let return_column = ChunkKey::new(0, PLAYER_COLUMN[0], PLAYER_COLUMN[1]);
    announce_landing_column(&mut stream, 7, newly_active);
    announce_landing_column(&mut stream, 8, return_column);
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.tracked_columns().is_empty());

    stream.submit(9, WorldEvent::ChunkRadiusUpdated(8)).unwrap();
    stream.submit(10, publisher.clone()).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.pop_next_request().unwrap().chunk, newly_active);
    assert_eq!(stream.tracked_columns(), BTreeSet::from([newly_active]));
    stream.submit(11, publisher).unwrap();
    assert!(stream.pop_next_request().is_none());

    stream
        .submit(
            12,
            WorldEvent::MovePlayer(MovePlayerEvent {
                runtime_id: 1,
                position: PLAYER_POSITION,
                mode: MovePlayerMode::Teleport,
                teleported: true,
                ..Default::default()
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.pop_next_request().unwrap().chunk, return_column);
    assert_eq!(stream.tracked_columns(), BTreeSet::from([return_column]));
}

/// A publisher confirming the current scope leaves preloads for the next landing pending.
#[test]
fn landing_keeps_preload_when_the_source_publisher_confirms_a_provisional_rebase() {
    let mut stream = stream_after_publisher_shrink();
    stream.submit(4, landing_teleport()).unwrap();
    assert!(stream.publisher.provisional_rebase);
    let return_column = ChunkKey::new(0, PLAYER_COLUMN[0], PLAYER_COLUMN[1]);
    announce_landing_column(&mut stream, 5, return_column);
    complete_pending_decode_jobs(&mut stream);

    let center = stream.publisher.center.unwrap();
    stream
        .submit(
            6,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center,
                radius_blocks: 32,
            }),
        )
        .unwrap();
    assert!(!stream.publisher.provisional_rebase);
    assert!(stream.tracked_columns().is_empty());
    stream
        .submit(
            7,
            WorldEvent::MovePlayer(MovePlayerEvent {
                runtime_id: 1,
                position: PLAYER_POSITION,
                mode: MovePlayerMode::Teleport,
                teleported: true,
                ..Default::default()
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let requests = stream.take_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].chunk, return_column);
}

/// Actor traffic does not supersede a pending terrain announcement.
#[test]
fn landing_keeps_preload_through_actor_traffic() {
    let mut stream = stream_after_publisher_shrink();
    let landing = ChunkKey::new(0, -9, -16);
    announce_landing_column(&mut stream, 4, landing);
    complete_pending_decode_jobs(&mut stream);
    let next = 5 + MAX_ADMITTED_HEAVY_EVENTS as u64;
    for sequence in 5..next {
        stream
            .submit(
                sequence,
                WorldEvent::ActorMotion(ActorMotionEvent {
                    actor_runtime_id: 2,
                    motion: [1.0, 0.0, 0.0],
                    tick: sequence,
                }),
            )
            .unwrap();
    }
    stream.submit(next, landing_teleport()).unwrap();
    complete_pending_decode_jobs(&mut stream);
    let requests = stream.take_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].chunk, landing);
}

/// Moving into range may make a newer block authoritative before the publisher catches up.
#[test]
fn newly_interesting_column_preserves_a_live_block() {
    for synced in [false, true] {
        check_live_block_after_walk(synced);
    }
}

/// Uses both server block-update paths to exercise their ordered snapshot preparation.
fn check_live_block_after_walk(synced: bool) {
    let mut stream = stream_after_publisher_shrink();
    let column = ChunkKey::new(0, -21, -32);
    announce_landing_column(&mut stream, 4, column);
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.tracked_columns().is_empty());
    assert!(stream.retain_local([-495.0, 43.62, -511.0]));

    let position = [column.x * 16, 0, column.z * 16];
    let section = SubChunkKey::from_chunk(column, 0);
    let block = |stream: &WorldStream| {
        stream
            .collision_store()
            .sub_chunk(section)
            .and_then(|chunk| chunk.runtime_id(0, 0, 0, 0))
    };
    let update = BlockUpdateEvent {
        dimension: 0,
        position,
        layer: 0,
        network_id: 1,
    };
    let event = if synced {
        WorldEvent::SyncedBlockUpdates(vec![SyncedBlockUpdateEvent {
            update,
            flags: 0,
            sync: protocol::ActorBlockSyncMessage {
                actor_unique_id: -1,
                message: 0,
            },
        }])
    } else {
        WorldEvent::BlockUpdates(vec![update])
    };
    stream.submit(5, event).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(block(&stream), Some(1));

    stream
        .submit(
            6,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: position,
                radius_blocks: 128,
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.pop_next_request().unwrap().chunk, column);
    assert_eq!(block(&stream), Some(1));
}

/// A cached body inherits the age of the packet that announced it, even across redispatch.
#[test]
fn landing_ignores_old_cached_body_resolved_after_redispatch() {
    for (retained, batched, queued) in [
        (false, false, false),
        (false, true, false),
        (true, false, false),
        (true, true, false),
        (false, true, true),
        // A direct handoff has no session watermark. Both admission and body arrive later.
        (false, false, true),
    ] {
        let (mut stream, landing) = replayed_landing_request();
        let key = SubChunkKey::from_chunk(landing, -4);
        let position = [key.x, key.y, key.z];
        let admission = |cache_reply_id| {
            WorldEvent::SubChunkReplyAdmission(SubChunkReplyAdmissionEvent {
                cache_reply_id,
                dimension: 0,
                positions: vec![position],
            })
        };
        let old_admission = admission(1);
        if retained {
            let footprint = stream.ingress_footprint(&old_admission);
            assert!(stream.retain_ingress(9, footprint, 1).unwrap());
        } else if !queued {
            stream.submit(9, old_admission.clone()).unwrap();
        }

        if batched {
            let fresh = stream
                .prepare_sub_chunk_request([landing.x, 0, landing.z], 1)
                .expect("the old admission must leave the new demand dispatchable");
            stream.record_sub_chunk_request_transport_pending(&fresh, if queued { 9 } else { 0 });
            stream.acknowledge_sub_chunk_request_sent(&fresh.receipt, Instant::now());
        } else {
            assert_eq!(stream.pop_next_request().unwrap().chunk, landing);
        }
        if retained {
            stream.release_ingress(9);
        }
        if retained || queued {
            stream.submit(9, old_admission).unwrap();
        }

        let body = |cache_reply_id, result| {
            let absent = protocol::HeightmapDiagnostic {
                kind: 0,
                payload_present: false,
                sample_count: 0,
                min: None,
                max: None,
            };
            WorldEvent::SubChunks(SubChunkBatchEvent {
                dimension: 0,
                entries: vec![SubChunkEntryEvent {
                    position,
                    diagnostics: Some(protocol::SubChunkDiagnostic {
                        cache_reply_id,
                        payload_present: matches!(result, SubChunkResult::Success { .. }),
                        heightmap: absent,
                        render_heightmap: absent,
                    }),
                    result,
                }],
            })
        };

        stream.submit(10, body(1, SubChunkResult::AllAir)).unwrap();
        complete_pending_decode_jobs(&mut stream);
        assert!(
            stream.requests.is_expected(key),
            "the old body consumed new demand"
        );
        assert!(!stream.residency.known_air.contains(&key));

        stream.submit(11, admission(2)).unwrap();
        stream.submit(12, body(2, non_air_landing_reply())).unwrap();
        complete_pending_decode_jobs(&mut stream);
        if queued && !batched {
            // Both responses crossed the direct handoff and disagree.
            assert!(stream.requests.is_expected(key));
            assert!(!stream.residency.known_air.contains(&key));
            assert_eq!(stream.pop_next_request().unwrap().chunk, landing);
            stream.submit(13, admission(3)).unwrap();
            stream.submit(14, body(3, non_air_landing_reply())).unwrap();
            complete_pending_decode_jobs(&mut stream);
        }
        assert!(stream.authority.terrain().sub_chunk(key).is_some());
        assert!(stream.authority.terrain().is_chunk_loaded(landing));
        assert_eq!(stream.outstanding_sub_chunk_count(), 0);
    }
}

#[test]
fn landing_ignores_reply_in_the_session_fifo_at_redispatch() {
    let (mut stream, landing) = replayed_landing_request();
    let key = SubChunkKey::from_chunk(landing, -4);
    let request = stream
        .prepare_sub_chunk_request([landing.x, 0, landing.z], 1)
        .unwrap();
    // The source has sequenced reply 9, and the frame has drained only through the return at 8.
    stream.record_sub_chunk_request_transport_pending(&request, 9);
    stream.acknowledge_sub_chunk_request_sent(&request.receipt, Instant::now());
    submit_landing_reply(&mut stream, 9, key, SubChunkResult::AllAir);
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.requests.is_expected(key));
    assert!(!stream.residency.known_air.contains(&key));
    submit_landing_reply(&mut stream, 10, key, non_air_landing_reply());
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.authority.terrain().sub_chunk(key).is_some());
    assert!(stream.authority.terrain().is_chunk_loaded(landing));
}

/// An epoch can change even when both block centers occupy the same chunk.
#[test]
fn publisher_epoch_move_inside_one_chunk_retires_preload() {
    let mut stream = stream_after_publisher_shrink();
    let epoch = stream.publisher.epoch;
    announce_landing_column(&mut stream, 4, ChunkKey::new(0, -9, -16));
    complete_pending_decode_jobs(&mut stream);
    stream
        .submit(
            5,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [-501, 64, -512],
                radius_blocks: 32,
            }),
        )
        .unwrap();
    assert_ne!(stream.publisher.epoch, epoch);
    stream.submit(6, landing_teleport()).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.tracked_columns().is_empty());
}

/// A newer recovery owns its resident sections and the rest of its pending demand.
#[test]
fn resync_supersedes_preload_before_live_updates() {
    let mut stream = stream_after_publisher_shrink();
    let column = ChunkKey::new(0, -21, -32);
    announce_landing_column(&mut stream, 4, column);
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.retain_local([-495.0, 43.62, -511.0]));
    stream
        .submit(
            5,
            WorldEvent::ChunkResync(ChunkResyncEvent {
                dimension: column.dimension,
                x: column.x,
                z: column.z,
                requested_sub_chunks: None,
                requested_sub_chunk_ys: None,
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let recovery = stream.pop_next_request().unwrap();
    assert_eq!(recovery.chunk, column);
    let section = SubChunkKey::from_chunk(column, 0);
    assert!(stream.requests.is_expected(section));
    let SubChunkResult::Success { mut payload } = non_air_landing_reply() else {
        unreachable!()
    };
    payload[2] = 0;
    submit_landing_reply(&mut stream, 6, section, SubChunkResult::Success { payload });
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.authority.terrain().sub_chunk(section).is_some());
    let waiting = stream.outstanding_sub_chunk_count();
    assert_eq!(waiting + 1, recovery.position_count());
    stream
        .submit(
            7,
            WorldEvent::BlockUpdates(vec![BlockUpdateEvent {
                dimension: 0,
                position: [column.x * 16, 16, column.z * 16],
                layer: 0,
                network_id: 1,
            }]),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.authority.terrain().sub_chunk(section).is_some());
    assert_eq!(stream.outstanding_sub_chunk_count(), waiting);
}

#[test]
fn inline_replacement_loads_only_at_the_landing() {
    let mut stream = stream_after_publisher_shrink();
    let column = ChunkKey::new(0, -9, -16);
    announce_landing_column(&mut stream, 4, column);
    stream
        .submit(5, inline_air_event_at(0, column.x, column.z))
        .unwrap();
    stream.submit(6, inline_air_event_at(0, 41, 42)).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.tracked_columns().is_empty());

    stream.submit(7, landing_teleport()).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.tracked_columns(), BTreeSet::from([column]));
    assert!(stream.residency.loaded_columns.contains(&column));
    assert!(stream.take_requests().is_empty());
}

#[test]
fn publisher_first_keeps_unclaimed_columns_for_the_landing_grid() {
    let mut stream = stream_after_publisher_shrink();
    let column = ChunkKey::new(0, -13, -16);
    let unrelated = ChunkKey::new(0, 41, 42);
    announce_landing_column(&mut stream, 4, column);
    announce_landing_column(&mut stream, 5, unrelated);
    complete_pending_decode_jobs(&mut stream);
    stream
        .submit(
            6,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [-130, 68, -241],
                radius_blocks: 32,
            }),
        )
        .unwrap();
    assert!(stream.tracked_columns().is_empty());
    stream.submit(7, landing_teleport()).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.tracked_columns(), BTreeSet::from([column]));
    assert_eq!(stream.take_requests()[0].chunk, column);
}

#[test]
fn inactive_full_resync_replaces_preload_at_landing() {
    let mut stream = stream_after_publisher_shrink();
    let column = ChunkKey::new(0, -9, -16);
    announce_landing_column(&mut stream, 4, column);
    complete_pending_decode_jobs(&mut stream);
    stream
        .submit(
            5,
            WorldEvent::ChunkResync(ChunkResyncEvent {
                dimension: column.dimension,
                x: column.x,
                z: column.z,
                requested_sub_chunks: None,
                requested_sub_chunk_ys: None,
            }),
        )
        .unwrap();
    assert!(stream.tracked_columns().is_empty());
    stream.submit(6, landing_teleport()).unwrap();
    complete_pending_decode_jobs(&mut stream);
    let requests = stream.take_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].chunk, column);
    let range = protocol::vanilla_dimension_range(column.dimension).unwrap();
    assert_eq!(requests[0].position_count(), range.sub_chunk_count);
    assert!(
        !stream
            .residency
            .known_air
            .contains(&SubChunkKey::from_chunk(column, 4))
    );
}

#[test]
fn landing_applies_inactive_block_and_entity_mutations_after_the_preload() {
    for synced in [false, true] {
        let mut stream = stream_after_publisher_shrink();
        let column = ChunkKey::new(0, -9, -16);
        let position = [column.x * 16, 64, column.z * 16];
        let section = SubChunkKey::from_chunk(column, 4);
        let entity = BlockEntityKey::new(0, position[0], position[1], position[2]);
        announce_landing_column(&mut stream, 4, column);
        complete_pending_decode_jobs(&mut stream);
        let update = BlockUpdateEvent {
            dimension: 0,
            position,
            layer: 0,
            network_id: 1,
        };
        let event = if synced {
            WorldEvent::SyncedBlockUpdates(vec![SyncedBlockUpdateEvent {
                update,
                flags: 0,
                sync: protocol::ActorBlockSyncMessage {
                    actor_unique_id: -1,
                    message: 0,
                },
            }])
        } else {
            WorldEvent::BlockUpdates(vec![update])
        };
        stream.submit(5, event).unwrap();
        stream
            .submit(
                6,
                WorldEvent::BlockEntityUpdate(BlockEntityUpdateEvent {
                    dimension: 0,
                    position,
                    nbt: block_entity_nbt("Chest", position),
                }),
            )
            .unwrap();
        complete_pending_decode_jobs(&mut stream);
        assert!(stream.tracked_columns().is_empty());
        assert!(stream.authority.terrain().block_entity(entity).is_none());

        stream.submit(7, landing_teleport()).unwrap();
        complete_pending_decode_jobs(&mut stream);
        assert_eq!(
            stream
                .collision_store()
                .sub_chunk(section)
                .and_then(|data| data.runtime_id(0, 0, 0, 0)),
            Some(1)
        );
        assert_eq!(
            stream
                .authority
                .terrain()
                .block_entity(entity)
                .unwrap()
                .id(),
            Some("Chest")
        );
    }
}

/// A retired write can still answer after the next visit's request has left the client.
#[test]
fn landing_confirms_an_ambiguous_reply_after_redispatch() {
    for old_reply_arrives in [true, false] {
        let (mut stream, landing) = replayed_landing_request();
        let key = SubChunkKey::from_chunk(landing, -4);
        let center = [landing.x, 0, landing.z];
        let fresh = stream.prepare_sub_chunk_request(center, 1).unwrap();
        stream.record_sub_chunk_request_transport_pending(&fresh, 0);
        stream.acknowledge_sub_chunk_request_sent(&fresh.receipt, Instant::now());

        // Without a request ID the first answer could belong to either visit.
        let first = if old_reply_arrives {
            SubChunkResult::AllAir
        } else {
            non_air_landing_reply()
        };
        submit_landing_reply(&mut stream, 9, key, first);
        complete_pending_decode_jobs(&mut stream);
        assert!(stream.requests.is_expected(key));
        assert!(!stream.residency.known_air.contains(&key));
        assert!(stream.authority.terrain().sub_chunk(key).is_none());

        if !old_reply_arrives {
            let retry = stream
                .prepare_sub_chunk_request(center, 1)
                .expect("confirm the sole answer");
            assert_eq!(retry.receipt.members.len(), 1);
            stream.record_sub_chunk_request_transport_pending(&retry, 0);
            stream.acknowledge_sub_chunk_request_sent(&retry.receipt, Instant::now());
        }
        submit_landing_reply(&mut stream, 10, key, non_air_landing_reply());
        complete_pending_decode_jobs(&mut stream);
        if old_reply_arrives {
            assert!(stream.requests.is_expected(key));
            assert!(!stream.residency.known_air.contains(&key));
            pending::dispatch_landing(&mut stream, landing, Instant::now());
            submit_landing_reply(&mut stream, 11, key, non_air_landing_reply());
            complete_pending_decode_jobs(&mut stream);
        }
        assert!(stream.authority.terrain().sub_chunk(key).is_some());
        assert!(stream.authority.terrain().is_chunk_loaded(landing));
        assert_eq!(stream.outstanding_sub_chunk_count(), 0);
        assert!(stream.prepare_sub_chunk_request(center, 1).is_none());
    }
}

mod pending;

/// Destination columns announced before a single server teleport survive it.
#[test]
fn destination_columns_before_server_teleport_survive() {
    let mut stream = stream_after_publisher_shrink();
    let columns = [
        ChunkKey::new(0, 26, 81),
        ChunkKey::new(0, 25, 81),
        ChunkKey::new(0, 26, 82),
        ChunkKey::new(0, 27, 81),
        ChunkKey::new(0, 26, 80),
    ];
    stream
        .submit(
            4,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [422, 77, 1302],
                radius_blocks: 192,
            }),
        )
        .unwrap();
    for (i, &column) in columns.iter().enumerate() {
        stream
            .submit(
                5 + i as u64,
                request_level_chunk_event(
                    0,
                    column.x,
                    column.z,
                    LevelChunkMode::LimitedRequests { highest: 9 },
                    1,
                ),
            )
            .unwrap();
    }
    stream
        .submit(
            10,
            WorldEvent::MovePlayer(MovePlayerEvent {
                runtime_id: 1,
                position: [431.5, 77.62, 1302.5],
                mode: MovePlayerMode::Teleport,
                teleported: true,
                ..Default::default()
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    stream.poll([431.5, 77.62, 1302.5], 0);
    let requested: BTreeSet<_> = stream
        .take_requests()
        .into_iter()
        .map(|r| r.chunk)
        .collect();
    for column in columns {
        assert!(
            requested.contains(&column),
            "missing request for {column:?}; got {requested:?}",
        );
    }
}

/// Two local teleports in one ingress burst settle on the final destination without losing
/// columns the server already published there.
#[test]
fn burst_local_teleports_keep_destination_columns() {
    let mut stream = stream_after_publisher_shrink();
    let columns = [
        ChunkKey::new(0, 26, 81),
        ChunkKey::new(0, 25, 81),
        ChunkKey::new(0, 26, 82),
        ChunkKey::new(0, 27, 81),
        ChunkKey::new(0, 26, 80),
    ];
    stream
        .submit(
            4,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [422, 77, 1302],
                radius_blocks: 192,
            }),
        )
        .unwrap();
    for (i, &column) in columns.iter().enumerate() {
        stream
            .submit(
                5 + i as u64,
                request_level_chunk_event(
                    0,
                    column.x,
                    column.z,
                    LevelChunkMode::LimitedRequests { highest: 9 },
                    1,
                ),
            )
            .unwrap();
    }
    stream
        .submit(
            10,
            WorldEvent::MovePlayer(MovePlayerEvent {
                runtime_id: 1,
                position: PLAYER_POSITION,
                mode: MovePlayerMode::Teleport,
                teleported: true,
                ..Default::default()
            }),
        )
        .unwrap();
    stream
        .submit(
            11,
            WorldEvent::MovePlayer(MovePlayerEvent {
                runtime_id: 1,
                position: [431.5, 77.62, 1302.5],
                mode: MovePlayerMode::Teleport,
                teleported: true,
                ..Default::default()
            }),
        )
        .unwrap();
    stream
        .submit(
            12,
            request_level_chunk_event(
                0,
                27,
                82,
                LevelChunkMode::LimitedRequests { highest: 11 },
                1,
            ),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    stream.poll([431.5, 77.62, 1302.5], 0);
    let requested: BTreeSet<_> = stream
        .take_requests()
        .into_iter()
        .map(|r| r.chunk)
        .collect();
    for column in columns {
        assert!(
            requested.contains(&column),
            "missing request for {column:?}; got {requested:?}",
        );
    }
    assert!(requested.contains(&ChunkKey::new(0, 27, 82)));
}

/// A publisher update later in the same ready pass wins over an earlier deferred teleport.
#[test]
fn publisher_update_after_deferred_teleport_keeps_its_scope() {
    let mut stream = stream_after_publisher_shrink();
    let pending = ChunkKey::new(0, -9, -16);
    announce_landing_column(&mut stream, 4, pending);
    stream
        .submit(
            5,
            WorldEvent::MovePlayer(MovePlayerEvent {
                runtime_id: 1,
                position: [-129.5, 69.62, -240.5],
                mode: MovePlayerMode::Teleport,
                teleported: true,
                ..Default::default()
            }),
        )
        .unwrap();
    stream
        .submit(
            6,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [-512, 64, -512],
                radius_blocks: 32,
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.publisher.center, Some([-512, 64, -512]));
    assert!(!stream.publisher.provisional_rebase);
    assert!(stream.publisher.cohort.is_some());
}

/// A destination column admitted after a deferred teleport stays required across its rebase.
#[test]
fn deferred_teleport_keeps_destination_required_columns() {
    let mut stream = stream_after_publisher_shrink();
    let pending = ChunkKey::new(0, -32, -32);
    let destination = ChunkKey::new(0, -9, -16);
    announce_landing_column(&mut stream, 4, pending);
    stream.submit(5, landing_teleport()).unwrap();
    stream
        .submit(
            6,
            request_level_chunk_event(
                0,
                destination.x,
                destination.z,
                LevelChunkMode::LimitedRequests { highest: 1 },
                1,
            ),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.required_columns(), &BTreeSet::from([destination]));
}
