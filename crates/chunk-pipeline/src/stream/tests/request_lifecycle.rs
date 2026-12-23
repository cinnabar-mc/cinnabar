use {super::*, render_api::PublicationServiceConfig};

mod recovery;

#[test]
fn collision_revision_commit_errors_are_mutation_failures_not_decode_failures() {
    assert!(crate::stream::sequencing::chunk_commit_is_mutation_failure(
        &world::DecodeError::CollisionRevision(world::CollisionRevisionError::Exhausted)
    ));
    assert!(
        !crate::stream::sequencing::chunk_commit_is_mutation_failure(
            &world::DecodeError::BlockEntity(world::BlockEntityError::TrailingBytes {
                remaining: 1
            })
        )
    );
}

#[test]
fn default_config_has_explicit_minimum_frame_and_burst_bounds() {
    let config = PublicationServiceConfig::DEFAULT;
    assert_eq!(config.minimum_items_per_second, 4_096);
    assert_eq!(config.minimum_bytes_per_second, 64 * 1024 * 1024);
    assert_eq!(config.target_items_per_second, 8_192);
    assert_eq!(config.target_bytes_per_second, 128 * 1024 * 1024);
    assert_eq!(config.maximum_frame_items, 512);
    assert_eq!(config.maximum_frame_bytes, 64 * 1024 * 1024);
    assert_eq!(config.maximum_burst_items, 8_192);
    assert_eq!(config.maximum_burst_bytes, 128 * 1024 * 1024);
    assert_eq!(config.maximum_zero_byte_operations_per_frame, 256);
    assert!(config.minimum_bytes_per_second <= config.target_bytes_per_second);
    assert!(config.maximum_frame_bytes <= config.maximum_burst_bytes);
}

#[test]
fn publication_snapshot_separates_every_stage_and_subchunk_outcome() {
    let started = Instant::now();
    let (mut stream, keys, initial) = stream_with_unsent_sub_chunks(6);
    acknowledge_request_sent(&mut stream, &initial, started);

    let decoded = world::DecodedSubChunk::decode(
        keys[0],
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../world/fixtures/uniform_non_air.bin"
        )),
        &RAW_IDS,
    );
    apply_sub_chunk_result(
        &mut stream,
        keys[0],
        super::PreparedSubChunkResult::Decoded(decoded),
    );
    apply_sub_chunk_result(&mut stream, keys[1], super::PreparedSubChunkResult::AllAir);
    apply_sub_chunk_result(
        &mut stream,
        keys[2],
        super::PreparedSubChunkResult::Unavailable(SubChunkUnavailable::Unknown(0xff)),
    );

    // Malformed content decodes leniently and counts as a success.
    apply_sub_chunk_result(
        &mut stream,
        keys[3],
        super::PreparedSubChunkResult::Decoded(world::DecodedSubChunk::decode(
            keys[3],
            &[0xff],
            &RAW_IDS,
        )),
    );

    stream
        .requests
        .requested
        .get_mut(&keys[4].chunk())
        .unwrap()
        .remove(&keys[4].y);
    apply_sub_chunk_result(&mut stream, keys[4], super::PreparedSubChunkResult::AllAir);

    for attempt in 1..=super::MAX_SUB_CHUNK_RETRIES {
        let deadline = started + super::SUB_CHUNK_RESPONSE_TIMEOUT * u32::from(attempt);
        stream.expire_sub_chunk_deadlines(deadline);
        let retry = stream
            .pop_next_request()
            .expect("timeout should queue retry");
        acknowledge_request_sent(&mut stream, &retry, deadline);
    }
    stream.expire_sub_chunk_deadlines(
        started
            + super::SUB_CHUNK_RESPONSE_TIMEOUT
                * u32::from(super::MAX_SUB_CHUNK_RETRIES.saturating_add(1)),
    );

    stream.apply_immediate(
        WorldEvent::PublisherUpdate(PublisherUpdateEvent {
            center: [0, 64, 0],
            radius_blocks: 16,
        }),
        None,
    );
    let publisher = stream
        .publisher
        .cohort
        .expect("publisher update commits a cohort");
    stream.publisher.required_columns = super::ViewCohort {
        publisher_geometry: None,
        ..publisher
    }
    .classifier_columns();

    let snapshot = stream.publication_snapshot(keys[0].chunk());
    assert_eq!(
        snapshot.session_generation,
        stream.authority().actor_session_id()
    );
    assert_eq!(snapshot.player_column, keys[0].chunk());
    assert_eq!(snapshot.publisher_radius_blocks, Some(16));
    assert_eq!(snapshot.publisher_radius_chunks, Some(1));
    assert_eq!(snapshot.publisher_epoch, 1);
    assert_eq!(snapshot.required_columns, 5);
    assert_eq!(snapshot.loaded_required_columns, 0);
    assert!(!snapshot.required_cohort_stable);
    assert_eq!(snapshot.outcomes.success, 2);
    assert_eq!(snapshot.outcomes.all_air, 1);
    assert_eq!(snapshot.outcomes.unavailable, 1);
    assert_eq!(snapshot.outcomes.malformed, 0);
    assert_eq!(snapshot.outcomes.stale, 1);
    assert_eq!(snapshot.outcomes.timed_out, 1);
    assert!(snapshot.stages.requests_sent <= snapshot.stages.requests_constructed);
    assert_eq!(snapshot.stages.subchunks_awaiting_response, 0);

    let other_dimension = stream.publication_snapshot(ChunkKey::new(1, keys[0].x, keys[0].z));
    assert_eq!(other_dimension.required_columns, 0);
    assert_ne!(
        other_dimension.required_cohort_hash,
        snapshot.required_cohort_hash
    );
}

