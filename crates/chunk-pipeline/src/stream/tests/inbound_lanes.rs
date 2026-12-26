use client_world::ingestion::classify;
use {
    super::*,
    client_world::ingestion::{MAX_ADMITTED_HEAVY_EVENTS, MAX_ADMITTED_WORLD_EVENTS},
};

fn remote_move(runtime_id: u64) -> WorldEvent {
    WorldEvent::Actor(ActorEvent::Move(ActorMoveEvent {
        dimension: 0,
        runtime_id,
        position: [Some(1.0); 3],
        position_origin: ActorPositionOrigin::NetworkOffset,
        pitch: None,
        yaw: None,
        head_yaw: None,
        on_ground: None,
        teleported: false,
        force_local_move: false,
        player_mode: None,
        source_tick: None,
        interpolation: Default::default(),
    }))
}

fn block_update(chunk_x: i32, network_id: u32) -> WorldEvent {
    WorldEvent::BlockUpdates(vec![BlockUpdateEvent {
        dimension: 0,
        position: [chunk_x * 16, -64, 0],
        layer: 0,
        network_id,
    }])
}

fn take_decode_job(
    stream: &mut WorldStream,
    matches: impl Fn(&super::DecodeJob) -> bool,
) -> super::QueuedDecodeJob {
    let index = stream
        .decode
        .pending_decode
        .iter()
        .position(|queued| matches(&queued.job))
        .expect("the decode job is queued");
    stream.decode.pending_decode.remove(index).unwrap()
}

#[test]
fn light_events_commit_with_zero_polls_while_heavy_admission_is_full() {
    let mut stream = block_entity_visual_stream();
    let heavy = MAX_ADMITTED_HEAVY_EVENTS as u64;
    for sequence in 1..=heavy {
        stream
            .submit(sequence, inline_air_event(sequence as i32))
            .unwrap();
    }
    assert_eq!(stream.order.heavy_capacity(), 0);
    assert!(stream.light_admission_capacity() > 0);
    stream.submit(heavy + 1, inline_air_event(0)).unwrap();
    assert_eq!(stream.order.deferred_count(), 1);
    assert!(stream.remaining_admission_capacity() > 0);
    stream.submit(heavy + 2, remote_move(9)).unwrap();
    stream
        .submit(heavy + 3, WorldEvent::NetworkStackLatency(5))
        .unwrap();
    assert!(stream.order.is_finished(heavy + 2));
    assert!(matches!(
        stream.take_committed_controls().as_slice(),
        [CommittedControlEvent::NetworkStackLatency {
            creation_time: 5,
            ..
        }]
    ));
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.committed_sequence(), heavy + 3);
}

#[test]
fn admission_checks_the_event_lane_when_all_terrain_slots_are_full() {
    let mut stream = block_entity_visual_stream();
    let terrain_count =
        MAX_ADMITTED_HEAVY_EVENTS + client_world::ingestion::MAX_DEFERRED_WORLD_EVENTS;
    for sequence in 1..=terrain_count as u64 {
        let terrain = inline_air_event(sequence as i32);
        assert!(stream.can_admit(&terrain));
        stream.submit(sequence, terrain).unwrap();
    }
    assert_eq!(stream.remaining_admission_capacity(), 0);
    assert!(!stream.can_admit(&inline_air_event(1000)));
    let sequence = terrain_count as u64 + 1;
    let movement = remote_move(9);
    assert!(stream.can_admit(&movement));
    stream.submit(sequence, movement).unwrap();
    assert!(stream.order.is_finished(sequence));
    assert!(!stream.can_admit(&inline_air_event(1000)));
}

