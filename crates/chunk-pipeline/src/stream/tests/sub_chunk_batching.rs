use super::*;
use render_api::sub_chunk_requests::SUB_CHUNK_REQUEST_DISPATCH_LIMIT;

/// Creates a request owner without worker or transport activity.
fn request_stream() -> WorldStream {
    WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    })
}

/// Reads the same immutable positions that the packet encoder consumes.
fn positions(batch: &SubChunkRequestBatch) -> Vec<[i32; 3]> {
    batch
        .receipt
        .members
        .iter()
        .map(|member| member.position)
        .collect()
}

/// Checks prepared membership through the real packet encoder and decoder.
fn assert_encoded_positions(batch: &SubChunkRequestBatch, expected: &[[i32; 3]]) {
    assert_eq!(positions(batch), expected);
    let packet = protocol::request_sub_chunks(
        batch.receipt.dimension,
        batch.center,
        batch.receipt.members.iter().map(|member| member.position),
    )
    .unwrap();
    let expected_packet = protocol::request_sub_chunks(
        batch.receipt.dimension,
        batch.center,
        expected.iter().copied(),
    )
    .unwrap();
    let decoded = protocol::decode_batch(protocol::encode(&packet).unwrap()).unwrap();
    assert_eq!(decoded, [expected_packet]);
}

#[test]
fn distant_current_dimension_demands_survive_packet_offset_limits() {
    let mut stream = request_stream();
    let chunk = ChunkKey::new(0, 255, -255);
    stream.enqueue_request(chunk, -4, 2, None);

    let batch = stream
        .prepare_sub_chunk_request([0; 3], 1)
        .expect("current terrain demand must remain dispatchable");

    assert_encoded_positions(&batch, &[[255, -4, -255], [255, -3, -255]]);
    assert_eq!(batch.center, [255, -4, -255]);
    assert_eq!(stream.outstanding_sub_chunk_count(), 2);
    assert!(stream.requests.collision_failures.is_empty());
    assert!(stream.requests.unencodable.is_empty());
}

#[test]
fn recentering_encodes_integer_boundaries_without_wrapping_positions() {
    for position in [[i32::MIN; 3], [i32::MAX; 3], [-128; 3], [128; 3]] {
        let mut stream = request_stream();
        stream.enqueue_request(
            ChunkKey::new(0, position[0], position[2]),
            position[1],
            1,
            None,
        );
        let batch = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
        assert_encoded_positions(&batch, &[position]);
        assert_eq!(stream.outstanding_sub_chunk_count(), 1);
        assert!(stream.requests.collision_failures.is_empty());
    }
}

#[test]
fn split_packet_rollback_preserves_demands_after_the_preferred_center_moves() {
    let mut stream = request_stream();
    for x in [-255, 255, 254] {
        stream.enqueue_request(ChunkKey::new(0, x, 0), -4, 1, None);
    }
    let demands: Vec<_> = [-255, 255, 254]
        .map(|x| stream.requests.requested[&ChunkKey::new(0, x, 0)][&-4].demand)
        .into_iter()
        .collect();
    let unsent = stream.prepare_sub_chunk_request([0; 3], 3).unwrap();
    assert_encoded_positions(&unsent, &[[-255, -4, 0]]);
    let unsent_receipt = unsent.receipt.clone();
    assert_eq!(stream.pending_request_count(), 2);
    stream.retry_sub_chunk_request_front(unsent).unwrap();
    assert_eq!(stream.pending_request_count(), 3);
    assert!(stream.requests.transport.is_empty());
    assert!(stream.requests.deadlines.is_empty());

    let first = stream.prepare_sub_chunk_request([255, 0, 0], 3).unwrap();
    assert_encoded_positions(&first, &[[-255, -4, 0]]);
    assert_eq!(first.receipt.members[0].demand, demands[0]);
    stream.record_sub_chunk_request_transport_pending(&first, 0);
    let now = Instant::now();
    stream.acknowledge_sub_chunk_request_sent(&unsent_receipt, now);
    assert!(stream.requests.deadlines.is_empty());
    stream.acknowledge_sub_chunk_request_sent(&first.receipt, now);
    assert_eq!(stream.requests.deadlines.len(), 1);

    let second = stream.prepare_sub_chunk_request([-255, 0, 0], 3).unwrap();
    assert_encoded_positions(&second, &[[255, -4, 0], [254, -4, 0]]);
    assert_eq!(
        second
            .receipt
            .members
            .iter()
            .map(|member| member.demand)
            .collect::<Vec<_>>(),
        demands[1..]
    );
    stream.record_sub_chunk_request_transport_pending(&second, 0);
    stream.acknowledge_sub_chunk_request_sent(&second.receipt, now);
    assert_eq!(stream.requests.deadlines.len(), 3);
    assert_eq!(stream.pending_request_count(), 0);
    assert_eq!(stream.outstanding_sub_chunk_count(), 3);
}

#[test]
fn splitting_a_full_queue_leaves_capacity_for_the_unsent_packet() {
    let mut stream = request_stream();
    for x in 0..OUTBOUND_REQUEST_CAPACITY as i32 {
        stream.enqueue_request(
            ChunkKey::new(0, x * 255, 0),
            0,
            MAX_SUB_CHUNK_COLUMN_HEIGHT,
            None,
        );
    }
    let batch = stream
        .prepare_sub_chunk_request([0; 3], usize::MAX)
        .unwrap();
    assert_eq!(batch.receipt.members.len(), MAX_SUB_CHUNK_COLUMN_HEIGHT);
    assert_eq!(
        stream.pending_request_work_count(),
        OUTBOUND_REQUEST_CAPACITY - 1
    );
    stream.retry_sub_chunk_request_front(batch).unwrap();
    assert_eq!(
        stream.pending_request_work_count(),
        OUTBOUND_REQUEST_CAPACITY
    );
    assert_eq!(
        stream.outstanding_sub_chunk_count(),
        OUTBOUND_REQUEST_CAPACITY * MAX_SUB_CHUNK_COLUMN_HEIGHT
    );
    assert!(stream.requests.deadlines.is_empty());
}