#[test]
fn outbound_request_fifo_has_a_hard_admission_capacity() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    for index in 0..super::OUTBOUND_REQUEST_CAPACITY {
        let x = index as i32 % 17 - 8;
        let z = index as i32 / 17 - 8;
        stream
            .submit(
                index as u64 + 1,
                WorldEvent::LevelChunk(LevelChunkEvent {
                    dimension: 0,
                    x,
                    z,
                    mode: LevelChunkMode::LimitedRequests { highest: 1 },
                    payload: biome_payload(0, 1),
                }),
            )
            .unwrap();
        if (index + 1) % super::MAX_ADMITTED_HEAVY_EVENTS == 0 {
            complete_pending_decode_jobs(&mut stream);
        }
    }
    assert_eq!(
        stream.pending_request_count(),
        super::OUTBOUND_REQUEST_CAPACITY
    );

    // A full outbound FIFO defers request-creating terrain instead of failing it.
    let deferred = super::OUTBOUND_REQUEST_CAPACITY as u64 + 1;
    stream
        .submit(
            deferred,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: 0,
                x: 9,
                z: 9,
                mode: LevelChunkMode::LimitlessRequests,
                payload: biome_payload(0, 1),
            }),
        )
        .unwrap();
    let empty = ChunkKey::new(0, 9, 10);
    stream
        .submit(
            deferred + 1,
            request_level_chunk_event(
                empty.dimension,
                empty.x,
                empty.z,
                LevelChunkMode::LimitedRequests { highest: 0 },
                1,
            ),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(
        stream.order.deferred_count(),
        2,
        "later terrain keeps wire order"
    );
    assert_eq!(
        stream.pending_request_count(),
        super::OUTBOUND_REQUEST_CAPACITY
    );
    assert!(!stream.authority.terrain().is_chunk_loaded(empty));

    assert!(!stream.take_requests().is_empty());
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.order.deferred_count(), 0);
    assert!(stream.pending_request_count() <= super::OUTBOUND_REQUEST_CAPACITY);
    assert!(stream.residency.loaded_columns.contains(&empty));
    assert!(stream.authority.terrain().is_chunk_loaded(empty));
}

#[test]
fn request_mode_non_air_completion_marks_collision_residency() {
    let (mut stream, key) = stream_with_one_expected_sub_chunk();
    let decoded = world::DecodedSubChunk::decode(
        key,
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../world/fixtures/uniform_non_air.bin"
        )),
        &RAW_IDS,
    );

    apply_sub_chunk_result(
        &mut stream,
        key,
        super::PreparedSubChunkResult::Decoded(decoded),
    );

    assert!(stream.residency.loaded_columns.contains(&key.chunk()));
    assert!(stream.authority.terrain().is_chunk_loaded(key.chunk()));
    assert!(stream.authority.terrain().sub_chunk(key).is_some());
}

#[test]
fn request_mode_all_air_completion_marks_sparse_collision_residency() {
    let (mut stream, key) = stream_with_one_expected_sub_chunk();

    apply_sub_chunk_result(&mut stream, key, super::PreparedSubChunkResult::AllAir);

    assert!(stream.residency.loaded_columns.contains(&key.chunk()));
    assert!(stream.authority.terrain().is_chunk_loaded(key.chunk()));
    assert!(stream.authority.terrain().sub_chunk(key).is_none());
    stream.evict_column(key.chunk());
    assert!(!stream.authority.terrain().is_chunk_loaded(key.chunk()));
}

#[test]
fn successful_request_sub_chunk_is_collision_ready_before_column_completion() {
    let (mut stream, keys, _) = stream_with_unsent_sub_chunks(2);
    let chunk = keys[0].chunk();

    apply_sub_chunk_result(&mut stream, keys[0], super::PreparedSubChunkResult::AllAir);

    assert!(!stream.residency.loaded_columns.contains(&chunk));
    assert!(!stream.authority.terrain().is_chunk_loaded(chunk));
    assert!(stream.authority.terrain().is_sub_chunk_loaded(keys[0]));
    assert!(!stream.authority.terrain().is_sub_chunk_loaded(keys[1]));
}