#[test]
fn full_control_queue_leaves_terrain_and_remote_movement_capacity() {
    let mut stream = block_entity_visual_stream();
    for sequence in 1..=client_world::COMMITTED_CONTROL_CAPACITY as u64 {
        let event = WorldEvent::NetworkStackLatency(sequence);
        assert!(stream.can_admit(&event));
        stream.submit(sequence, event).unwrap();
    }
    assert!(!stream.can_admit(&WorldEvent::NetworkStackLatency(0)));
    assert!(stream.can_admit(&remote_move(9)));
    let terrain = inline_air_event(0);
    assert!(stream.can_admit(&terrain));
    stream
        .submit(client_world::COMMITTED_CONTROL_CAPACITY as u64 + 1, terrain)
        .unwrap();
    assert_eq!(
        stream.take_committed_controls().len(),
        client_world::COMMITTED_CONTROL_CAPACITY
    );
    assert!(stream.can_admit(&WorldEvent::NetworkStackLatency(0)));
}

/// Retained teleports must enter their lane even when later moves wait on them.
#[test]
fn retained_light_ingress_reserves_capacity_before_later_moves() {
    let mut stream = block_entity_visual_stream();
    let full =
        (MAX_ADMITTED_HEAVY_EVENTS + client_world::ingestion::MAX_DEFERRED_WORLD_EVENTS) as u64;
    for sequence in 1..=full {
        stream
            .submit(sequence, inline_air_event(sequence as i32))
            .unwrap();
    }
    let chunk_sequence = full + 1;
    let chunk = inline_air_event(1000);
    let teleport_sequence = full + 2;
    let teleport = WorldEvent::MovePlayer(MovePlayerEvent {
        runtime_id: 1,
        position: [100.5, 80.0, 100.5],
        mode: MovePlayerMode::Teleport,
        ..Default::default()
    });
    for (sequence, event) in [(chunk_sequence, &chunk), (teleport_sequence, &teleport)] {
        stream
            .retain_ingress(
                sequence,
                stream.ingress_footprint(event),
                MAX_ADMITTED_WORLD_EVENTS,
            )
            .unwrap();
    }
    let mut waiting = Vec::new();
    for sequence in teleport_sequence + 1..=teleport_sequence + MAX_ADMITTED_WORLD_EVENTS as u64 {
        let movement = remote_move(9);
        if stream.can_admit(&movement) {
            stream.submit(sequence, movement).unwrap();
        } else {
            waiting.push((sequence, movement));
        }
    }
    complete_pending_decode_jobs(&mut stream);
    stream.release_ingress(chunk_sequence);
    stream.submit(chunk_sequence, chunk).unwrap();
    complete_pending_decode_jobs(&mut stream);
    stream.release_ingress(teleport_sequence);
    assert!(
        stream.can_admit(&teleport),
        "later moves consumed the teleport's credit"
    );
    stream.submit(teleport_sequence, teleport).unwrap();
    for (sequence, movement) in waiting {
        assert!(stream.can_admit(&movement));
        stream.submit(sequence, movement).unwrap();
    }
    assert_eq!(
        stream.committed_sequence(),
        teleport_sequence + MAX_ADMITTED_WORLD_EVENTS as u64
    );
}

#[test]
fn actor_move_after_a_block_decode_on_another_column_commits_without_waiting() {
    let mut stream = block_entity_visual_stream();
    stream.submit(1, inline_air_event(0)).unwrap();
    stream.submit(2, inline_air_event(1)).unwrap();
    complete_pending_decode_jobs(&mut stream);
    stream.submit(3, worker_block_batch(0, 1)).unwrap();
    assert_eq!(stream.order.blocking_block_updates(), Some(3));
    stream.submit(4, remote_move(9)).unwrap();
    assert!(stream.order.is_finished(4));
    stream.submit(5, worker_block_batch(1, 1)).unwrap();
    assert!(
        !stream.order.is_finished(5),
        "one block decode is in flight at a time"
    );
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.committed_sequence(), 5);
}

