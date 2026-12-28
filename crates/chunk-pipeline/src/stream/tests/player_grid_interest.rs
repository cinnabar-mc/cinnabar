use super::*;

const PLAYER_POSITION: [f32; 3] = [-511.0, 43.62, -511.0];
const PLAYER_COLUMN: [i32; 2] = [-32, -32];

fn inline_air_event_at(dimension: i32, x: i32, z: i32) -> WorldEvent {
    let range = protocol::vanilla_dimension_range(dimension)
        .expect("test dimension should have a vanilla range");
    let base_y = i8::try_from(range.base_sub_chunk_y)
        .expect("test dimension base sub-chunk Y fits the inline wire field");
    let mut payload = vec![9, 0, base_y as u8];
    payload.extend(biome_payload(dimension, 1));
    WorldEvent::LevelChunk(LevelChunkEvent {
        dimension,
        x,
        z,
        mode: LevelChunkMode::Inline { count: 1 },
        payload,
    })
}

fn stream_after_publisher_shrink() -> WorldStream {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: PLAYER_POSITION,
        world_spawn_position: [-511, 43, -511],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    stream
        .submit(1, WorldEvent::ChunkRadiusUpdated(8))
        .expect("admit confirmed player-grid radius");
    stream
        .submit(
            2,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [-511, 42, -513],
                radius_blocks: 128,
            }),
        )
        .expect("admit initial publisher view");
    stream
        .submit(
            3,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [-512, 64, -512],
                radius_blocks: 32,
            }),
        )
        .expect("admit publisher shrink");
    stream
}

#[test]
fn confirmed_player_grid_admits_inline_column_after_publisher_shrinks() {
    let mut stream = stream_after_publisher_shrink();
    let key = ChunkKey::new(0, -28, -32);
    assert_eq!(PLAYER_COLUMN, [-32, -32]);
    assert!(world::chunk_in_view(8, [key.x, key.z], PLAYER_COLUMN));
    assert!(!stream.column_is_active(key));

    let inactive_before = stream.stats().normalization_reasons.inactive_inline_chunks;
    stream
        .submit(4, inline_air_event_at(key.dimension, key.x, key.z))
        .expect("admit inline announcement into the decode FIFO");
    assert!(!stream.residency.loaded_columns.contains(&key));
    assert!(!stream.required_columns().contains(&key));

    complete_pending_decode_jobs(&mut stream);
    stream.poll(PLAYER_POSITION, 0);

    // Publisher updates move the subscriber view, while successfully decoded
    // ordinary columns within the independently confirmed player grid remain
    // eligible world data and readiness members.
    assert_eq!(
        stream.stats().normalization_reasons.inactive_inline_chunks,
        inactive_before,
        "a player-grid column must not be rejected as inactive publisher data",
    );
    assert!(stream.residency.loaded_columns.contains(&key));
    assert!(stream.required_columns().contains(&key));
    assert!(
        stream
            .residency
            .resident
            .contains(&SubChunkKey::from_chunk(key, -4))
    );

    let target = stream
        .committed_view_cohort()
        .expect("publisher shrink commits a cohort identity");
    assert_eq!(
        target.publisher_geometry,
        Some(client_world::PublisherViewGeometry {
            center_blocks: [-512, -512],
            radius_blocks: 32,
        })
    );
    assert_eq!(stream.publisher.center, Some([-512, 64, -512]));
    assert_eq!(stream.publisher.radius_blocks, Some(32));
    assert_eq!(stream.publisher.radius_chunks, Some(2));

    let status = stream.cohort_status(target);
    assert_eq!(status.expected, 1);
    assert_eq!(status.loaded_target, 1);
    assert_eq!(status.missing_target, 0);
    assert_eq!(status.foreign_loaded, 0);
    assert_eq!(status.foreign_resident, 0);
    assert!(status.is_exact());

    let first_hash = status.required_hash;
    let second = ChunkKey::new(0, -28, -31);
    stream
        .submit(5, inline_air_event_at(second.dimension, second.x, second.z))
        .expect("admit a second player-grid announcement");
    complete_pending_decode_jobs(&mut stream);
    let expanded = stream.cohort_status(target);
    assert_eq!(expanded.expected, 2);
    assert_eq!(expanded.loaded_target, 2);
    assert_ne!(expanded.required_hash, first_hash);
    assert!(expanded.is_exact());
}