#[test]
fn request_mode_collision_failure_latch_spans_column_and_resets_on_eviction() {
    let (mut stream, keys, _) = stream_with_unsent_sub_chunks(2);
    let chunk = keys[0].chunk();

    apply_sub_chunk_result(
        &mut stream,
        keys[0],
        super::PreparedSubChunkResult::Unavailable(SubChunkUnavailable::InvalidDimension),
    );
    assert!(stream.requests.collision_failures.contains(&chunk));
    apply_sub_chunk_result(&mut stream, keys[1], super::PreparedSubChunkResult::AllAir);
    assert!(!stream.residency.loaded_columns.contains(&chunk));
    assert!(!stream.authority.terrain().is_chunk_loaded(chunk));
    assert!(!stream.authority.terrain().is_sub_chunk_loaded(keys[0]));
    assert!(stream.authority.terrain().is_sub_chunk_loaded(keys[1]));

    stream.evict_column(chunk);
    stream
        .submit(
            2,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: chunk.dimension,
                x: chunk.x,
                z: chunk.z,
                mode: LevelChunkMode::LimitedRequests { highest: 2 },
                payload: biome_payload(0, 1),
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.take_requests().len(), 1);
    apply_sub_chunk_result(
        &mut stream,
        keys[0],
        super::PreparedSubChunkResult::Unavailable(SubChunkUnavailable::InvalidDimension),
    );
    assert!(stream.requests.collision_failures.contains(&chunk));
    stream.evict_column(chunk);
    assert!(!stream.requests.collision_failures.contains(&chunk));

    stream
        .submit(
            3,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: chunk.dimension,
                x: chunk.x,
                z: chunk.z,
                mode: LevelChunkMode::LimitedRequests { highest: 2 },
                payload: biome_payload(0, 1),
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.take_requests().len(), 1);
    for key in keys {
        apply_sub_chunk_result(&mut stream, key, super::PreparedSubChunkResult::AllAir);
    }
    assert!(stream.authority.terrain().is_chunk_loaded(chunk));
}

#[test]
fn omitted_sub_chunk_y_retries_at_deadline_then_completes_after_bound() {
    let started = Instant::now();
    let (mut stream, keys, initial) = stream_with_unsent_sub_chunks(1);
    let key = keys[0];
    let target = super::ViewCohort::from_publisher(0, [0, 64, 0], 16);
    stream.publisher.cohort = Some(target);
    stream.publisher.required_columns.insert(key.chunk());
    acknowledge_request_sent(&mut stream, &initial, started);

    for attempt in 1..=super::MAX_SUB_CHUNK_RETRIES {
        let deadline = started + super::SUB_CHUNK_RESPONSE_TIMEOUT * u32::from(attempt);
        stream.expire_sub_chunk_deadlines(deadline);
        let retry = stream
            .pop_next_request()
            .expect("an omitted Y should queue the exact bounded retry");
        assert_eq!(retry.chunk, key.chunk());
        assert_eq!(retry.base_sub_chunk_y, key.y);
        assert_eq!(retry.position_count(), 1);
        acknowledge_request_sent(&mut stream, &retry, deadline);
    }

    let terminal_deadline = started
        + super::SUB_CHUNK_RESPONSE_TIMEOUT
            * u32::from(super::MAX_SUB_CHUNK_RETRIES.saturating_add(1));
    stream.expire_sub_chunk_deadlines(terminal_deadline);

    assert!(!stream.residency.loaded_columns.contains(&key.chunk()));
    assert!(!stream.requests.requested.contains_key(&key.chunk()));
    // The unfilled slot lights as air while the column stays out of collision authority.
    assert!(stream.residency.resident.contains(&key));
    assert!(stream.residency.known_air.contains(&key));
    assert!(stream.requests.deadlines.is_empty());
    assert_eq!(stream.pending_request_count(), 0);
    let stats = stream.stats();
    assert_eq!(stats.awaiting_sub_chunk_responses, 0);
    assert_eq!(stats.sub_chunk_timeouts, 3);
    assert_eq!(stats.sub_chunk_retries_scheduled, 2);
    assert_eq!(stats.sub_chunk_retry_exhaustions, 1);
    let cohort = stream.cohort_status(target);
    assert_eq!(cohort.loaded_target, 0);
    assert_eq!(cohort.missing_target, 1);
    assert!(!cohort.target_is_complete());
    assert!(!cohort.is_exact());

    let errors_before = stream.stats().normalization_errors;
    apply_sub_chunk_result(&mut stream, key, super::PreparedSubChunkResult::AllAir);
    assert_eq!(stream.stats().normalization_errors, errors_before + 1);
    assert!(!stream.residency.loaded_columns.contains(&key.chunk()));
    assert!(stream.residency.known_air.contains(&key));
}