#[test]
fn actor_move_after_a_level_chunk_commits_without_waiting() {
    let mut stream = block_entity_visual_stream();
    stream.submit(1, inline_air_event(0)).unwrap();
    stream.submit(2, remote_move(9)).unwrap();
    assert!(stream.order.is_finished(2));
    assert_eq!(stream.committed_sequence(), 0);
}

#[test]
fn block_update_on_a_pending_column_waits_only_for_that_column() {
    let mut stream = block_entity_visual_stream();
    stream.submit(1, inline_air_event(1)).unwrap();
    complete_pending_decode_jobs(&mut stream);
    stream.submit(2, inline_air_event(0)).unwrap();
    stream.submit(3, worker_block_batch(0, 1)).unwrap();
    stream.submit(4, worker_block_batch(1, 1)).unwrap();
    assert_eq!(stream.order.blocking_block_updates(), Some(4));
    let job = take_decode_job(&mut stream, |job| {
        matches!(job, super::DecodeJob::BlockUpdates { .. })
    });
    complete_decode_job(&mut stream, job);
    assert!(stream.order.is_finished(4));
    assert!(!stream.order.is_finished(3));
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.committed_sequence(), 4);
}

#[test]
fn move_commits_in_the_frame_whose_budget_sub_chunk_commits_spent() {
    let (mut stream, key) = stream_with_one_expected_sub_chunk();
    stream.enqueue_request(key.chunk(), key.y, 3, None);
    stream
        .order
        .admit(
            2,
            Footprint::terrain([key.chunk()], true),
            Default::default(),
        )
        .unwrap();
    stream
        .order
        .insert_ready(
            2,
            PreparedWorldEvent::SubChunks {
                dimension: key.dimension,
                entries: (0..3)
                    .map(|offset| PreparedSubChunk {
                        diagnostics: None,
                        position: [key.x, key.y + offset, key.z],
                        result: PreparedSubChunkResult::AllAir,
                    })
                    .collect(),
                duration: Duration::ZERO,
            },
        )
        .unwrap();
    stream.begin_frame_work();
    apply_spent_slice(&mut stream);
    stream.budget.polling = false;
    assert!(stream.order.pending_batch_sequence().is_some());
    stream.submit(3, remote_move(9)).unwrap();
    assert!(stream.order.is_finished(3));
}

/// Final terrain and control history after lane commits equal strict wire-order application.
#[test]
fn randomized_interleavings_match_strict_fifo_world_state() {
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move |bound: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % bound
    };
    for _ in 0..60 {
        let count = 4 + next(16);
        let events = (0..count)
            .map(|_| match next(5) {
                0 => inline_block_entity_event(next(3) as i32, 1 + next(3) as u32, Vec::new()),
                1 => block_update(next(3) as i32, next(4) as u32),
                2 => remote_move(9),
                3 => WorldEvent::NetworkStackLatency(next(1000)),
                _ => WorldEvent::SetTime(SetTimeEvent {
                    time: next(1000) as i32,
                }),
            })
            .collect::<Vec<_>>();

        let mut strict = block_entity_visual_stream();
        for (index, event) in events.iter().enumerate() {
            strict.submit(index as u64 + 1, event.clone()).unwrap();
            complete_pending_decode_jobs(&mut strict);
        }

        let mut lanes = block_entity_visual_stream();
        for (index, event) in events.into_iter().enumerate() {
            lanes.submit(index as u64 + 1, event).unwrap();
        }
        while !lanes.decode.pending_decode.is_empty() {
            let index = next(lanes.decode.pending_decode.len() as u64) as usize;
            let job = lanes.decode.pending_decode.remove(index).unwrap();
            complete_decode_job(&mut lanes, job);
        }
        complete_pending_decode_jobs(&mut lanes);

        assert_eq!(lanes.committed_sequence(), count);
        assert_eq!(
            lanes.take_committed_controls(),
            strict.take_committed_controls()
        );
        for x in 0..3 {
            let key = SubChunkKey::new(0, x, -4, 0);
            let cell = |stream: &WorldStream| {
                stream
                    .authority
                    .terrain()
                    .sub_chunk(key)
                    .map(|sub_chunk| sub_chunk.runtime_id(0, 0, 0, 0))
            };
            assert_eq!(cell(&lanes), cell(&strict), "column {x}");
        }
    }
}

