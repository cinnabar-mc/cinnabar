use super::*;

/// Starts without any server height definitions.
fn stream_in_dimension(dimension: i32) -> WorldStream {
    WorldStream::new(WorldBootstrap {
        dimension,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: RAW_IDS.air,
        block_network_ids_are_hashes: false,
    })
}

fn server_height_stream() -> WorldStream {
    let mut stream = stream_in_dimension(0);
    stream
        .submit(
            1,
            WorldEvent::DimensionHeights(vec![protocol::DimensionHeightDiagnostic {
                name: Arc::from("minecraft:overworld"),
                dimension: 3,
                minimum_y: 0,
                maximum_y: 256,
                generator: 1,
            }]),
        )
        .unwrap();
    stream
}

#[test]
fn advertised_height_places_inline_terrain_at_the_server_origin() {
    let mut stream = server_height_stream();
    stream
        .submit(
            2,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: 0,
                x: 0,
                z: 0,
                mode: LevelChunkMode::Inline { count: 1 },
                payload: vec![8, 1, 1, 14],
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let key = SubChunkKey::new(0, 0, 0, 0);
    assert_eq!(
        stream
            .authority
            .terrain()
            .sub_chunk(key)
            .and_then(|chunk| chunk.runtime_id(0, 0, 0, 0)),
        Some(7)
    );
    assert!(
        stream
            .authority
            .terrain()
            .sub_chunk(SubChunkKey::new(0, 0, -4, 0))
            .is_none()
    );
    assert_eq!(stream.top_non_air_block_y(0, 0), Some(15));
    assert_eq!(stream.light_column_top_sub_chunk_y(key), Some(15));
}

/// A block written above or below the dimension's height is dropped.
#[test]
fn blocks_outside_the_height_are_ignored() {
    let mut stream = server_height_stream();
    let updates = [-1, 0, 255, 256]
        .map(|y| protocol::BlockUpdateEvent {
            dimension: 0,
            position: [0, y, 0],
            layer: 0,
            network_id: 7,
        })
        .to_vec();
    stream.submit(2, WorldEvent::BlockUpdates(updates)).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!([0, 255].map(|y| block_at(&stream, y)), [Some(7); 2]);
    assert_eq!([-1, 256].map(|y| block_at(&stream, y)), [None; 2]);
    let skipped = stream
        .stats()
        .normalization_reasons
        .block_updates_outside_height;
    assert_eq!(skipped, 2);
}

/// Defines a custom dimension with sixteen complete sections.
fn custom_height() -> WorldEvent {
    WorldEvent::DimensionHeights(vec![protocol::DimensionHeightDiagnostic {
        name: Arc::from("example:dimension"),
        dimension: 1000,
        minimum_y: 0,
        maximum_y: 256,
        generator: 1,
    }])
}

/// Pairs a solid block with a transition that waits for its mesh.
fn synced_block(dimension: i32, y: i32) -> protocol::SyncedBlockUpdateEvent {
    protocol::SyncedBlockUpdateEvent {
        update: BlockUpdateEvent {
            dimension,
            position: [0, y, 0],
            layer: 0,
            network_id: 7,
        },
        flags: 0x13,
        sync: protocol::ActorBlockSyncMessage {
            actor_unique_id: -2,
            message: 2,
        },
    }
}

/// Reads the base layer of the test column from collision terrain.
fn block_at(stream: &WorldStream, y: i32) -> Option<u32> {
    let key = SubChunkKey::new(stream.current_dimension(), 0, y.div_euclid(16), 0);
    stream
        .collision_store()
        .sub_chunk(key)?
        .runtime_id(0, 0, y.rem_euclid(16) as u8, 0)
}

#[test]
fn late_custom_height_retires_committed_and_in_flight_outside_blocks() {
    let mut stream = stream_in_dimension(1000);
    let high = synced_block(1000, 300);
    let updates = vec![high, synced_block(1000, 0)];
    stream
        .submit(1, WorldEvent::SyncedBlockUpdates(updates))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(block_at(&stream, 300), Some(7));
    assert_eq!(stream.actor_block_sync_fences().len(), 2);

    let mut pending = vec![synced_block(1000, -1).update; INLINE_BLOCK_MUTATION_UPDATES];
    pending.push(synced_block(1000, 255).update);
    stream.submit(2, WorldEvent::BlockUpdates(pending)).unwrap();
    stream.submit(3, custom_height()).unwrap();
    assert_eq!(stream.stats().queued_decode_jobs, 1);
    complete_pending_decode_jobs(&mut stream);
    assert_eq!([0, 255].map(|y| block_at(&stream, y)), [Some(7); 2]);
    assert_eq!(block_at(&stream, 300), None);
    assert_eq!(block_at(&stream, -1), None);
    let key = SubChunkKey::new(1000, 0, 15, 0);
    assert_eq!(stream.light_column_top_sub_chunk_y(key), Some(15));
    let fences = stream.actor_block_sync_fences();
    assert_eq!(fences.len(), 1);
    assert_eq!(fences[0].key, SubChunkKey::new(1000, 0, 0, 0));

    let air = BlockUpdateEvent {
        network_id: RAW_IDS.air,
        ..high.update
    };
    stream
        .submit(4, WorldEvent::BlockUpdates(vec![air]))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(block_at(&stream, 300), None);
    assert_eq!(
        stream
            .stats()
            .normalization_reasons
            .block_updates_outside_height,
        1
    );
}

#[test]
fn late_height_withdraws_the_last_uploaded_section_during_a_detail_scan() {
    let mut stream = stream_in_dimension(1000);
    let high = synced_block(1000, 300).update;
    stream
        .submit(1, WorldEvent::BlockUpdates(vec![high]))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let (key, _) = split_block_update(high).unwrap();
    let mesh = stream.mesh.mesh_jobs.pending.remove(&key).unwrap();
    stream.acknowledge_mesh_upload(key, mesh.revision, mesh.since, Instant::now());

    stream.budget.between_frames_service = true;
    stream.set_full_detail_radius(Some(1));
    stream.submit(2, custom_height()).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(block_at(&stream, 300), None);
    stream.dispatch_mesh_jobs_with_limits([0.0; 3], 0, 1);
    assert!(matches!(
        stream.pop_mesh_change(),
        Some(WorldMeshChange::Remove { key: removed, .. }) if removed == key
    ));
}

#[test]
fn mixed_synced_batch_keeps_only_in_range_writes_and_actor_transitions() {
    let mut stream = server_height_stream();
    let heights = [-1, 0, 256, 255];
    let updates = heights.map(|y| synced_block(0, y));
    stream
        .submit(2, WorldEvent::SyncedBlockUpdates(updates.to_vec()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(
        heights.map(|y| block_at(&stream, y)),
        [None, Some(7), None, Some(7)]
    );
    let fences = stream.actor_block_sync_fences();
    assert_eq!(
        fences.iter().map(|fence| fence.key.y).collect::<Vec<_>>(),
        [0, 15]
    );
    let stats = stream.stats();
    assert_eq!(stats.normalization_reasons.block_updates_outside_height, 2);
    assert_eq!(stats.normalization_errors, 2);
}

#[test]
fn advertised_height_controls_subchunk_requests() {
    let mut stream = server_height_stream();
    stream
        .submit(
            2,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: 0,
                x: 0,
                z: 0,
                mode: LevelChunkMode::LimitedRequests { highest: 2 },
                payload: Vec::new(),
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.requests.is_expected(SubChunkKey::new(0, 0, 0, 0)));
    assert!(stream.requests.is_expected(SubChunkKey::new(0, 0, 1, 0)));
    assert!(!stream.requests.is_expected(SubChunkKey::new(0, 0, -4, 0)));
}

#[test]
fn definitions_waiting_behind_decode_do_not_shift_admitted_columns() {
    let mut stream = stream_in_dimension(0);
    stream
        .submit(
            1,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: 0,
                x: 0,
                z: 0,
                mode: LevelChunkMode::Inline { count: 1 },
                payload: vec![8, 1, 1, 14],
            }),
        )
        .unwrap();
    stream
        .submit(
            2,
            WorldEvent::DimensionHeights(vec![protocol::DimensionHeightDiagnostic {
                name: Arc::from("minecraft:overworld"),
                dimension: 3,
                minimum_y: 0,
                maximum_y: 256,
                generator: 1,
            }]),
        )
        .unwrap();
    stream
        .submit(
            3,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: 0,
                x: 1,
                z: 0,
                mode: LevelChunkMode::Inline { count: 1 },
                payload: vec![8, 1, 1, 14],
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let base = vanilla_dimension_range(0).unwrap().base_sub_chunk_y;
    for x in [0, 1] {
        assert!(
            stream
                .authority
                .terrain()
                .sub_chunk(SubChunkKey::new(0, x, base, 0))
                .is_some()
        );
        assert!(
            stream
                .authority
                .terrain()
                .sub_chunk(SubChunkKey::new(0, x, 0, 0))
                .is_none()
        );
    }
}

#[test]
fn new_dimension_definition_is_available_to_later_decode_while_commits_wait() {
    let mut stream = server_height_stream();
    stream
        .submit(
            2,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: 0,
                x: 0,
                z: 0,
                mode: LevelChunkMode::Inline { count: 0 },
                payload: Vec::new(),
            }),
        )
        .unwrap();
    stream.submit(3, custom_height()).unwrap();
    stream
        .submit(
            4,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: 1000,
                x: 0,
                z: 0,
                mode: LevelChunkMode::Inline { count: 1 },
                payload: vec![8, 1, 1, 14],
            }),
        )
        .unwrap();
    let Some(QueuedDecodeJob {
        job: DecodeJob::InlineLevelChunk { slots, .. },
        ..
    }) = stream.decode.pending_decode.back()
    else {
        panic!("declared dimension must retain its decode job");
    };
    assert_eq!(slots.base_sub_chunk_y, 0);
    assert_eq!(slots.count, 16);
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(
        stream
            .stats
            .normalization_reasons
            .unsupported_level_chunk_dimensions,
        0
    );
}

#[test]
fn synced_block_admission_freezes_height_before_later_definitions() {
    let mut stream = stream_in_dimension(0);
    stream
        .submit(
            1,
            WorldEvent::SyncedBlockUpdates(vec![protocol::SyncedBlockUpdateEvent {
                update: BlockUpdateEvent {
                    dimension: 0,
                    position: [0, -64, 0],
                    layer: 0,
                    network_id: RAW_IDS.air,
                },
                flags: 0,
                sync: protocol::ActorBlockSyncMessage {
                    actor_unique_id: -1,
                    message: 0,
                },
            }]),
        )
        .unwrap();
    stream
        .submit(
            2,
            WorldEvent::DimensionHeights(vec![protocol::DimensionHeightDiagnostic {
                name: Arc::from("minecraft:overworld"),
                dimension: 3,
                minimum_y: 0,
                maximum_y: 256,
                generator: 1,
            }]),
        )
        .unwrap();
    assert_eq!(stream.dimension_range(0), vanilla_dimension_range(0));
}