#[test]
fn grouped_sparse_members_keep_column_order_and_stop_before_reservation() {
    let mut stream = request_stream();
    let first = ChunkKey::new(0, 8, -2);
    stream.enqueue_request(first, -4, 3, None);
    stream.complete_requested_sub_chunk(SubChunkKey::from_chunk(first, -3), true);
    stream.enqueue_request(ChunkKey::new(0, 0, 1), -2, 1, None);
    stream.requests.queue.reserve(99);
    stream.enqueue_request(ChunkKey::new(0, 1, 1), -1, 1, None);

    let batch = stream.prepare_sub_chunk_request([2, 0, -1], 8).unwrap();
    assert_eq!(positions(&batch), [[8, -4, -2], [8, -2, -2], [0, -2, 1]]);
    assert!(stream.prepare_sub_chunk_request([2, 0, -1], 8).is_none());
    stream.record_sub_chunk_request_transport_pending(&batch, 0);
    assert_eq!(stream.requests.transport.len(), 1);
    assert!(stream.requests.deadlines.is_empty());
    let sent_at = Instant::now();
    stream.acknowledge_sub_chunk_request_sent(&batch.receipt, sent_at);
    assert_eq!(stream.requests.deadlines.len(), 3);
    assert!(!stream.requests.deadlines.iter().any(|(_, key)| key.y == -3));
    stream.acknowledge_sub_chunk_request_sent(&batch.receipt, sent_at + Duration::from_secs(1));
    assert_eq!(stream.stats.publication_stages.requests_sent, 1);
    assert!(
        stream
            .requests
            .deadlines
            .iter()
            .all(|(deadline, _)| *deadline == sent_at + SUB_CHUNK_RESPONSE_TIMEOUT)
    );
}

#[test]
fn work_budget_counts_intents_and_restoration_cannot_be_displaced_by_deferred_work() {
    let mut stream = request_stream();
    for x in 0..OUTBOUND_REQUEST_CAPACITY as i32 {
        stream.enqueue_request(ChunkKey::new(0, x, 0), -4, 2, None);
    }
    let deferred = PendingSubChunkRequest::new(ChunkKey::new(0, 90, 0), -4, 1, 999).unwrap();
    stream.requests.deferred_recovery.push_back(deferred);
    assert!(stream.prepare_sub_chunk_request([0; 3], 0).is_none());
    assert_eq!(stream.pending_request_count(), OUTBOUND_REQUEST_CAPACITY);
    let batch = stream.prepare_sub_chunk_request([0; 3], 3).unwrap();
    assert_eq!(positions(&batch).len(), 6);
    assert_eq!(
        stream.pending_request_count(),
        OUTBOUND_REQUEST_CAPACITY - 3
    );
    stream.retry_sub_chunk_request_front(batch).unwrap();
    let retried = stream.prepare_sub_chunk_request([1, 0, 1], 3).unwrap();
    assert_eq!(
        positions(&retried),
        [
            [0, -4, 0],
            [0, -3, 0],
            [1, -4, 0],
            [1, -3, 0],
            [2, -4, 0],
            [2, -3, 0]
        ]
    );
}

/// Expands columns into the ascending positions their first requests must encode.
fn column_positions(xs: std::ops::Range<i32>, heights: std::ops::Range<i32>) -> Vec<[i32; 3]> {
    xs.flat_map(|x| heights.clone().map(move |y| [x, y, 0]))
        .collect()
}

/// Admits and confirms one packet, arming its members' deadlines.
fn send(stream: &mut WorldStream, batch: &SubChunkRequestBatch, sent_at: Instant) {
    stream.record_sub_chunk_request_transport_pending(batch, 0);
    stream.acknowledge_sub_chunk_request_sent(&batch.receipt, sent_at);
}

/// Applies a transient refusal to one position.
fn refuse(stream: &mut WorldStream, key: SubChunkKey) {
    apply_sub_chunk_result(
        stream,
        key,
        PreparedSubChunkResult::Unavailable(SubChunkUnavailable::ChunkNotFound),
    );
}

#[test]
fn maximum_intent_budget_drains_in_bounded_packets_without_loss() {
    let mut stream = request_stream();
    let columns = OUTBOUND_REQUEST_CAPACITY as i32;
    for x in 0..columns {
        stream.enqueue_request(ChunkKey::new(0, x, 0), 0, MAX_SUB_CHUNK_COLUMN_HEIGHT, None);
    }
    let mut sent = Vec::new();
    while let Some(batch) = stream.prepare_sub_chunk_request([0; 3], usize::MAX) {
        assert_eq!(
            batch.receipt.members.len(),
            SUB_CHUNK_REQUEST_DISPATCH_LIMIT
        );
        stream.record_sub_chunk_request_transport_pending(&batch, 0);
        sent.extend(positions(&batch));
    }
    assert_eq!(
        sent,
        column_positions(0..columns, 0..MAX_SUB_CHUNK_COLUMN_HEIGHT as i32)
    );
    assert_eq!(stream.pending_request_count(), 0);
}

/// Sixteen tall columns once shared a packet common servers disconnect for.
#[test]
fn tall_columns_split_at_the_dispatch_limit_and_keep_their_queue_place() {
    let mut stream = request_stream();
    let height = MAX_SUB_CHUNK_COLUMN_HEIGHT as i32;
    for x in 0..16 {
        stream.enqueue_request(ChunkKey::new(0, x, 0), 0, MAX_SUB_CHUNK_COLUMN_HEIGHT, None);
    }

    let first = stream.prepare_sub_chunk_request([0; 3], 16).unwrap();
    assert_encoded_positions(&first, &column_positions(0..8, 0..height));
    stream.record_sub_chunk_request_transport_pending(&first, 0);
    assert_eq!(stream.pending_request_count(), 8);

    let second = stream.prepare_sub_chunk_request([0; 3], 16).unwrap();
    assert_encoded_positions(&second, &column_positions(8..16, 0..height));
    assert_eq!(stream.pending_request_count(), 0);
}