#[test]
fn request_and_subchunk_completion_use_confirmed_player_grid_interest() {
    let mut stream = stream_after_publisher_shrink();
    let key = ChunkKey::new(0, -28, -32);
    stream
        .submit(
            4,
            request_level_chunk_event(
                key.dimension,
                key.x,
                key.z,
                LevelChunkMode::LimitedRequests { highest: 1 },
                1,
            ),
        )
        .expect("admit request-mode player-grid announcement");
    complete_pending_decode_jobs(&mut stream);

    assert!(stream.required_columns().contains(&key));
    assert!(stream.requests.requested.contains_key(&key));
    let request = stream
        .pop_next_request()
        .expect("request-mode announcement queues its sub-chunk request");
    acknowledge_request_sent(&mut stream, &request, Instant::now());
    let sub_chunk = SubChunkKey::from_chunk(key, request.base_sub_chunk_y);
    stream
        .submit(
            5,
            WorldEvent::SubChunkReplyAdmission(SubChunkReplyAdmissionEvent {
                cache_reply_id: 0,
                dimension: key.dimension,
                positions: vec![[sub_chunk.x, sub_chunk.y, sub_chunk.z]],
            }),
        )
        .expect("admit correlated reply metadata in player-grid scope");
    stream
        .submit(
            6,
            WorldEvent::SubChunks(SubChunkBatchEvent {
                dimension: key.dimension,
                entries: vec![SubChunkEntryEvent {
                    diagnostics: None,
                    position: [sub_chunk.x, sub_chunk.y, sub_chunk.z],
                    result: SubChunkResult::AllAir,
                }],
            }),
        )
        .expect("admit correlated player-grid reply");
    complete_pending_decode_jobs(&mut stream);
    stream.poll(PLAYER_POSITION, 0);

    assert_eq!(stream.stats().publication_stages.responses_admitted, 1);
    assert_eq!(stream.stats().publication_outcomes.stale, 0);
    assert_eq!(stream.stats().publication_outcomes.all_air, 1);
    assert!(stream.residency.loaded_columns.contains(&key));
    assert!(stream.residency.resident.contains(&sub_chunk));

    stream
        .submit(
            7,
            WorldEvent::ChunkResync(ChunkResyncEvent {
                dimension: key.dimension,
                x: key.x,
                z: key.z,
                requested_sub_chunks: None,
                requested_sub_chunk_ys: Some(vec![sub_chunk.y]),
            }),
        )
        .expect("admit player-grid recovery");
    let recovery = stream
        .pop_next_request()
        .expect("player-grid recovery queues its exact request");
    assert_eq!(recovery.chunk, key);
    assert_eq!(
        (recovery.base_sub_chunk_y, recovery.position_count()),
        (sub_chunk.y, 1)
    );
}

#[test]
fn live_mutations_use_confirmed_player_grid_interest() {
    let mut stream = stream_after_publisher_shrink();
    let key = ChunkKey::new(0, -28, -32);
    stream
        .submit(4, inline_air_event_at(key.dimension, key.x, key.z))
        .expect("admit player-grid column");
    complete_pending_decode_jobs(&mut stream);

    let inactive_blocks = stream.stats().normalization_reasons.inactive_block_updates;
    stream
        .submit(
            5,
            WorldEvent::BlockUpdates(vec![BlockUpdateEvent {
                dimension: key.dimension,
                position: [key.x * 16, -64, key.z * 16],
                layer: 0,
                network_id: 0,
            }]),
        )
        .expect("admit player-grid block update");
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(
        stream.stats().normalization_reasons.inactive_block_updates,
        inactive_blocks
    );
    assert!(
        stream
            .authority
            .terrain()
            .sub_chunk(SubChunkKey::from_chunk(key, -4))
            .is_some()
    );

    let inactive_actors = stream
        .stats()
        .normalization_reasons
        .inactive_block_entity_updates;
    let position = [key.x * 16, -64, key.z * 16];
    let block_entity = BlockEntityKey::new(key.dimension, position[0], position[1], position[2]);
    stream
        .submit(
            6,
            WorldEvent::BlockEntityUpdate(BlockEntityUpdateEvent {
                dimension: key.dimension,
                position,
                nbt: block_entity_nbt("Chest", position),
            }),
        )
        .expect("admit player-grid block-entity update");
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(
        stream
            .stats()
            .normalization_reasons
            .inactive_block_entity_updates,
        inactive_actors
    );
    assert_eq!(
        stream
            .authority
            .terrain()
            .block_entity(block_entity)
            .expect("player-grid block entity commits to the world store")
            .id(),
        Some("Chest")
    );
}