#[test]
fn response_deadline_begins_only_after_successful_send() {
    let started = Instant::now();
    let (mut stream, keys, initial) = stream_with_unsent_sub_chunks(1);
    let key = keys[0];
    assert!(
        stream.retry_request_front(initial).is_ok(),
        "a failed send must restore its unsent request"
    );

    stream.expire_sub_chunk_deadlines(started + Duration::from_secs(100));
    assert_eq!(stream.stats().awaiting_sub_chunk_responses, 0);
    assert_eq!(stream.stats().sub_chunk_timeouts, 0);
    assert!(stream.requests.requested.contains_key(&key.chunk()));

    let retry = stream.pop_next_request().unwrap();
    let sent_at = started + Duration::from_secs(100);
    acknowledge_request_sent(&mut stream, &retry, sent_at);
    assert_eq!(stream.stats().awaiting_sub_chunk_responses, 1);
    stream.expire_sub_chunk_deadlines(
        sent_at + super::SUB_CHUNK_RESPONSE_TIMEOUT - Duration::from_nanos(1),
    );
    assert_eq!(stream.stats().sub_chunk_timeouts, 0);
    stream.expire_sub_chunk_deadlines(sent_at + super::SUB_CHUNK_RESPONSE_TIMEOUT);
    assert_eq!(stream.stats().sub_chunk_timeouts, 1);
}

#[test]
fn transport_ack_after_reply_admission_cannot_rearm_expiry_during_decode() {
    let acknowledged_at = Instant::now();
    let (mut stream, keys, initial) = stream_with_unsent_sub_chunks(1);
    let key = keys[0];
    let receipt = record_request_transport(&mut stream, &initial);
    stream
        .submit(
            2,
            WorldEvent::SubChunks(SubChunkBatchEvent {
                dimension: key.dimension,
                entries: vec![SubChunkEntryEvent {
                    diagnostics: None,
                    position: [key.x, key.y, key.z],
                    result: SubChunkResult::AllAir,
                }],
            }),
        )
        .unwrap();
    assert_eq!(stream.decode.pending_decode.len(), 1);
    assert!(stream.requests.deadlines.is_empty());

    stream.acknowledge_sub_chunk_request_sent(&receipt, acknowledged_at);

    assert!(stream.requests.deadlines.is_empty());
    stream.expire_sub_chunk_deadlines(acknowledged_at + super::SUB_CHUNK_RESPONSE_TIMEOUT);
    assert_eq!(stream.stats().sub_chunk_timeouts, 0);
    assert_eq!(stream.outstanding_sub_chunk_count(), 1);
}

#[test]
fn explicit_transient_reply_disarms_old_deadline_and_preserves_retry_bound() {
    let started = Instant::now();
    let (mut stream, keys, initial) = stream_with_unsent_sub_chunks(1);
    let key = keys[0];
    acknowledge_request_sent(&mut stream, &initial, started);

    apply_sub_chunk_result(
        &mut stream,
        key,
        super::PreparedSubChunkResult::Unavailable(SubChunkUnavailable::ChunkNotFound),
    );
    assert!(stream.requests.deadlines.is_empty());
    assert_eq!(stream.stats().awaiting_sub_chunk_responses, 0);
    assert_eq!(stream.stats().sub_chunk_retries_scheduled, 1);
    stream.expire_sub_chunk_deadlines(started + super::SUB_CHUNK_RESPONSE_TIMEOUT);
    assert_eq!(stream.stats().sub_chunk_timeouts, 0);

    let first_retry = stream.pop_next_request().unwrap();
    let first_retry_sent_at = started + Duration::from_secs(1);
    acknowledge_request_sent(&mut stream, &first_retry, first_retry_sent_at);
    stream.expire_sub_chunk_deadlines(first_retry_sent_at + super::SUB_CHUNK_RESPONSE_TIMEOUT);
    let second_retry = stream.pop_next_request().unwrap();
    let second_retry_sent_at = first_retry_sent_at + super::SUB_CHUNK_RESPONSE_TIMEOUT;
    acknowledge_request_sent(&mut stream, &second_retry, second_retry_sent_at);
    stream.expire_sub_chunk_deadlines(second_retry_sent_at + super::SUB_CHUNK_RESPONSE_TIMEOUT);

    assert!(!stream.residency.loaded_columns.contains(&key.chunk()));
    assert!(stream.residency.known_air.contains(&key));
    let stats = stream.stats();
    assert_eq!(stats.sub_chunk_timeouts, 2);
    assert_eq!(stats.sub_chunk_retries_scheduled, 2);
    assert_eq!(stats.sub_chunk_retry_exhaustions, 1);
}