#[test]
fn overworld_burst_fills_whole_columns_and_restores_a_rejected_packet() {
    let mut stream = request_stream();
    let columns = OUTBOUND_REQUEST_CAPACITY as i32;
    for x in 0..columns {
        stream.enqueue_request(ChunkKey::new(0, x, 0), -4, 24, None);
    }
    let fitting = (SUB_CHUNK_REQUEST_DISPATCH_LIMIT / 24) as i32;

    let rejected = stream
        .prepare_sub_chunk_request([0; 3], usize::MAX)
        .unwrap();
    assert_eq!(positions(&rejected), column_positions(0..fitting, -4..20));
    stream.retry_sub_chunk_request_front(rejected).unwrap();
    assert_eq!(stream.pending_request_count(), OUTBOUND_REQUEST_CAPACITY);
    assert!(stream.requests.deadlines.is_empty());

    for expected in [0..fitting, fitting..columns] {
        let batch = stream
            .prepare_sub_chunk_request([0; 3], usize::MAX)
            .unwrap();
        assert_eq!(positions(&batch), column_positions(expected, -4..20));
        stream.record_sub_chunk_request_transport_pending(&batch, 0);
    }
    assert_eq!(stream.pending_request_count(), 0);
}

/// The headless client must send these exact bytes for the same columns and centre.
#[test]
fn ready_columns_encode_the_packets_shared_with_the_headless_client() {
    let mut stream = request_stream();
    for [x, z] in [[1, 0], [0, 0], [-1, 2], [0, -1], [300, 0]] {
        stream.enqueue_request(ChunkKey::new(0, x, z), -4, 24, None);
    }
    let mut encoded = Vec::new();
    for columns in [4, 1] {
        let batch = stream.prepare_sub_chunk_request([0; 3], 16).unwrap();
        assert_eq!(batch.receipt.members.len(), columns * 24);
        stream.record_sub_chunk_request_transport_pending(&batch, 0);
        let packet = protocol::request_sub_chunks(
            batch.receipt.dimension,
            batch.center,
            batch.receipt.members.iter().map(|member| member.position),
        )
        .unwrap();
        encoded.extend_from_slice(&protocol::encode(&packet).unwrap());
    }
    assert_eq!(
        encoded,
        include_bytes!("../../../../client-world/fixtures/sub_chunk_requests.bin")
    );
}

/// Refused heights once took a queue slot each, so most of a grouped reply was abandoned.
#[test]
fn a_refused_grouped_reply_queues_one_retry_per_column() {
    let mut stream = request_stream();
    for x in 0..16 {
        stream.enqueue_request(ChunkKey::new(0, x, 0), -4, 24, None);
    }
    let batch = stream.prepare_sub_chunk_request([0; 3], 16).unwrap();
    send(&mut stream, &batch, Instant::now());
    let requested = positions(&batch);
    assert_eq!(requested.len(), 16 * 24);

    for &[x, y, z] in &requested {
        refuse(&mut stream, SubChunkKey::new(0, x, y, z));
    }

    assert_eq!(stream.pending_request_count(), 16);
    assert_eq!(stream.stats().pending_retry_requests, 16);
    assert!(stream.requests.deferred_retries.is_empty());
    assert!(stream.requests.recoveries.is_empty());
    assert!(stream.requests.collision_failures.is_empty());
    assert!(stream.residency.known_air.is_empty());
    assert_eq!(stream.outstanding_sub_chunk_count(), requested.len());
    let stats = stream.stats();
    assert_eq!(stats.sub_chunk_retries_scheduled, requested.len() as u64);
    assert_eq!(stats.sub_chunk_retry_exhaustions, 0);
    assert_eq!(
        stats.normalization_reasons.deferred_retry_capacity_failures,
        0
    );
    let retry = stream.prepare_sub_chunk_request([0; 3], 16).unwrap();
    assert_encoded_positions(&retry, &requested);
}

/// A full outbound queue defers one entry per refused column, not one per height.
#[test]
fn deferred_retries_share_their_column_entry() {
    let mut stream = request_stream();
    let chunk = ChunkKey::new(0, 0, 0);
    stream.enqueue_request(chunk, -4, 24, None);
    let batch = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    send(&mut stream, &batch, Instant::now());
    for sequence in 0..OUTBOUND_REQUEST_CAPACITY as u64 {
        stream.requests.queue.reserve(sequence);
    }
    for y in (-4..20).rev() {
        refuse(&mut stream, SubChunkKey::from_chunk(chunk, y));
    }
    assert_eq!(stream.requests.deferred_retries.len(), 1);
    assert!(stream.requests.recoveries.is_empty());

    for sequence in 0..OUTBOUND_REQUEST_CAPACITY as u64 {
        stream.requests.queue.cancel_reservation(sequence);
    }
    stream.pump_deferred_retries();
    let retry = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    assert_eq!(positions(&retry), positions(&batch));
}

#[test]
fn sparse_refusals_retry_only_the_missing_heights_in_ascending_order() {
    let mut stream = request_stream();
    let chunk = ChunkKey::new(0, 0, 0);
    stream.enqueue_request(chunk, -4, 24, None);
    let batch = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    send(&mut stream, &batch, Instant::now());

    let refused = [7, -4, 19, 3];
    for y in refused {
        refuse(&mut stream, SubChunkKey::from_chunk(chunk, y));
    }
    for y in (-4..20).filter(|y| !refused.contains(y)) {
        apply_sub_chunk_result(
            &mut stream,
            SubChunkKey::from_chunk(chunk, y),
            PreparedSubChunkResult::AllAir,
        );
    }

    let retry = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    assert_encoded_positions(&retry, &[-4, 3, 7, 19].map(|y| [0, y, 0]));
    assert_eq!(stream.pending_request_count(), 0);
    assert_eq!(stream.outstanding_sub_chunk_count(), refused.len());
}