#[test]
fn confirmed_player_grid_interest_uses_clamped_radius_and_bounded_edges() {
    let mut stream = stream_after_publisher_shrink();
    stream
        .submit(4, WorldEvent::ChunkRadiusUpdated(i32::MAX))
        .expect("admit oversized confirmed radius");
    assert_eq!(
        stream.retention.chunk_radius,
        Some(super::MAX_VIEW_RADIUS_CHUNKS)
    );

    let edge = ChunkKey::new(
        0,
        PLAYER_COLUMN[0] + super::MAX_VIEW_RADIUS_CHUNKS + 2,
        PLAYER_COLUMN[1],
    );
    let outside = ChunkKey::new(0, edge.x + 1, edge.z);
    assert!(stream.column_is_data_interesting(edge));
    assert!(!stream.column_is_data_interesting(outside));
    assert!(!stream.column_is_data_interesting(ChunkKey::new(1, edge.x, edge.z)));
    assert!(!stream.column_is_data_interesting(ChunkKey::new(0, i32::MAX, i32::MIN)));
}

#[test]
fn unannounced_player_grid_data_remains_foreign_to_publisher_readiness() {
    let mut stream = stream_after_publisher_shrink();
    let announced = ChunkKey::new(0, -28, -32);
    stream
        .submit(
            4,
            inline_air_event_at(announced.dimension, announced.x, announced.z),
        )
        .expect("admit announced player-grid column");
    complete_pending_decode_jobs(&mut stream);

    let unannounced = SubChunkKey::new(0, -27, -4, -32);
    stream.record_known_air(unannounced);
    stream.residency.loaded_columns.insert(unannounced.chunk());
    let target = stream.committed_view_cohort().unwrap();
    let status = stream.cohort_status(target);
    assert_eq!(status.expected, 1);
    assert_eq!(status.loaded_target, 1);
    assert_eq!(status.foreign_loaded, 1);
    assert_eq!(status.foreign_resident, 1);
    assert!(!status.is_exact());
}

#[test]
fn inline_column_outside_publisher_and_player_grid_remains_inactive() {
    let mut stream = stream_after_publisher_shrink();
    let key = ChunkKey::new(0, -20, -32);
    assert!(!world::chunk_in_view(8, [key.x, key.z], PLAYER_COLUMN));
    assert!(!stream.column_is_active(key));

    stream
        .submit(4, inline_air_event_at(key.dimension, key.x, key.z))
        .expect("admit bounded negative witness into the decode FIFO");
    complete_pending_decode_jobs(&mut stream);
    stream.poll(PLAYER_POSITION, 0);

    assert!(!stream.residency.loaded_columns.contains(&key));
    assert!(!stream.required_columns().contains(&key));
    assert_eq!(
        stream.stats().normalization_reasons.inactive_inline_chunks,
        1
    );
    assert!(stream.take_fatal_error().is_none());
}

#[test]
fn inline_column_in_another_dimension_remains_inactive() {
    let mut stream = stream_after_publisher_shrink();
    let key = ChunkKey::new(1, -28, -32);

    stream
        .submit(4, inline_air_event_at(key.dimension, key.x, key.z))
        .expect("admit supported other-dimension wire into the decode FIFO");
    complete_pending_decode_jobs(&mut stream);
    stream.poll(PLAYER_POSITION, 0);

    assert!(!stream.residency.loaded_columns.contains(&key));
    assert!(!stream.required_columns().contains(&key));
    assert_eq!(
        stream.stats().normalization_reasons.inactive_inline_chunks,
        1
    );
    assert!(stream.take_fatal_error().is_none());
}