#[test]
fn explicit_transient_retry_preserves_older_deferred_fifo_when_outbound_reopens() {
    let started = Instant::now();
    let (mut stream, keys, initial) = stream_with_unsent_columns(2);
    for request in &initial {
        acknowledge_request_sent(&mut stream, request, started);
    }
    for sequence in 0..super::OUTBOUND_REQUEST_CAPACITY {
        stream.requests.queue.reserve(sequence as u64 + 10);
    }
    apply_sub_chunk_result(
        &mut stream,
        keys[0],
        super::PreparedSubChunkResult::Unavailable(SubChunkUnavailable::ChunkNotFound),
    );
    assert_eq!(
        stream
            .requests
            .deferred_retries
            .front()
            .map(|retry| retry.chunk),
        Some(keys[0].chunk())
    );
    for index in 1..super::DEFERRED_RETRY_CAPACITY {
        let chunk = ChunkKey::new(0, 100 + index as i32, 100);
        stream
            .requests
            .deferred_retries
            .push_back(super::PendingSubChunkRequest::new(chunk, -4, 1, 0).unwrap());
    }
    stream.requests.queue.cancel_reservation(10);
    let normalization_before = stream.stats().normalization_errors;

    apply_sub_chunk_result(
        &mut stream,
        keys[1],
        super::PreparedSubChunkResult::Unavailable(SubChunkUnavailable::PlayerNotFound),
    );

    let outbound_retry = stream
        .requests
        .queue
        .ready_requests()
        .map(|request| request.chunk)
        .next();
    assert_eq!(outbound_retry, Some(keys[0].chunk()));
    assert_eq!(
        stream
            .requests
            .deferred_retries
            .back()
            .map(|retry| retry.chunk),
        Some(keys[1].chunk())
    );
    assert_eq!(
        stream.requests.deferred_retries.len(),
        super::DEFERRED_RETRY_CAPACITY
    );
    assert_eq!(stream.outstanding_sub_chunk_count(), 2);
    assert_eq!(stream.stats().sub_chunk_retries_scheduled, 2);
    assert_eq!(stream.stats().normalization_errors, normalization_before);
    assert!(!stream.residency.loaded_columns.contains(&keys[0].chunk()));
}

#[test]
fn late_success_cancels_queued_timeout_retry() {
    let started = Instant::now();
    let (mut stream, keys, initial) = stream_with_unsent_columns(2);
    for request in &initial {
        acknowledge_request_sent(&mut stream, request, started);
    }
    for sequence in 0..super::OUTBOUND_REQUEST_CAPACITY - 1 {
        stream.requests.queue.reserve(sequence as u64 + 10);
    }
    stream.expire_sub_chunk_deadlines(started + super::SUB_CHUNK_RESPONSE_TIMEOUT);
    assert_eq!(stream.pending_request_count(), 1);
    assert_eq!(stream.requests.deferred_retries.len(), 1);

    for key in &keys {
        apply_sub_chunk_result(&mut stream, *key, super::PreparedSubChunkResult::AllAir);
    }

    assert!(
        keys.iter()
            .all(|key| stream.residency.loaded_columns.contains(&key.chunk()))
    );
    assert!(
        keys.iter()
            .all(|key| stream.residency.known_air.contains(key))
    );
    assert_eq!(stream.pending_request_count(), 0);
    assert!(stream.requests.deferred_retries.is_empty());
    assert!(stream.requests.deadlines.is_empty());
    let stats = stream.stats();
    assert_eq!(stats.sub_chunk_timeouts, 2);
    assert_eq!(stats.sub_chunk_retries_scheduled, 2);
    assert_eq!(stats.sub_chunk_retry_exhaustions, 0);
}

#[test]
fn eviction_purges_deadlines_retries_and_late_reply_state() {
    let started = Instant::now();
    let (mut stream, keys, initial) = stream_with_unsent_sub_chunks(3);
    acknowledge_request_sent(&mut stream, &initial, started);
    // A spent poll expires one height at a time, leaving one retry armed, one queued.
    stream.budget.poll_deadline = Some(started);
    stream.expire_sub_chunk_deadlines(started + super::SUB_CHUNK_RESPONSE_TIMEOUT);
    assert_eq!(stream.pending_request_count(), 1);
    let armed_retry = stream.pop_next_request().unwrap();
    acknowledge_request_sent(
        &mut stream,
        &armed_retry,
        started + super::SUB_CHUNK_RESPONSE_TIMEOUT,
    );
    stream.expire_sub_chunk_deadlines(started + super::SUB_CHUNK_RESPONSE_TIMEOUT);
    let demand = stream.requests.demand(keys[2]).unwrap();
    stream.requests.deferred_retries.push_back(
        super::PendingSubChunkRequest::new(keys[2].chunk(), keys[2].y, 1, demand).unwrap(),
    );
    assert!(!stream.requests.deadlines.is_empty());
    assert_eq!(stream.pending_request_count(), 1);
    assert_eq!(stream.requests.deferred_retries.len(), 1);

    let chunk = keys[0].chunk();
    stream.evict_column(chunk);

    assert!(!stream.requests.requested.contains_key(&chunk));
    assert!(stream.requests.deadlines.is_empty());
    assert_eq!(stream.pending_request_count(), 0);
    assert!(stream.requests.deferred_retries.is_empty());
    assert_eq!(stream.stats().awaiting_sub_chunk_responses, 0);

    let errors_before = stream.stats().normalization_errors;
    apply_sub_chunk_result(&mut stream, keys[0], super::PreparedSubChunkResult::AllAir);
    assert_eq!(stream.stats().normalization_errors, errors_before + 1);
    assert!(!stream.residency.loaded_columns.contains(&chunk));
    assert!(!stream.residency.resident.contains(&keys[0]));
    assert!(!stream.residency.known_air.contains(&keys[0]));
}