/// An intent handed to transport keeps its exact heights, so its rollback identity still matches.
#[test]
fn a_refusal_after_the_retry_was_popped_makes_a_new_entry_and_rollback_keeps_both() {
    let mut stream = request_stream();
    let chunk = ChunkKey::new(0, 0, 0);
    stream.enqueue_request(chunk, -4, 3, None);
    let initial = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    send(&mut stream, &initial, Instant::now());

    refuse(&mut stream, SubChunkKey::from_chunk(chunk, -2));
    let popped = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    refuse(&mut stream, SubChunkKey::from_chunk(chunk, -4));
    assert_eq!(stream.pending_request_count(), 1);
    assert_eq!(positions(&popped), [[0, -2, 0]]);

    stream.retry_sub_chunk_request_front(popped).unwrap();
    assert_eq!(stream.pending_request_count(), 2);
    let restored = stream.prepare_sub_chunk_request([0; 3], 2).unwrap();
    assert_eq!(positions(&restored), [[0, -2, 0], [0, -4, 0]]);
    assert_eq!(stream.pending_request_count(), 0);
}

#[test]
fn a_resent_column_neither_sends_nor_extends_its_old_retry() {
    let mut stream = request_stream();
    let chunk = ChunkKey::new(0, 0, 0);
    let key = SubChunkKey::from_chunk(chunk, -4);
    stream.enqueue_request(chunk, -4, 3, None);
    let initial = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    send(&mut stream, &initial, Instant::now());
    refuse(&mut stream, key);
    refuse(&mut stream, SubChunkKey::from_chunk(chunk, -2));

    stream.enqueue_request(chunk, -4, 2, None);
    let current = stream.requests.demand(key).unwrap();
    assert_ne!(current, initial.receipt.members[0].demand);
    assert_eq!(stream.pending_request_count(), 2);
    assert_eq!(
        stream.try_schedule_exact_retry(key),
        RetrySchedule::Scheduled
    );
    assert_eq!(
        stream.pending_request_count(),
        3,
        "the new demand never joins the old retry"
    );

    let batch = stream.prepare_sub_chunk_request([0; 3], 3).unwrap();
    assert_eq!(positions(&batch), [[0, -4, 0], [0, -3, 0]]);
    assert!(
        batch
            .receipt
            .members
            .iter()
            .all(|member| member.demand == current)
    );
}

#[test]
fn overlapping_range_and_exact_retry_encode_one_attempt_per_current_slot() {
    let mut stream = request_stream();
    let chunk = ChunkKey::new(0, 0, 0);
    stream.enqueue_request(chunk, -4, 2, None);
    assert_eq!(
        stream.try_schedule_exact_retry(SubChunkKey::from_chunk(chunk, -4)),
        RetrySchedule::Scheduled
    );
    assert_eq!(stream.pending_request_count(), 2);
    let batch = stream.prepare_sub_chunk_request([0; 3], 2).unwrap();
    assert_eq!(positions(&batch), [[0, -4, 0], [0, -3, 0]]);
    stream.record_sub_chunk_request_transport_pending(&batch, 0);
    assert_eq!(
        stream.requests.requested[&chunk][&-4].pending_transport_attempts,
        1
    );
}

#[test]
fn restoration_keeps_surviving_sparse_demands_ahead_of_new_work() {
    let mut stream = request_stream();
    let a = ChunkKey::new(0, 0, 0);
    let b = ChunkKey::new(0, 1, 0);
    stream.enqueue_request(a, -4, 2, None);
    stream.enqueue_request(b, -4, 1, None);
    let batch = stream.prepare_sub_chunk_request([0; 3], 2).unwrap();
    stream.requests.purge_columns(&BTreeSet::from([b]));
    stream.complete_requested_sub_chunk(SubChunkKey::from_chunk(a, -4), true);
    stream.enqueue_request(b, -4, 1, None);
    stream.retry_sub_chunk_request_front(batch).unwrap();
    let retried = stream.prepare_sub_chunk_request([1, 0, 0], 2).unwrap();
    assert_eq!(positions(&retried), [[0, -3, 0], [1, -4, 0]]);
    assert!(stream.requests.transport.is_empty());
    assert!(stream.requests.deadlines.is_empty());
}

#[test]
fn packet_splits_preserve_distant_columns_and_retire_other_dimensions() {
    let mut stream = request_stream();
    let near = ChunkKey::new(0, -128, 0);
    let far = ChunkKey::new(0, 128, 0);
    let other_dimension = ChunkKey::new(1, 0, 0);
    stream.enqueue_request(near, -4, 1, None);
    stream.enqueue_request(far, -4, 1, None);
    stream.enqueue_request(other_dimension, -4, 1, None);
    let tall = ChunkKey::new(0, 127, -127);
    stream.enqueue_request(tall, -128, 2, None);

    let first = stream.prepare_sub_chunk_request([0; 3], 8).unwrap();
    assert_encoded_positions(&first, &[[near.x, -4, near.z]]);
    assert_eq!(stream.pending_request_count(), 3);
    stream.record_sub_chunk_request_transport_pending(&first, 0);
    let second = stream.prepare_sub_chunk_request([0; 3], 8).unwrap();
    assert_encoded_positions(
        &second,
        &[[128, -4, 0], [127, -128, -127], [127, -127, -127]],
    );
    assert_eq!(stream.outstanding_sub_chunk_count(), 4);
    assert_eq!(stream.pending_request_count(), 0);
    assert!(!stream.requests.requested.contains_key(&other_dimension));
    assert!(stream.residency.loaded_columns.is_empty());
    assert!(stream.residency.known_air.is_empty());
    assert!(stream.residency.resident.is_empty());
    assert!(stream.requests.recoveries.is_empty());
    assert!(!stream.requests.unencodable.contains_key(&near));
    assert!(!stream.requests.unencodable.contains_key(&far));
    assert!(!stream.requests.unencodable.contains_key(&tall));
}