/// A crack admitted after a delayed dimension change belongs to the new dimension's column,
/// so it waits for that column's chunk instead of overtaking it and being dropped.
#[test]
fn crack_after_a_delayed_dimension_change_waits_for_its_new_column() {
    let mut stream = WorldStream::new_with_assets(
        WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 2,
            block_network_ids_are_hashes: false,
        },
        Arc::new(non_default_air_runtime_assets()),
        [0.0; 3],
        None,
    );
    let solid_column = |dimension: i32, y: i8| {
        let mut payload = vec![9, 1, y as u8, 1, 0];
        payload.extend(biome_payload(dimension, 1));
        WorldEvent::LevelChunk(LevelChunkEvent {
            dimension,
            x: 0,
            z: 0,
            mode: LevelChunkMode::Inline { count: 1 },
            payload,
        })
    };
    stream.submit(1, solid_column(0, -4)).unwrap();
    stream
        .submit(
            2,
            WorldEvent::ChangeDimension(ChangeDimensionEvent {
                dimension: 1,
                ..Default::default()
            }),
        )
        .unwrap();
    stream.submit(3, solid_column(1, 0)).unwrap();
    stream
        .submit(
            4,
            WorldEvent::BlockCrack(BlockCrackEvent {
                position: [0, 0, 0],
                action: BlockCrackAction::Start {
                    progress_per_tick: 7,
                },
            }),
        )
        .unwrap();
    let old_dimension = take_decode_job(
        &mut stream,
        |job| matches!(job, super::DecodeJob::InlineLevelChunk { event, .. } if event.dimension == 0),
    );
    complete_decode_job(&mut stream, old_dimension);
    settle_ready_commits(&mut stream);
    assert!(
        stream.order.is_finished(2),
        "the dimension change committed"
    );
    assert!(
        !stream.order.is_finished(4),
        "the crack waits for its column"
    );
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.current_dimension(), 1);
    assert_eq!(stream.block_crack_snapshot().status.active, 1);
}

/// A barrier deferred behind full terrain admission keeps its light slot, so light events
/// queued behind it cannot starve its promotion.
#[test]
fn deferred_barrier_behind_full_terrain_drains_after_light_admission_fills() {
    let mut stream = block_entity_visual_stream();
    let heavy = MAX_ADMITTED_HEAVY_EVENTS as u64;
    for sequence in 1..=heavy + 1 {
        stream
            .submit(sequence, inline_air_event(sequence as i32))
            .unwrap();
    }
    stream
        .submit(
            heavy + 2,
            WorldEvent::ChangeDimension(ChangeDimensionEvent::default()),
        )
        .unwrap();
    let mut last = heavy + 2;
    while stream.remaining_admission_capacity() > 0 {
        last += 1;
        stream.submit(last, remote_move(9)).unwrap();
    }
    assert!(last - heavy - 2 >= MAX_ADMITTED_WORLD_EVENTS as u64 - 1);
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.committed_sequence(), last);
}

/// Any admissible interleaving drains completely once workers finish, however much of
/// the commit budget the host's speed leaves for each frame.
#[test]
fn randomized_ingress_always_drains() {
    for budget in [Duration::ZERO, Duration::from_secs(3_600)] {
        randomized_ingress_drains_with_commit_budget(budget);
    }
}