#[test]
fn expired_deadlines_obey_capacity_without_loss_or_overflow() {
    let started = Instant::now();
    let (mut stream, keys, initial) = stream_with_unsent_columns(3);
    for request in &initial {
        acknowledge_request_sent(&mut stream, request, started);
    }
    for sequence in 0..super::OUTBOUND_REQUEST_CAPACITY {
        stream.requests.queue.reserve(sequence as u64 + 10);
    }
    apply_sub_chunk_result(
        &mut stream,
        keys[0],
        super::PreparedSubChunkResult::Unavailable(SubChunkUnavailable::ChunkNotFound),
    );
    assert_eq!(
        stream
            .requests
            .deferred_retries
            .front()
            .map(|retry| retry.chunk),
        Some(keys[0].chunk())
    );
    for index in 1..super::DEFERRED_RETRY_CAPACITY {
        let chunk = ChunkKey::new(0, 100 + index as i32, 100);
        stream
            .requests
            .deferred_retries
            .push_back(super::PendingSubChunkRequest::new(chunk, -4, 1, 0).unwrap());
    }
    let normalization_before = stream.stats().normalization_errors;
    let deadline = started + super::SUB_CHUNK_RESPONSE_TIMEOUT;

    stream.expire_sub_chunk_deadlines(deadline);
    assert_eq!(stream.requests.deadlines.len(), 2);
    assert_eq!(stream.stats().sub_chunk_timeouts, 0);
    assert_eq!(stream.stats().sub_chunk_retries_scheduled, 1);
    assert_eq!(stream.stats().normalization_errors, normalization_before);

    stream.requests.queue.cancel_reservation(10);
    stream.expire_sub_chunk_deadlines(deadline);

    assert_eq!(
        stream.requests.queue.len(),
        super::OUTBOUND_REQUEST_CAPACITY
    );
    let outbound_retry = stream
        .requests
        .queue
        .ready_requests()
        .map(|request| request.chunk)
        .next();
    assert_eq!(outbound_retry, Some(keys[0].chunk()));
    assert_eq!(
        stream.requests.deferred_retries.len(),
        super::DEFERRED_RETRY_CAPACITY
    );
    assert_eq!(
        stream
            .requests
            .deferred_retries
            .back()
            .map(|retry| retry.chunk),
        Some(keys[1].chunk())
    );
    assert_eq!(stream.requests.deadlines.len(), 1);
    assert!(stream.requests.deadlines.contains(&(deadline, keys[2])));
    assert_eq!(stream.outstanding_sub_chunk_count(), 3);
    assert_eq!(stream.stats().sub_chunk_timeouts, 1);
    assert_eq!(stream.stats().sub_chunk_retries_scheduled, 2);
    assert_eq!(stream.stats().normalization_errors, normalization_before);
}

#[test]
fn timeout_progress_stats_are_exact_and_deterministic() {
    let started = Instant::now();
    let (mut stream, keys, initial) = stream_with_unsent_sub_chunks(2);
    acknowledge_request_sent(&mut stream, &initial, started);
    assert_eq!(stream.stats().awaiting_sub_chunk_responses, 2);

    let first_deadline = started + super::SUB_CHUNK_RESPONSE_TIMEOUT;
    stream.expire_sub_chunk_deadlines(first_deadline);
    let stats = stream.stats();
    assert_eq!(stats.awaiting_sub_chunk_responses, 0);
    assert_eq!(stats.sub_chunk_timeouts, 2);
    assert_eq!(stats.sub_chunk_retries_scheduled, 2);
    assert_eq!(stats.sub_chunk_retry_exhaustions, 0);

    let retry = stream.pop_next_request().unwrap();
    assert_eq!(retry.keys().collect::<Vec<_>>(), keys);
    assert!(stream.pop_next_request().is_none());
    acknowledge_request_sent(&mut stream, &retry, first_deadline);
    assert_eq!(stream.stats().awaiting_sub_chunk_responses, 2);
    apply_sub_chunk_result(&mut stream, keys[0], super::PreparedSubChunkResult::AllAir);
    assert_eq!(stream.stats().awaiting_sub_chunk_responses, 1);

    let second_deadline = first_deadline + super::SUB_CHUNK_RESPONSE_TIMEOUT;
    stream.expire_sub_chunk_deadlines(second_deadline);
    let final_retry = stream.pop_next_request().unwrap();
    acknowledge_request_sent(&mut stream, &final_retry, second_deadline);
    let third_deadline = second_deadline + super::SUB_CHUNK_RESPONSE_TIMEOUT;
    stream.expire_sub_chunk_deadlines(third_deadline);

    let stats = stream.stats();
    assert_eq!(stats.awaiting_sub_chunk_responses, 0);
    assert_eq!(stats.sub_chunk_timeouts, 4);
    assert_eq!(stats.sub_chunk_retries_scheduled, 3);
    assert_eq!(stats.sub_chunk_retry_exhaustions, 1);
    assert_eq!(stream.outstanding_sub_chunk_count(), 0);
}