#[test]
fn malformed_inline_wire_outside_both_scopes_is_only_inactive() {
    let mut stream = stream_after_publisher_shrink();
    let key = ChunkKey::new(0, -20, -32);
    stream
        .submit(
            4,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: key.dimension,
                x: key.x,
                z: key.z,
                mode: LevelChunkMode::Inline { count: 1 },
                payload: vec![0xff],
            }),
        )
        .expect("admit malformed wire into the decode FIFO");

    complete_pending_decode_jobs(&mut stream);
    stream.poll(PLAYER_POSITION, 0);

    assert!(!stream.residency.loaded_columns.contains(&key));
    assert_eq!(
        stream.stats().normalization_reasons.inactive_inline_chunks,
        1
    );
    assert!(stream.take_fatal_error().is_none());
}

#[test]
fn ordinary_long_travel_prunes_evicted_required_history() {
    let mut stream = stream_after_publisher_shrink();
    let origin = ChunkKey::new(0, -28, -32);
    stream
        .submit(4, inline_air_event_at(origin.dimension, origin.x, origin.z))
        .expect("admit origin announcement");
    complete_pending_decode_jobs(&mut stream);
    let target = stream.committed_view_cohort().unwrap();
    let origin_hash = stream.cohort_status(target).required_hash;
    let mut previous = origin;
    let mut sequence = 5_u64;

    for step in 0..12 {
        let destination = ChunkKey::new(0, step * 32, 0);
        let destination_x = f32::from(i16::try_from(destination.x).unwrap()) * 16.0 + 0.5;
        stream
            .submit(
                sequence,
                WorldEvent::MovePlayer(MovePlayerEvent {
                    runtime_id: 1,
                    position: [destination_x, 43.62, 0.5],
                    mode: MovePlayerMode::Normal,
                    ..Default::default()
                }),
            )
            .expect("commit ordinary long-distance movement");
        sequence += 1;
        stream.take_committed_controls();
        assert!(stream.retain_local([destination_x, 43.62, 0.5]));

        assert!(!stream.residency.loaded_columns.contains(&previous));
        assert!(!stream.required_columns().contains(&previous));

        stream
            .submit(
                sequence,
                inline_air_event_at(destination.dimension, destination.x, destination.z),
            )
            .expect("admit destination player-grid announcement");
        sequence += 1;
        complete_pending_decode_jobs(&mut stream);

        let expected = BTreeSet::from([destination]);
        assert_eq!(stream.required_columns(), &expected);
        let status = stream.cohort_status(target);
        assert_eq!(
            status.required_hash,
            super::super::diagnostics::deterministic_chunk_key_hash(&expected)
        );
        assert_eq!(status.expected, 1);
        assert_eq!(status.loaded_target, 1);
        assert_eq!(status.missing_target, 0);
        assert!(status.is_exact());
        previous = destination;
    }

    assert_ne!(stream.cohort_status(target).required_hash, origin_hash);
    assert_eq!(stream.committed_view_cohort(), Some(target));
    assert_eq!(stream.publisher.epoch, 2);
    assert_eq!(stream.publisher.center, Some([-512, 64, -512]));
    assert_eq!(stream.publisher.radius_blocks, Some(32));
}