/// Submits a seeded interleaving whenever the stream reports headroom, with a fixed commit budget.
fn randomized_ingress_drains_with_commit_budget(budget: Duration) {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move |bound: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % bound
    };
    for _ in 0..40 {
        let mut stream = block_entity_visual_stream();
        stream.budget.poll_budget = budget;
        let total = 160 + next(320);
        let mut sequence = 0;
        let mut stalled = 0;
        while sequence < total {
            // Workers lag ingress, so terrain, barriers and light traffic pile up together.
            if stream.remaining_admission_capacity() > 0 && next(32) != 0 {
                sequence += 1;
                // Bursts alternate terrain-heavy and light-heavy phases.
                let terrain_phase = sequence % 160 < 64;
                let event = match (next(8), terrain_phase) {
                    (0..=4, true) | (0, false) => inline_air_event(next(40) as i32),
                    (5, true) => block_update(next(4) as i32, next(3) as u32),
                    (6, _) => WorldEvent::ChangeDimension(ChangeDimensionEvent::default()),
                    (5, false) => WorldEvent::NetworkStackLatency(sequence),
                    _ => remote_move(9),
                };
                stream.submit(sequence, event).unwrap();
                stalled = 0;
                continue;
            }
            // The frame consumes retained deltas and finishes one worker job.
            stream.take_committed_controls();
            stream.take_committed_ui();
            if let Some(job) = stream.decode.pending_decode.pop_front() {
                complete_decode_job(&mut stream, job);
            }
            stream.promote_deferred_ingress();
            stream.apply_ready();
            stalled += 1;
            assert!(stalled < 1_000, "ingress stalled at sequence {sequence}");
        }
        for _ in 0..1_000 {
            stream.take_committed_controls();
            stream.take_committed_ui();
            complete_pending_decode_jobs(&mut stream);
            if stream.committed_sequence() == total {
                break;
            }
        }
        assert_eq!(stream.committed_sequence(), total);
    }
}

/// Normalized terrain keeps its heavy admission until it commits, so a flood of empty
/// sub-chunk batches after the frame's deadline cannot grow retained work.
#[test]
fn empty_sub_chunk_flood_past_the_deadline_stays_bounded() {
    let mut stream = block_entity_visual_stream();
    stream.begin_frame_work();
    stream.budget.poll_deadline = Some(Instant::now());
    for sequence in 1..=1_000 {
        if stream.remaining_admission_capacity() == 0 {
            break;
        }
        stream
            .submit(
                sequence,
                WorldEvent::SubChunks(SubChunkBatchEvent {
                    dimension: 0,
                    entries: Vec::new(),
                }),
            )
            .unwrap();
        assert!(stream.order.admitted_count() <= MAX_ADMITTED_HEAVY_EVENTS);
    }
}

/// Deferred terrain promoted during a spent poll shares that poll's single guaranteed
/// heavy step instead of each promotion granting another.
#[test]
fn deferred_burst_gets_one_guaranteed_heavy_step_per_poll() {
    let mut stream = block_entity_visual_stream();
    let heavy = MAX_ADMITTED_HEAVY_EVENTS as u64;
    for sequence in 1..=heavy {
        stream
            .submit(sequence, inline_air_event(sequence as i32))
            .unwrap();
    }
    for offset in 1..=4 {
        stream
            .submit(
                heavy + offset,
                WorldEvent::ChunkResync(ChunkResyncEvent {
                    dimension: 0,
                    x: 100 + offset as i32,
                    z: 0,
                    requested_sub_chunks: Some(1),
                    requested_sub_chunk_ys: None,
                }),
            )
            .unwrap();
    }
    assert_eq!(stream.order.deferred_count(), 4);
    while let Some(queued) = stream.decode.pending_decode.pop_front() {
        stream.decode.in_flight_decode_jobs += 1;
        let completion = queued.job.run(queued.queued_at);
        stream.decode.decode_tx.send(completion).unwrap();
    }
    stream.budget.frame_deadline = Some(Instant::now());
    stream.poll([0.0; 3], 0);
    assert_eq!(stream.committed_sequence(), 1, "one guaranteed heavy step");
    assert!(!stream.order.is_finished(heavy + 1));
}