#[test]
fn recentered_partial_replies_leave_the_missing_height_pending() {
    let mut stream = request_stream();
    let chunk = ChunkKey::new(0, 0, 0);
    let missing = SubChunkKey::from_chunk(chunk, -4);
    let answered = SubChunkKey::from_chunk(chunk, -3);
    stream.enqueue_request(chunk, missing.y, 2, None);
    let batch = stream.prepare_sub_chunk_request([0, 124, 0], 1).unwrap();
    assert_encoded_positions(&batch, &[[0, -4, 0], [0, -3, 0]]);
    stream.record_sub_chunk_request_transport_pending(&batch, 0);
    let now = Instant::now();
    stream.acknowledge_sub_chunk_request_sent(&batch.receipt, now);
    apply_sub_chunk_result(&mut stream, answered, super::PreparedSubChunkResult::AllAir);

    assert_eq!(stream.outstanding_sub_chunk_count(), 1);
    assert!(!stream.residency.loaded_columns.contains(&chunk));
    assert!(!stream.authority.terrain().is_chunk_loaded(chunk));
    assert!(!stream.authority.terrain().is_sub_chunk_loaded(missing));
    assert!(stream.authority.terrain().is_sub_chunk_loaded(answered));
    assert!(!stream.residency.known_air.contains(&missing));
    assert!(stream.requests.recoveries.is_empty());
    assert_eq!(stream.requests.deadlines.len(), 1);
    assert_eq!(stream.requests.deadlines.first().unwrap().1, missing);

    stream.expire_sub_chunk_deadlines(now + SUB_CHUNK_RESPONSE_TIMEOUT);
    let retry = stream.prepare_sub_chunk_request([0, -200, 0], 1).unwrap();
    assert_encoded_positions(&retry, &[[0, -4, 0]]);
    assert_eq!(
        retry.receipt.members[0].demand,
        batch.receipt.members[0].demand
    );
    apply_sub_chunk_result(&mut stream, missing, super::PreparedSubChunkResult::AllAir);
    assert!(stream.residency.loaded_columns.contains(&chunk));
    assert!(stream.authority.terrain().is_chunk_loaded(chunk));
}

#[test]
fn recentered_recovery_does_not_complete_an_unanswered_height() {
    let mut stream = request_stream();
    let chunk = ChunkKey::new(0, 0, 0);
    let missing = SubChunkKey::from_chunk(chunk, -4);
    let answered = SubChunkKey::from_chunk(chunk, -3);
    stream.enqueue_request(chunk, missing.y, 2, None);
    let batch = stream.prepare_sub_chunk_request([0, 124, 0], 1).unwrap();
    assert_encoded_positions(&batch, &[[0, -4, 0], [0, -3, 0]]);
    stream.complete_requested_sub_chunk(answered, false);
    let range = stream.authority.dimension_range(chunk.dimension).unwrap();
    stream.enqueue_exact_recovery_requests(chunk, range, &[answered.y], None);
    let retry = stream.prepare_sub_chunk_request([0, 124, 0], 1).unwrap();
    assert_encoded_positions(&retry, &[[0, -3, 0]]);

    apply_sub_chunk_result(&mut stream, answered, super::PreparedSubChunkResult::AllAir);

    assert!(stream.requests.recoveries.is_empty());
    assert_eq!(stream.outstanding_sub_chunk_count(), 1);
    assert!(!stream.residency.loaded_columns.contains(&chunk));
    assert!(!stream.authority.terrain().is_chunk_loaded(chunk));
    assert!(!stream.authority.terrain().is_sub_chunk_loaded(missing));
    assert!(stream.authority.terrain().is_sub_chunk_loaded(answered));

    apply_sub_chunk_result(&mut stream, missing, super::PreparedSubChunkResult::AllAir);
    assert!(stream.residency.loaded_columns.contains(&chunk));
    assert!(stream.authority.terrain().is_chunk_loaded(chunk));
}

#[test]
fn old_receipt_cannot_arm_a_recreated_slot_or_consume_a_new_packet() {
    let mut stream = request_stream();
    let chunk = ChunkKey::new(0, 0, 0);
    stream.enqueue_request(chunk, -4, 1, None);
    let old = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    stream.record_sub_chunk_request_transport_pending(&old, 0);
    stream.requests.purge_columns(&BTreeSet::from([chunk]));
    stream.enqueue_request(chunk, -4, 1, None);
    let current = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    stream.record_sub_chunk_request_transport_pending(&current, 0);
    assert_ne!(
        old.receipt.members[0].demand,
        current.receipt.members[0].demand
    );
    let now = Instant::now();
    stream.acknowledge_sub_chunk_request_sent(&old.receipt, now);
    assert!(stream.requests.deadlines.is_empty());
    assert_eq!(stream.requests.transport.len(), 1);
    let mut altered = current.receipt.clone();
    altered.members = old.receipt.members.clone();
    stream.acknowledge_sub_chunk_request_sent(&altered, now);
    assert_eq!(stream.requests.transport.len(), 1);
    stream.acknowledge_sub_chunk_request_sent(&current.receipt, now);
    assert_eq!(stream.requests.deadlines.len(), 1);
    assert_eq!(stream.requests.requested[&chunk][&-4].confirmed_attempts, 1);
}