#[test]
fn confirmed_radius_shrink_prunes_outer_requirement_but_keeps_inner_pending() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.5, 70.0, 0.5],
        world_spawn_position: [0, 70, 0],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    stream.submit(1, WorldEvent::ChunkRadiusUpdated(8)).unwrap();
    stream
        .submit(
            2,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [0, 70, 0],
                radius_blocks: 32,
            }),
        )
        .unwrap();
    let inner = ChunkKey::new(0, 3, 0);
    let outer = ChunkKey::new(0, 8, 0);
    stream
        .submit(
            3,
            request_level_chunk_event(
                inner.dimension,
                inner.x,
                inner.z,
                LevelChunkMode::LimitedRequests { highest: 1 },
                1,
            ),
        )
        .unwrap();
    stream
        .submit(4, inline_air_event_at(outer.dimension, outer.x, outer.z))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let request = stream.pop_next_request().expect("inner request is queued");
    acknowledge_request_sent(&mut stream, &request, Instant::now());
    let deadlines_before = stream.requests.deadlines.clone();
    let confirmed_attempts_before =
        stream.requests.requested[&inner][&request.base_sub_chunk_y].confirmed_attempts;
    let target = stream.committed_view_cohort().unwrap();

    assert_eq!(stream.required_columns(), &BTreeSet::from([inner, outer]));
    assert!(stream.requests.requested.contains_key(&inner));
    assert!(!stream.residency.loaded_columns.contains(&inner));
    assert!(stream.residency.loaded_columns.contains(&outer));
    assert_eq!(confirmed_attempts_before, 1);
    assert_eq!(stream.requests.deadlines.len(), 1);

    stream.submit(5, WorldEvent::ChunkRadiusUpdated(2)).unwrap();

    assert_eq!(stream.required_columns(), &BTreeSet::from([inner]));
    assert!(stream.requests.requested.contains_key(&inner));
    assert!(!stream.residency.loaded_columns.contains(&inner));
    assert_eq!(stream.requests.deadlines, deadlines_before);
    assert_eq!(
        stream.requests.requested[&inner][&request.base_sub_chunk_y].confirmed_attempts,
        confirmed_attempts_before
    );
    assert!(!stream.tracked_columns().contains(&outer));
    assert_eq!(stream.committed_view_cohort(), Some(target));
    assert_eq!(stream.publisher.center, Some([0, 70, 0]));
    assert_eq!(stream.publisher.radius_blocks, Some(32));
    let status = stream.cohort_status(target);
    assert_eq!(status.expected, 1);
    assert_eq!(status.loaded_target, 0);
    assert_eq!(status.missing_target, 1);
    assert!(!status.target_is_complete());
}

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

/// Publishing the destination first preserves only announcements in the new publisher scope.
#[test]
fn landing_keeps_columns_brought_into_scope_by_publisher() {
    let mut stream = stream_after_publisher_shrink();
    let landing = ChunkKey::new(0, -9, -16);
    let outside_publisher = ChunkKey::new(0, -13, -16);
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
    stream.record_sub_chunk_request_transport_pending(&fresh);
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
    stream.record_sub_chunk_request_transport_pending(&next_request);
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
    stream.record_sub_chunk_request_transport_pending(&first);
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
    let width = 2 * (render_api::UNGRANTED_VIEW_RADIUS_CHUNKS + world::CHUNK_VIEW_SLACK) + 1;
    let capacity = width * width;
    for x in 0..=capacity {
        announce_landing_column(&mut stream, 4 + x as u64, ChunkKey::new(0, x, 0));
        complete_pending_decode_jobs(&mut stream);
    }
    let early = std::mem::take(&mut stream.publisher.early_columns);
    assert_eq!(early.into_columns().count(), capacity as usize);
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
    for retained in [false, true] {
        for batched in [false, true] {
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
            } else {
                stream.submit(9, old_admission.clone()).unwrap();
            }

            if batched {
                let fresh = stream
                    .prepare_sub_chunk_request([landing.x, 0, landing.z], 1)
                    .expect("the old admission must leave the new demand dispatchable");
                stream.record_sub_chunk_request_transport_pending(&fresh);
                stream.acknowledge_sub_chunk_request_sent(&fresh.receipt, Instant::now());
            } else {
                assert_eq!(stream.pop_next_request().unwrap().chunk, landing);
            }
            if retained {
                stream.release_ingress(9);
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
            assert!(stream.authority.terrain().sub_chunk(key).is_some());
            assert!(stream.authority.terrain().is_chunk_loaded(landing));
            assert_eq!(stream.outstanding_sub_chunk_count(), 0);
        }
    }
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