/// A teleport committed mid-pass hands retention back to the server position, so a later
/// correction in the same pass still waits for an earlier pending chunk.
/// Player and vehicle corrections both wait for terrain committed ahead of them.
#[test]
fn correction_after_a_teleport_in_the_same_pass_waits_for_earlier_terrain() {
    for subject in [
        MovementCorrectionSubject::Player,
        MovementCorrectionSubject::Vehicle,
    ] {
        let mut stream = block_entity_visual_stream();
        stream.retention.local_player_chunk = Some(ChunkKey::new(0, 0, 0));
        let context = stream.lane_context();
        let ready = |stream: &mut WorldStream, sequence, event: WorldEvent, prepared| {
            stream
                .order
                .admit(sequence, classify(&event, context), Default::default())
                .unwrap();
            if prepared {
                stream
                    .order
                    .insert_ready(sequence, PreparedWorldEvent::Immediate(event))
                    .unwrap();
            }
        };
        let teleport = WorldEvent::MovePlayer(MovePlayerEvent {
            runtime_id: 1,
            position: [100.5, 80.0, 100.5],
            mode: MovePlayerMode::Teleport,
            ..Default::default()
        });
        ready(&mut stream, 1, teleport, true);
        ready(&mut stream, 2, inline_air_event(0), false);
        let correction = WorldEvent::PlayerMovementCorrection(PlayerMovementCorrectionEvent {
            position: [0.5, 80.0, 0.5],
            delta: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            subject,
            on_ground: true,
            tick: 1,
            vehicle_angular_velocity: None,
        });
        ready(&mut stream, 3, correction, true);
        stream.apply_ready();
        assert!(stream.order.is_finished(1), "the teleport committed");
        assert!(stream.retention.local_player_chunk.is_none());
        assert!(
            !stream.order.is_finished(3),
            "the {subject:?} correction waits for the chunk"
        );
    }
}

/// Retained ingress supplies dependencies while its payload still waits outside admission.
#[test]
fn retained_ingress_keeps_block_and_block_entity_updates_behind_their_chunk() {
    let mut stream = block_entity_visual_stream();
    let chunk = inline_air_event(0);
    stream
        .retain_ingress(
            1,
            stream.ingress_footprint(&chunk),
            MAX_ADMITTED_WORLD_EVENTS,
        )
        .unwrap();
    stream.submit(2, block_update(0, 1)).unwrap();
    stream
        .submit(
            3,
            WorldEvent::BlockEntityUpdate(BlockEntityUpdateEvent {
                dimension: 0,
                position: [0, -64, 0],
                nbt: Vec::new(),
            }),
        )
        .unwrap();
    stream.submit(4, remote_move(9)).unwrap();
    assert!(!stream.order.is_finished(2));
    assert!(!stream.order.is_finished(3));
    assert!(stream.order.is_finished(4));
    let entity = take_decode_job(&mut stream, |job| {
        matches!(job, super::DecodeJob::BlockEntityUpdate { .. })
    });
    complete_decode_job(&mut stream, entity);
    assert!(
        !stream.order.is_finished(3),
        "decoded block entities still wait for their chunk"
    );
    assert!(!stream.order.is_finished(2));
    stream.release_ingress(1);
    stream.submit(1, chunk).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.committed_sequence(), 4);
}