#[test]
fn early_reply_and_member_retirement_do_not_rearm_completed_positions() {
    let mut stream = request_stream();
    let a = ChunkKey::new(0, 0, 0);
    let b = ChunkKey::new(0, 1, 0);
    stream.enqueue_request(a, -4, 2, None);
    stream.enqueue_request(b, -4, 1, None);
    let batch = stream.prepare_sub_chunk_request([0; 3], 2).unwrap();
    stream.record_sub_chunk_request_transport_pending(&batch, 0);
    let admitted = SubChunkKey::from_chunk(a, -4);
    stream.record_sub_chunk_reply_admission(
        0,
        &protocol::SubChunkReplyAdmissionEvent {
            cache_reply_id: 0,
            dimension: 0,
            positions: vec![[admitted.x, admitted.y, admitted.z]],
        },
    );
    stream.complete_requested_sub_chunk(SubChunkKey::from_chunk(a, -3), true);
    stream.requests.purge_columns(&BTreeSet::from([b]));
    stream.acknowledge_sub_chunk_request_sent(&batch.receipt, Instant::now());
    assert!(stream.requests.deadlines.is_empty());
    assert_eq!(
        stream
            .requests
            .correlated_attempts
            .get(&SubChunkKey::from_chunk(a, -3))
            .unwrap()
            .confirmed_attempts,
        1
    );
    assert!(!stream.requests.requested.contains_key(&b));
    assert_eq!(stream.requests.transport.len(), 0);
}

#[test]
fn transient_reply_before_write_confirmation_does_not_arm_the_answered_attempt() {
    let mut stream = request_stream();
    let chunk = ChunkKey::new(0, 0, 0);
    let key = SubChunkKey::from_chunk(chunk, -4);
    stream.enqueue_request(chunk, -4, 1, None);
    let initial = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    stream.record_sub_chunk_request_transport_pending(&initial, 0);
    apply_sub_chunk_result(
        &mut stream,
        key,
        PreparedSubChunkResult::Unavailable(SubChunkUnavailable::ChunkNotFound),
    );
    let retry = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    stream.record_sub_chunk_request_transport_pending(&retry, 0);
    let now = Instant::now();
    stream.acknowledge_sub_chunk_request_sent(&initial.receipt, now);
    assert!(stream.requests.deadlines.is_empty());
    stream.acknowledge_sub_chunk_request_sent(&retry.receipt, now);
    assert_eq!(stream.requests.deadlines.len(), 1);
    assert_eq!(stream.requests.requested[&chunk][&-4].confirmed_attempts, 1);
}

/// Coordinate-only replies consume a confirmed attempt before an unconfirmed retry.
#[test]
fn mixed_confirmed_timeout_and_pending_retry_keep_local_reply_correlation() {
    let mut stream = request_stream();
    let chunk = ChunkKey::new(0, 0, 0);
    let key = SubChunkKey::from_chunk(chunk, -4);
    stream.enqueue_request(chunk, key.y, 1, None);
    let initial = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    stream.record_sub_chunk_request_transport_pending(&initial, 0);
    let sent_at = Instant::now();
    stream.acknowledge_sub_chunk_request_sent(&initial.receipt, sent_at);
    let expired_at = sent_at + SUB_CHUNK_RESPONSE_TIMEOUT;
    stream.expire_sub_chunk_deadlines(expired_at);
    let retry = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    stream.record_sub_chunk_request_transport_pending(&retry, 0);
    let pending = stream.requests.requested[&chunk][&key.y];
    assert_eq!(pending.confirmed_attempts, 1);
    assert_eq!(pending.pending_transport_attempts, 1);

    stream.record_sub_chunk_reply_admission(
        0,
        &protocol::SubChunkReplyAdmissionEvent {
            cache_reply_id: 0,
            dimension: key.dimension,
            positions: vec![[key.x, key.y, key.z]],
        },
    );
    apply_sub_chunk_result(
        &mut stream,
        key,
        PreparedSubChunkResult::Unavailable(SubChunkUnavailable::ChunkNotFound),
    );
    let pending = stream.requests.requested[&chunk][&key.y];
    assert_eq!(pending.confirmed_attempts, 0);
    assert_eq!(pending.pending_transport_attempts, 1);
    assert_eq!(pending.answered_transport_packet, 0);
    assert!(stream.requests.deadlines.is_empty());

    let confirmed_at = expired_at + Duration::from_secs(1);
    stream.acknowledge_sub_chunk_request_sent(&retry.receipt, confirmed_at);
    let confirmed = stream.requests.requested[&chunk][&key.y];
    assert_eq!(confirmed.confirmed_attempts, 1);
    assert_eq!(confirmed.pending_transport_attempts, 0);
    assert_eq!(
        confirmed.response_deadline,
        Some(confirmed_at + SUB_CHUNK_RESPONSE_TIMEOUT)
    );
    let packets_sent = stream.stats.publication_stages.requests_sent;
    stream
        .acknowledge_sub_chunk_request_sent(&retry.receipt, confirmed_at + Duration::from_secs(1));
    assert_eq!(stream.requests.requested[&chunk][&key.y], confirmed);
    assert_eq!(stream.stats.publication_stages.requests_sent, packets_sent);
    assert!(stream.requests.transport.is_empty());
}

#[test]
fn dimension_reset_and_replacement_stream_reject_old_receipts_and_rollback() {
    let mut stream = request_stream();
    let chunk = ChunkKey::new(0, 0, 0);
    stream.enqueue_request(chunk, -4, 1, None);
    let old = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    stream.record_sub_chunk_request_transport_pending(&old, 0);
    stream
        .submit(
            1,
            WorldEvent::ChangeDimension(ChangeDimensionEvent {
                dimension: 1,
                position: [0.0; 3],
                ..Default::default()
            }),
        )
        .unwrap();
    stream.acknowledge_sub_chunk_request_sent(&old.receipt, Instant::now());
    assert!(stream.requests.deadlines.is_empty());
    assert_eq!(stream.requests.transport.len(), 0);
    let old_receipt = old.receipt.clone();
    stream.retry_sub_chunk_request_front(old).unwrap();
    assert_eq!(stream.pending_request_count(), 0);

    let mut replacement = request_stream();
    replacement.enqueue_request(chunk, -4, 1, None);
    let packet = replacement.prepare_sub_chunk_request([0; 3], 1).unwrap();
    replacement.record_sub_chunk_request_transport_pending(&packet, 0);
    replacement.acknowledge_sub_chunk_request_sent(&old_receipt, Instant::now());
    assert!(replacement.requests.deadlines.is_empty());
    assert_eq!(replacement.requests.transport.len(), 1);
}