#[test]
fn unavailable_value_is_preserved_and_y_out_of_bounds_leaves_empty_slot_as_air() {
    let prepared = client_world::ingestion::prepare_sub_chunks(
        SubChunkBatchEvent {
            dimension: 0,
            entries: vec![SubChunkEntryEvent {
                diagnostics: None,
                position: [0, -4, 0],
                result: SubChunkResult::Unavailable(SubChunkUnavailable::ChunkNotFound),
            }],
        },
        &test_decode_ids(),
    );
    assert!(matches!(
        prepared[0].result,
        super::PreparedSubChunkResult::Unavailable(SubChunkUnavailable::ChunkNotFound)
    ));

    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let chunk = ChunkKey::new(0, 0, 0);
    let (empty, stored) = (
        SubChunkKey::from_chunk(chunk, -3),
        SubChunkKey::from_chunk(chunk, -2),
    );
    stream.requests.requested.insert(
        chunk,
        BTreeMap::from([
            (-4, Default::default()),
            (-3, Default::default()),
            (-2, Default::default()),
        ]),
    );
    stream
        .authority
        .commit_sub_chunk(stored, uniform_sub_chunk(1))
        .unwrap();
    let before = stream.authority.terrain().sub_chunk(stored).unwrap();
    apply_sub_chunk_result(
        &mut stream,
        SubChunkKey::from_chunk(chunk, -4),
        super::PreparedSubChunkResult::AllAir,
    );
    for key in [empty, stored] {
        apply_sub_chunk_result(
            &mut stream,
            key,
            super::PreparedSubChunkResult::Unavailable(SubChunkUnavailable::YIndexOutOfBounds),
        );
    }

    assert!(!stream.requests.requested.contains_key(&chunk));
    assert!(stream.residency.loaded_columns.contains(&chunk));
    assert!(stream.authority.terrain().sub_chunk(empty).is_none());
    assert!(stream.residency.known_air.contains(&empty));
    assert!(Arc::ptr_eq(
        &before,
        &stream.authority.terrain().sub_chunk(stored).unwrap()
    ));
    assert!(!stream.residency.known_air.contains(&stored));
}

#[test]
fn transient_unavailable_results_retry_boundedly_then_complete_without_wedging() {
    for unavailable in [
        SubChunkUnavailable::ChunkNotFound,
        SubChunkUnavailable::PlayerNotFound,
    ] {
        let (mut stream, key) = stream_with_one_expected_sub_chunk();
        for attempt in 0..=super::MAX_SUB_CHUNK_RETRIES {
            apply_sub_chunk_result(
                &mut stream,
                key,
                super::PreparedSubChunkResult::Unavailable(unavailable),
            );
            if attempt < super::MAX_SUB_CHUNK_RETRIES {
                assert_eq!(stream.pending_request_count(), 1);
                assert!(stream.requests.requested.contains_key(&key.chunk()));
                stream.take_requests();
            }
        }
        assert!(!stream.requests.requested.contains_key(&key.chunk()));
        assert!(!stream.residency.loaded_columns.contains(&key.chunk()));
        assert!(!stream.authority.terrain().is_chunk_loaded(key.chunk()));
        assert!(stream.requests.collision_failures.contains(&key.chunk()));
        assert_eq!(stream.pending_request_count(), 0);
    }
}

#[test]
fn malformed_payload_completes_without_retry_and_invalid_dimension_is_terminal_normalization() {
    let (mut stream, key) = stream_with_one_expected_sub_chunk();
    apply_sub_chunk_result(
        &mut stream,
        key,
        super::PreparedSubChunkResult::Decoded(world::DecodedSubChunk::decode(
            key,
            &[8, 3, 0xff],
            &RAW_IDS,
        )),
    );
    assert!(stream.take_requests().is_empty());
    assert!(stream.residency.loaded_columns.contains(&key.chunk()));
    assert!(!stream.requests.requested.contains_key(&key.chunk()));

    let (mut stream, key) = stream_with_one_expected_sub_chunk();
    apply_sub_chunk_result(
        &mut stream,
        key,
        super::PreparedSubChunkResult::Unavailable(SubChunkUnavailable::InvalidDimension),
    );
    assert_eq!(stream.stats().normalization_errors, 1);
    assert!(!stream.residency.loaded_columns.contains(&key.chunk()));
    assert!(!stream.authority.terrain().is_chunk_loaded(key.chunk()));
    assert!(!stream.requests.requested.contains_key(&key.chunk()));
}