/// Remote player packets update their actor while unrelated chunk or block decode is pending.
#[test]
fn remote_player_moves_apply_while_unrelated_terrain_decode_is_pending() {
    for mutation in [false, true] {
        let mut stream = block_entity_visual_stream();
        stream
            .submit(
                1,
                WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                    dimension: 0,
                    unique_id: 9,
                    runtime_id: 9,
                    kind: ActorKind::Player {
                        uuid: [9; 16],
                        username: "Remote".into(),
                    },
                    position: [0.0, PLAYER_NETWORK_OFFSET, 0.0],
                    velocity: [0.0; 3],
                    pitch: 0.0,
                    yaw: 0.0,
                    head_yaw: 0.0,
                    body_yaw: 0.0,
                    held_item: Default::default(),
                    metadata: Arc::from([]),
                    attributes: Arc::from([]),
                    properties: Arc::from([]),
                    links: Arc::from([]),
                })),
            )
            .unwrap();
        stream.submit(2, inline_air_event(0)).unwrap();
        complete_pending_decode_jobs(&mut stream);
        let held = if mutation {
            worker_block_batch(0, 1)
        } else {
            inline_air_event(1)
        };
        stream.submit(3, held).unwrap();
        assert!(!stream.order.is_finished(3));
        let publisher_center = stream.publisher.center;
        for (sequence, mode, x) in [
            (4, MovePlayerMode::Teleport, 7.0),
            (5, MovePlayerMode::Normal, 8.0),
        ] {
            stream
                .submit(
                    sequence,
                    WorldEvent::MovePlayer(MovePlayerEvent {
                        runtime_id: 9,
                        position: [x, PLAYER_NETWORK_OFFSET, 0.0],
                        mode,
                        ..Default::default()
                    }),
                )
                .unwrap();
            assert!(stream.order.is_finished(sequence));
            assert_eq!(
                stream
                    .authority()
                    .actor(9)
                    .unwrap()
                    .last_received_pose()
                    .position[0],
                x
            );
        }
        assert_eq!(stream.committed_sequence(), 2);
        assert!(stream.take_committed_controls().is_empty());
        assert_eq!(stream.publisher.center, publisher_center);
        complete_pending_decode_jobs(&mut stream);
        assert_eq!(stream.committed_sequence(), 5);
    }
}

#[test]
fn admitted_lethal_attribute_burst_retains_both_controls_without_overflow() {
    let mut stream = block_entity_visual_stream();
    // Delay a barrier so the entire light admission allowance commits in one pass.
    stream
        .order
        .admit(
            1,
            client_world::ingestion::Footprint::barrier(),
            Default::default(),
        )
        .unwrap();
    let count = MAX_ADMITTED_WORLD_EVENTS - 1;
    for index in 0..count {
        let attributes = [
            (protocol_ids::Attribute::Health, 20.0),
            (protocol_ids::Attribute::Health, 0.0),
            (protocol_ids::Attribute::Health, 20.0),
            (protocol_ids::Attribute::Health, 0.0),
            (protocol_ids::Attribute::Movement, 0.1),
        ]
        .map(|(attribute, current)| ActorAttribute {
            name: attribute.wire_name().into(),
            min: 0.0,
            max: 20.0,
            current,
            default: Some(current),
            modifiers: Default::default(),
        });
        stream
            .submit(
                index as u64 + 2,
                WorldEvent::Actor(ActorEvent::Attributes(ActorAttributesUpdateEvent {
                    dimension: 0,
                    runtime_id: 1,
                    tick: 0,
                    attributes: Arc::from(attributes),
                })),
            )
            .unwrap();
    }
    assert_eq!(stream.light_admission_capacity(), 0);
    stream
        .order
        .insert_ready(1, client_world::ingestion::PreparedWorldEvent::CommitOnly)
        .unwrap();
    stream.apply_ready();
    let controls = stream.take_committed_controls();
    assert_eq!(
        controls
            .iter()
            .filter(|event| matches!(event, CommittedControlEvent::LocalMovementSpeed { .. }))
            .count(),
        count
    );
    assert_eq!(
        controls
            .iter()
            .filter(|event| matches!(event, CommittedControlEvent::LocalDeath { .. }))
            .count(),
        count
    );
    assert_eq!(stream.committed_sequence(), count as u64 + 1);
    stream
        .authority
        .restore_committed_controls(controls.into_iter());
    assert_eq!(stream.take_committed_controls().len(), count * 2);
}