#[test]
fn disjoint_local_teleport_accepts_destination_chunks_before_publisher_update() {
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
                radius_blocks: 128,
            }),
        )
        .unwrap();
    stream
        .submit(
            3,
            request_level_chunk_event(0, 0, 0, LevelChunkMode::LimitedRequests { highest: 1 }, 1),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let source = ChunkKey::new(0, 0, 0);
    let source_request = stream.pop_next_request().unwrap();
    let sent_at = Instant::now();
    let receipt = record_request_transport(&mut stream, &source_request);
    stream.acknowledge_sub_chunk_request_sent(&receipt, sent_at);
    assert!(stream.tracked_columns().contains(&source));
    assert!(!stream.requests.deadlines.is_empty());

    let destination = ChunkKey::new(0, 65, 65);
    stream
        .submit(
            4,
            WorldEvent::MovePlayer(MovePlayerEvent {
                runtime_id: 1,
                position: [1_040.5, 70.0, 1_040.5],
                mode: MovePlayerMode::Teleport,
                teleported: true,
                ..Default::default()
            }),
        )
        .unwrap();

    assert_eq!(stream.publisher.center, Some([1_040, 70, 1_040]));
    assert_eq!(stream.committed_view_cohort(), None);
    assert!(!stream.tracked_columns().contains(&source));
    assert!(stream.requests.deadlines.is_empty());
    assert_eq!(stream.outstanding_sub_chunk_count(), 0);
    assert!(stream.publisher.provisional_rebase);

    let inactive_before = stream.stats().normalization_reasons.inactive_level_chunks;
    stream
        .submit(
            5,
            request_level_chunk_event(
                0,
                destination.x,
                destination.z,
                LevelChunkMode::LimitedRequests { highest: 1 },
                2,
            ),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);

    assert_eq!(
        stream.stats().normalization_reasons.inactive_level_chunks,
        inactive_before
    );
    assert!(stream.requests.requested.contains_key(&destination));
    assert!(stream.publisher.required_columns.contains(&destination));

    stream
        .submit(
            6,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [1_040, 70, 1_040],
                radius_blocks: 128,
            }),
        )
        .unwrap();

    assert!(stream.requests.requested.contains_key(&destination));
    assert!(stream.publisher.required_columns.contains(&destination));
    assert_eq!(stream.publisher.epoch, 2);
    assert_eq!(stream.committed_view_cohort().unwrap().center, [65, 65]);
    assert!(!stream.publisher.provisional_rebase);

    stream.poll([1_040.5, 70.0, 1_040.5], 0);
    let request = stream.pop_next_request().unwrap();
    assert_eq!(request.chunk, destination);
}

#[test]
fn request_modes_use_vanilla_dimension_base_and_bounded_counts() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });

    stream
        .submit(
            1,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: 0,
                x: -2,
                z: 5,
                mode: LevelChunkMode::LimitedRequests { highest: u16::MAX },
                payload: biome_payload(0, 1),
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let overworld_requests = stream.take_requests();
    assert_eq!(overworld_requests.len(), 1);
    assert_eq!(overworld_requests[0].chunk.dimension, 0);
    assert_eq!(overworld_requests[0].chunk, ChunkKey::new(0, -2, 5));
    assert_eq!(overworld_requests[0].base_sub_chunk_y, -4);
    assert_eq!(overworld_requests[0].position_count(), 24);
    stream
        .submit(
            2,
            WorldEvent::ChangeDimension(ChangeDimensionEvent {
                dimension: 1,
                position: [0.0, 80.0, 0.0],
                ..Default::default()
            }),
        )
        .unwrap();
    stream
        .submit(
            3,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: 1,
                x: 7,
                z: -9,
                mode: LevelChunkMode::LimitlessRequests,
                payload: biome_payload(1, 1),
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);

    let requests = stream.take_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].chunk.dimension, 1);
    assert_eq!(requests[0].base_sub_chunk_y, 0);
    assert_eq!(requests[0].position_count(), 8);
}

#[test]
fn publication_distinguishes_ready_from_transport_pending_requests() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let chunk = ChunkKey::new(0, 2, -3);
    stream
        .submit(
            1,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: chunk.dimension,
                x: chunk.x,
                z: chunk.z,
                mode: LevelChunkMode::LimitedRequests { highest: u16::MAX },
                payload: biome_payload(0, 1),
            }),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);

    assert_eq!(stream.stats.publication_stages.requests_constructed, 1);
    assert_eq!(stream.pending_request_count(), 1);
    assert_eq!(stream.requests.transport.len(), 0);
    assert_eq!(stream.stats.publication_stages.requests_sent, 0);

    let request = stream.pop_next_request().unwrap();
    let receipt = record_request_transport(&mut stream, &request);
    assert_eq!(stream.stats.publication_stages.requests_constructed, 1);
    assert_eq!(stream.pending_request_count(), 0);
    assert_eq!(stream.requests.transport.len(), 1);
    assert_eq!(stream.stats.publication_stages.requests_sent, 0);

    stream.acknowledge_sub_chunk_request_sent(&receipt, Instant::now());
    assert_eq!(stream.stats.publication_stages.requests_constructed, 1);
    assert_eq!(stream.pending_request_count(), 0);
    assert_eq!(stream.requests.transport.len(), 0);
    assert_eq!(stream.stats.publication_stages.requests_sent, 1);
}