#[test]
fn terminal_unavailable_results_leave_request_columns_missing() {
    for unavailable in [
        SubChunkUnavailable::InvalidDimension,
        SubChunkUnavailable::Undefined,
        SubChunkUnavailable::Unknown(0xff),
    ] {
        let (mut stream, key) = stream_with_one_expected_sub_chunk();
        let target = super::ViewCohort::from_publisher(0, [0, 64, 0], 16);
        stream.publisher.cohort = Some(target);
        stream.publisher.required_columns.insert(key.chunk());

        apply_sub_chunk_result(
            &mut stream,
            key,
            super::PreparedSubChunkResult::Unavailable(unavailable),
        );

        assert!(!stream.requests.requested.contains_key(&key.chunk()));
        assert!(!stream.residency.loaded_columns.contains(&key.chunk()));
        assert!(!stream.authority.terrain().is_chunk_loaded(key.chunk()));
        assert_eq!(stream.pending_request_count(), 0);
        let cohort = stream.cohort_status(target);
        assert_eq!(cohort.missing_target, 1);
        assert!(!cohort.target_is_complete());
    }
}

#[test]
fn decoded_and_all_air_sections_complete_an_authoritative_request_column() {
    let (mut stream, keys, _) = stream_with_unsent_sub_chunks(2);
    let decoded = world::DecodedSubChunk::decode(
        keys[0],
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../world/fixtures/uniform_non_air.bin"
        )),
        &RAW_IDS,
    );

    apply_sub_chunk_result(
        &mut stream,
        keys[0],
        super::PreparedSubChunkResult::Decoded(decoded),
    );
    apply_sub_chunk_result(&mut stream, keys[1], super::PreparedSubChunkResult::AllAir);

    assert!(stream.residency.loaded_columns.contains(&keys[0].chunk()));
    assert!(stream.authority.terrain().is_chunk_loaded(keys[0].chunk()));
    assert!(
        !stream
            .requests
            .collision_failures
            .contains(&keys[0].chunk())
    );
}

#[test]
fn request_mode_evicts_the_old_column_and_invalidates_its_neighbours() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let key = SubChunkKey::new(0, 3, -4, -2);
    let decoded = DecodedLevelChunk::decode(
        -4,
        1,
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../world/fixtures/uniform_non_air.bin"
        )),
        &RAW_IDS,
    );
    stream
        .authority
        .commit_level_chunk(key.chunk(), decoded)
        .unwrap();
    stream.residency.resident.insert(key);
    stream.mark_changed(key, Instant::now());
    assert_eq!(stream.dispatch_light_jobs([0.0; 3], 1), 1);
    let completion = stream
        .lighting
        .rx
        .recv_timeout(Duration::from_secs(2))
        .expect("eviction setup light completion");
    stream.accept_light_completion(completion);
    assert!(stream.light_is_current(key));
    stream.mesh.mesh_jobs.pending.clear();
    stream.mesh.revisions.entries.clear();

    stream
        .submit(
            1,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: 0,
                x: key.x,
                z: key.z,
                mode: LevelChunkMode::LimitedRequests { highest: 1 },
                payload: biome_payload(0, 1),
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);

    assert!(stream.authority.terrain().sub_chunk(key).is_none());
    assert!(!stream.residency.resident.contains(&key));
    assert_eq!(stream.take_requests().len(), 1);
    let actual = stream
        .mesh
        .mesh_jobs
        .pending
        .keys()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    let evicted_dependents = key
        .mesh_neighbourhood_dependents()
        .filter(|candidate| *candidate == key || stream.residency.resident.contains(candidate))
        .collect::<std::collections::BTreeSet<_>>();
    assert!(evicted_dependents.is_subset(&actual));
    for y in -3..=19 {
        let air = SubChunkKey::new(0, key.x, y, key.z);
        assert!(stream.residency.known_air.contains(&air));
        assert!(stream.lighting.jobs.pending.contains_key(&air));
    }
}

#[test]
fn changed_sub_chunk_dirties_center_and_six_face_neighbours_once() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let key = SubChunkKey::new(0, 4, -2, 9);
    stream.residency.resident.extend(key.mesh_dependents());

    stream.mark_changed(key, Instant::now());
    let expected = key
        .mesh_dependents()
        .collect::<std::collections::BTreeSet<_>>();
    let actual = stream
        .mesh
        .mesh_jobs
        .pending
        .keys()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();

    assert_eq!(actual, expected);
    assert_eq!(stream.mesh.mesh_jobs.pending.len(), 7);
}