/// The upper packet must neither replace the lower demand nor publish a half-column.
#[test]
fn tall_dimension_requests_share_completion_across_packet_origins() {
    for height in [
        MAX_SUB_CHUNK_COLUMN_HEIGHT + 1,
        world::MAX_COLUMN_SUB_CHUNKS,
    ] {
        let mut stream = request_stream();
        let range = DimensionRange {
            base_sub_chunk_y: -128,
            sub_chunk_count: height,
        };
        stream.set_start_game_overworld_range(range);
        let chunk = ChunkKey::new(0, 0, 0);
        stream
            .submit(
                1,
                WorldEvent::LevelChunk(LevelChunkEvent {
                    dimension: 0,
                    x: 0,
                    z: 0,
                    mode: LevelChunkMode::LimitlessRequests,
                    payload: Vec::new(),
                }),
            )
            .unwrap();
        complete_pending_decode_jobs(&mut stream);
        assert_eq!(stream.outstanding_sub_chunk_count(), height);
        let first = stream
            .prepare_sub_chunk_request([0; 3], usize::MAX)
            .unwrap();
        let split = range.base_sub_chunk_y + MAX_SUB_CHUNK_COLUMN_HEIGHT as i32;
        let end = range.base_sub_chunk_y + height as i32;
        assert_encoded_positions(
            &first,
            &column_positions(0..1, range.base_sub_chunk_y..split),
        );
        send(&mut stream, &first, Instant::now());
        let upper = stream
            .prepare_sub_chunk_request([0; 3], usize::MAX)
            .unwrap();
        assert_encoded_positions(&upper, &column_positions(0..1, split..end));
        assert_ne!(upper.center, first.center);
        stream.retry_sub_chunk_request_front(upper).unwrap();
        let upper = stream
            .prepare_sub_chunk_request([0; 3], usize::MAX)
            .unwrap();
        send(&mut stream, &upper, Instant::now());
        for batch in [&upper, &first] {
            assert!(!stream.authority.terrain().is_chunk_loaded(chunk));
            for [x, y, z] in positions(batch) {
                apply_sub_chunk_result(
                    &mut stream,
                    SubChunkKey::new(0, x, y, z),
                    PreparedSubChunkResult::AllAir,
                );
            }
        }
        assert!(stream.authority.terrain().is_chunk_loaded(chunk));
        assert_eq!(stream.outstanding_sub_chunk_count(), 0);
        assert!(stream.requests.deadlines.is_empty());
    }
}

/// A transient refusal must wait for capacity without spending a retry or creating air.
#[test]
fn full_retry_queues_keep_refused_heights_pending() {
    let mut stream = request_stream();
    let key = SubChunkKey::new(0, 0, -4, 0);
    stream.enqueue_request(key.chunk(), key.y, 1, None);
    let batch = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    let now = Instant::now();
    send(&mut stream, &batch, now);
    for sequence in 0..OUTBOUND_REQUEST_CAPACITY as u64 {
        stream.requests.queue.reserve(sequence);
    }
    for x in 1..=DEFERRED_RETRY_CAPACITY as i32 {
        let other = ChunkKey::new(0, x, 0);
        stream
            .requests
            .deferred_retries
            .push_back(PendingSubChunkRequest::new(other, key.y, 1, 0).unwrap());
    }
    refuse(&mut stream, key);
    assert_eq!(
        stream.requests.demand(key),
        Some(batch.receipt.members[0].demand)
    );
    assert!(!stream.residency.known_air.contains(&key));
    assert!(stream.requests.recoveries.is_empty());
    assert_eq!(stream.stats().normalization_errors, 0);
    assert_eq!(stream.stats().sub_chunk_retries_scheduled, 0);
    for sequence in 0..OUTBOUND_REQUEST_CAPACITY as u64 {
        stream.requests.queue.cancel_reservation(sequence);
    }
    stream.expire_sub_chunk_deadlines(now + SUB_CHUNK_RESPONSE_TIMEOUT);
    let retry = stream.prepare_sub_chunk_request([0; 3], 1).unwrap();
    assert_eq!(retry.receipt.members, batch.receipt.members);
    assert_eq!(stream.stats().sub_chunk_retries_scheduled, 1);
    assert_eq!(stream.stats().sub_chunk_timeouts, 0);
}

/// Only the first segment can rely on the column's reservation.
#[test]
fn tall_column_recovery_keeps_the_suffix_when_the_last_slot_is_reserved() {
    let mut stream = request_stream();
    let chunk = ChunkKey::new(0, 1, 0);
    let range = DimensionRange {
        base_sub_chunk_y: -128,
        sub_chunk_count: world::MAX_COLUMN_SUB_CHUNKS,
    };
    stream.set_start_game_overworld_range(range);
    for sequence in 0..OUTBOUND_REQUEST_CAPACITY as u64 {
        stream.requests.queue.reserve(sequence);
    }
    stream.enqueue_request(
        chunk,
        range.base_sub_chunk_y,
        range.sub_chunk_count,
        Some(0),
    );
    assert_eq!(
        stream.pending_request_work_count(),
        OUTBOUND_REQUEST_CAPACITY
    );
    let first = stream
        .prepare_sub_chunk_request([0; 3], usize::MAX)
        .unwrap();
    assert_eq!(first.receipt.members.len(), MAX_SUB_CHUNK_COLUMN_HEIGHT);
    stream.retry_sub_chunk_request_front(first).unwrap();
    for sequence in 1..OUTBOUND_REQUEST_CAPACITY as u64 {
        stream.requests.queue.cancel_reservation(sequence);
    }
    let requests = stream.take_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].demand, requests[1].demand);
    let ys: Vec<_> = requests
        .into_iter()
        .flat_map(|request| request.keys().map(|key| key.y))
        .collect();
    assert_eq!(ys, (-128..128).collect::<Vec<_>>());
    stream.requests.purge_columns(&BTreeSet::from([chunk]));
    stream.enqueue_exact_recovery_requests(chunk, range, &ys, None);
    let first = stream
        .prepare_sub_chunk_request([0; 3], usize::MAX)
        .unwrap();
    let second = stream
        .prepare_sub_chunk_request([0; 3], usize::MAX)
        .unwrap();
    assert_ne!(first.center, second.center);
    assert_eq!(
        first.receipt.members[0].demand,
        second.receipt.members[0].demand
    );
    assert_eq!(positions(&first), column_positions(1..2, -128..0));
    assert_eq!(positions(&second), column_positions(1..2, 0..128));
    assert_eq!(stream.outstanding_sub_chunk_count(), range.sub_chunk_count);
}
