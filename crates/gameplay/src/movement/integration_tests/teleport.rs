/// Supplies still water at an airborne teleport destination above the test floor.
struct TeleportWater;

impl CollisionWorld for TeleportWater {
    /// Uses the same immutable registry as every floor and water sample.
    fn registry_identity(&self) -> CollisionRegistryIdentity {
        VersionedFloor(1).registry_identity()
    }

    /// Keeps collision identity and the floor shared with the movement fixtures.
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        VersionedFloor(1).collision_boxes(query)
    }

    /// Fills every cell above the floor with source water and no current.
    fn block_physics(&self, block: [i32; 3]) -> Result<sim::BlockPhysicsSample, WorldQueryError> {
        let mut sample = VersionedFloor(1).block_physics(block)?;
        if block[1] >= 1 {
            sample.layers[0].flags = sim::BlockPhysicsFlags::from_bits(
                sample.layers[0].flags.bits() | sim::BlockPhysicsFlags::WATER.bits(),
            )
            .unwrap();
            sample.layers[0].fluid_height_blocks = 1.0;
        }
        Ok(sample)
    }
}

/// Applies a tick-zero teleport after four walked ticks.
fn snapped_teleport(world: &impl CollisionWorld) -> (LocalPhysicsController, MovementTicker) {
    let (mut physics, mut ticker) = walked_physics(4);
    let target = [0.5, 10.0 + protocol::PLAYER_NETWORK_OFFSET, 0.5];
    super::reconcile_move_player_teleport(&mut ticker, &mut physics, target, 0, false, world)
        .unwrap();
    (physics, ticker)
}

/// The teleport acknowledgement holds the destination despite walking and falling.
#[test]
fn snapped_teleport_skips_only_the_first_air_travel_tick() {
    let world = VersionedFloor(1);
    let (mut physics, mut ticker) = snapped_teleport(&world);
    let target = physics.network_position().unwrap();
    let input = forward_physics_input();
    let frame = physics.advance(Duration::from_millis(100), input, &world);
    assert_eq!(frame.samples.len(), 2);
    assert_eq!(frame.samples[0].position, target);
    assert_eq!(frame.samples[0].movement, [0.0; 3]);
    assert_eq!(frame.samples[0].velocity, [0.0; 3]);
    assert_eq!(frame.samples[0].move_vector, [0.0, 1.0]);
    assert!(!frame.samples[0].grounded_after_tick);

    let mut ordinary = LocalPhysicsController::default();
    ordinary.reanchor_network_position(target, frame.samples[0].tick, false);
    let expected = ordinary.advance(Duration::from_millis(50), input, &world);
    assert_eq!(frame.samples[1].position, expected.samples[0].position);
    assert_eq!(frame.samples[1].velocity, expected.samples[0].velocity);

    ticker.note_server_teleport(super::teleport_ack::ServerTeleportKind::MovePlayer);
    for sample in frame.samples {
        ticker.enqueue_completed_physics(sample).unwrap();
    }
    let mut packets = Vec::new();
    flush_player_auth_inputs(&mut ticker, 6, Some(evidence_context()), |_, packet| {
        packets.push(packet.clone());
        Ok::<_, &str>(())
    })
    .unwrap();
    let ack = protocol::player_auth_input_trace_sample(&packets[4]).unwrap();
    assert!(ack.flag_names.contains(&"HandledTeleport"));
    assert_eq!(ack.position, target);
    assert_eq!(ack.pos_delta, [0.0; 3]);
}

/// Sprints four ticks, teleports `offset` away from where the last tick started and returns
/// whether each of the next three ticks sprints.
fn sprint_after_teleport(offset: [f32; 3]) -> Vec<bool> {
    let world = VersionedFloor(1);
    let (mut physics, mut ticker) = walked_physics(1);
    let input = MovementInput {
        sprinting: true,
        ..forward_physics_input()
    };
    let run = physics.advance(Duration::from_millis(200), input, &world);
    assert!(run.samples.iter().all(|sample| sample.sprinting));
    let before_last = run.samples[run.samples.len() - 2].position;
    let target = std::array::from_fn(|axis| before_last[axis] + offset[axis]);
    super::reconcile_move_player_teleport(&mut ticker, &mut physics, target, 0, true, &world)
        .unwrap();
    let frame = physics.advance(Duration::from_millis(150), input, &world);
    frame
        .samples
        .iter()
        .map(|sample| sample.sprinting)
        .collect()
}

/// A tick that skips travel leaves the last motion and position a sprint is judged by, so a
/// teleport back to the last tick's start blocks the sprint until the player travels again.
#[test]
fn a_teleport_tick_keeps_what_the_next_sprint_is_judged_by() {
    assert_eq!(sprint_after_teleport([0.0, 1.0, 0.0]), [false, false, true]);
    assert_eq!(sprint_after_teleport([0.0, 1.0, 3.0]), [true, true, true]);
}

/// Sprints four ticks, respawns `offset` away from where the last tick started and returns
/// whether each of the next two ticks sprints.
fn sprint_after_respawn(offset: [f32; 3]) -> Vec<bool> {
    let world = VersionedFloor(1);
    let (mut physics, mut ticker) = walked_physics(1);
    let input = MovementInput {
        sprinting: true,
        ..forward_physics_input()
    };
    let run = physics.advance(Duration::from_millis(200), input, &world);
    let before_last = run.samples[run.samples.len() - 2].position;
    let position = std::array::from_fn(|axis| before_last[axis] + offset[axis]);
    crate::committed_control::CommittedGameplayState {
        movement: &mut ticker,
        physics: &mut physics,
        effects: &mut super::LocalMovementEffectTimeline::default(),
        speed: &mut super::LocalMovementSpeedAuthority::default(),
        session_generation: 7,
        dimension: 0,
        dimension_transfer_active: false,
    }
    .apply(
        client_world::CommittedControlEvent::Respawn {
            sequence: 1,
            respawn: protocol::RespawnEvent {
                position,
                state: 1,
                runtime_entity_id: 0,
            },
            resolved: client_world::ResolvedServerPosition {
                position,
                surface_anchor: None,
            },
        },
        &world,
        |_| {},
    );
    // The time of the frame the respawn arrived in runs no tick.
    (0..3)
        .flat_map(|_| {
            physics
                .advance(Duration::from_millis(50), input, &world)
                .samples
        })
        .map(|sample| sample.sprinting)
        .collect()
}

/// A respawn in the place the last move started from blocks the sprint for one tick, like a
/// teleport there.
#[test]
fn a_respawn_keeps_what_the_next_sprint_is_judged_by() {
    assert_eq!(sprint_after_respawn([0.0; 3]), [false, true]);
    assert_eq!(sprint_after_respawn([0.0, 0.0, 3.0]), [true, true]);
}

/// Water contact survives the stationary tick and selects the next liquid travel.
#[test]
fn snapped_teleport_samples_water_before_travel_resumes() {
    let (mut physics, _) = snapped_teleport(&TeleportWater);
    let target = physics.network_position().unwrap();
    let frame = physics.advance(
        Duration::from_millis(50),
        MovementInput::default(),
        &TeleportWater,
    );
    assert_eq!(frame.samples[0].position, target);
    assert_eq!(frame.samples[0].velocity, [0.0; 3]);
    assert!(physics.in_water());
    let next = physics.advance(
        Duration::from_millis(50),
        MovementInput::default(),
        &TeleportWater,
    );
    assert_eq!(next.samples[0].position, target);
    assert_eq!(next.samples[0].movement, [0.0; 3]);
    assert_eq!(next.samples[0].velocity, [0.0, -0.005, 0.0]);
}

/// Missing terrain defers the single skipped tick until prediction succeeds.
#[test]
fn snapped_teleport_keeps_travel_suppression_across_a_blocked_tick() {
    let (mut physics, _) = snapped_teleport(&VersionedFloor(1));
    let target = physics.network_position().unwrap();
    let blocked = physics.advance(
        Duration::from_millis(50),
        forward_physics_input(),
        &UnavailableWorld,
    );
    assert!(blocked.blocked.is_some());
    assert!(blocked.samples.is_empty());
    let frame = physics.advance(
        Duration::from_millis(100),
        forward_physics_input(),
        &VersionedFloor(1),
    );
    assert_eq!(frame.samples.len(), 2);
    assert_eq!(frame.samples[0].position, target);
    assert_eq!(frame.samples[0].velocity, [0.0; 3]);
    assert_ne!(frame.samples[1].position, target);
}

/// Floor recovery precedes resumed travel even within a multi-tick render frame.
#[test]
fn snapped_teleport_recovers_floor_overlap_before_catch_up_travel() {
    let world = VersionedFloor(1);
    let (mut physics, mut ticker) = walked_physics(4);
    let target = [0.5, 0.9 + protocol::PLAYER_NETWORK_OFFSET, 0.5];
    super::reconcile_move_player_teleport(&mut ticker, &mut physics, target, 0, true, &world)
        .unwrap();

    let frame = physics.advance(Duration::from_millis(150), MovementInput::default(), &world);
    assert_eq!(frame.samples.len(), 3);
    assert_eq!(frame.samples[0].position, target);
    let movements = frame.samples.iter().map(|sample| sample.movement);
    let [skipped, ejected, settled] = movements.collect::<Vec<_>>().try_into().unwrap();
    assert_eq!([skipped, settled], [[0.0; 3]; 2]);
    assert!((ejected[1] - 0.1).abs() < 1e-5);
    assert_eq!([ejected[0], ejected[2]], [0.0; 2]);
    assert!(frame.samples[1].vertical_collision);
    assert!(frame.samples[2].grounded_after_tick);
    assert!((physics.state().unwrap().position.y - 1.0).abs() < 1e-5);

    let expected = physics.state().cloned();
    let skipped_tick = frame.samples[0].tick;
    for sample in &frame.samples {
        ticker.enqueue_completed_physics(sample.clone()).unwrap();
    }
    let outcome = super::reconcile_physics_anchor(
        &mut ticker,
        &mut physics,
        super::PhysicsAnchor {
            network_position: target,
            tick: skipped_tick,
            on_ground: true,
            velocity: Some([0.0; 3]),
        },
        PhysicsCorrectionMode::ReplayIfRetained,
        &world,
    )
    .unwrap();
    assert!(matches!(
        outcome,
        PhysicsCorrectionOutcome::Replayed {
            replayed_ticks: 2,
            ..
        }
    ));
    assert_eq!(physics.state(), expected.as_ref());
    for sample in &frame.samples[1..] {
        let replayed = physics.sample_at(sample.tick).unwrap();
        assert_eq!(replayed.movement, sample.movement);
        assert_eq!(replayed.vertical_collision, sample.vertical_collision);
        assert_eq!(replayed.grounded_after_tick, sample.grounded_after_tick);
    }
}

/// Session reanchoring discards a teleport marker belonging to the old timeline.
#[test]
fn reanchoring_clears_pending_teleport_travel_suppression() {
    let (mut physics, _) = snapped_teleport(&VersionedFloor(1));
    let target = physics.network_position().unwrap();
    physics.reanchor_network_position(target, 200, false);
    let frame = physics.advance(
        Duration::from_millis(50),
        forward_physics_input(),
        &VersionedFloor(1),
    );
    assert_ne!(frame.samples[0].position, target);
    assert_ne!(frame.samples[0].velocity, [0.0; 3]);
}

/// A frame remembers that it started from a teleported player, so a rewind to it stands still
/// again, however many ticks have followed.
#[test]
fn a_rewind_repeats_the_stationary_tick_of_the_teleport_it_starts_from() {
    let world = VersionedFloor(1);
    for completed in 1..=2 {
        let (mut physics, mut ticker) = walked_physics(2);
        let elapsed = simulation_clock::TICK_DURATION * completed;
        physics.skip_next_travel_tick();
        for sample in physics
            .advance(elapsed, forward_physics_input(), &world)
            .samples
        {
            ticker.enqueue_completed_physics(sample).unwrap();
        }
        let target = [1.0, 10.0 + protocol::PLAYER_NETWORK_OFFSET, 0.0];
        super::reconcile_physics_anchor(
            &mut ticker,
            &mut physics,
            super::PhysicsAnchor {
                network_position: target,
                tick: 102,
                on_ground: false,
                velocity: Some([0.0; 3]),
            },
            PhysicsCorrectionMode::ReplayIfRetained,
            &world,
        )
        .unwrap();
        let mut expected = LocalPhysicsController::default();
        expected.reanchor_network_position(target, 102, false);
        expected.skip_next_travel_tick();
        expected.advance(elapsed, forward_physics_input(), &world);
        for tick in 103..103 + u64::from(completed) {
            let (actual, expected) = (physics.sample_at(tick), expected.sample_at(tick));
            assert_eq!(
                actual.map(|sample| (sample.position, sample.velocity)),
                expected.map(|sample| (sample.position, sample.velocity)),
                "completed={completed} tick={tick}"
            );
        }
    }
}

#[test]
fn a_teleport_lands_live_whatever_tick_it_names() {
    let world = VersionedFloor(1);
    for stamp in [0, 90, 102, 104, 109] {
        let (mut physics, mut ticker) = walked_physics(4);
        let target = [1.0, 2.620_01, 3.0];
        super::reconcile_move_player_teleport(
            &mut ticker,
            &mut physics,
            target,
            stamp,
            true,
            &world,
        )
        .unwrap();
        let landed = run_one_tick(&mut physics, &world);
        assert_eq!(landed.tick, 105);
        assert_eq!(landed.position, target, "stamp {stamp}");
        assert_eq!(landed.velocity, [0.0; 3]);
        assert!(landed.vertical_collision);

        let resumed = run_one_tick(&mut physics, &world);
        assert!((target[2] - resumed.position[2] - 0.098).abs() < 1.0e-6);
        assert!((resumed.velocity[2] + 0.053_508).abs() < 1.0e-6);
        assert_eq!(resumed.velocity[1], -0.078_4);
        assert!(!resumed.vertical_collision);
        assert!(run_one_tick(&mut physics, &world).vertical_collision);
    }
}

#[test]
fn a_teleport_clears_fall_distance() {
    for height in [12.0, 60.0] {
        let world = VersionedFloor(1);
        let mut physics = LocalPhysicsController::default();
        let start = [0.5, 40.0, 0.5];
        physics.reanchor_network_position(start, 100, false);
        let mut ticker = MovementTicker::default();
        ticker.reset(7, 100, start);
        ticker.set_source(MovementSource::Physics);
        for _ in 0..8 {
            let sample = run_one_tick(&mut physics, &world);
            ticker.enqueue_completed_physics(sample).unwrap();
        }
        assert!(physics.state().unwrap().fall_distance() > 0.0);
        super::reconcile_move_player_teleport(
            &mut ticker,
            &mut physics,
            [0.5, height + 20.0, 0.5],
            0,
            false,
            &world,
        )
        .unwrap();
        assert_eq!(physics.state().unwrap().fall_distance(), 0.0);
    }
}

#[test]
fn a_later_correction_replays_only_a_recorded_teleport() {
    let world = VersionedFloor(1);
    for (stamp, landed_tick) in [(0, None), (102, Some(103)), (104, None), (109, Some(104))] {
        let (mut physics, mut ticker) = walked_physics(4);
        let target = [1.0, 2.620_01, 3.0];
        super::reconcile_move_player_teleport(
            &mut ticker,
            &mut physics,
            target,
            stamp,
            true,
            &world,
        )
        .unwrap();
        let corrected = [0.0, 2.620_01, 6.0];
        super::reconcile_prediction_correction(
            &mut ticker,
            &mut physics,
            corrected,
            101,
            true,
            [0.0; 3],
            &world,
        )
        .unwrap()
        .unwrap();
        for tick in 102..=104 {
            let at_target = physics.sample_at(tick).unwrap().position == target;
            assert_eq!(
                at_target,
                landed_tick == Some(tick),
                "stamp {stamp}, tick {tick}"
            );
        }
        let state = physics.state().unwrap();
        assert_eq!(
            state.position.x,
            if landed_tick.is_some() { 1.0 } else { 0.0 }
        );
    }
}

#[test]
fn a_correction_after_a_teleport_keeps_its_stationary_tick() {
    let world = VersionedFloor(1);
    let target = [1.0, 2.620_01, 3.0];
    for stamp in [0, 103, 104] {
        let (mut physics, mut ticker) = walked_physics(4);
        super::reconcile_move_player_teleport(
            &mut ticker,
            &mut physics,
            target,
            stamp,
            true,
            &world,
        )
        .unwrap();
        super::reconcile_prediction_correction(
            &mut ticker,
            &mut physics,
            target,
            104,
            true,
            [0.0; 3],
            &world,
        )
        .unwrap();
        let landed = run_one_tick(&mut physics, &world);
        assert_eq!(landed.position, target, "stamp {stamp}");
        ticker.enqueue_completed_physics(landed).unwrap();
        super::settle_server_writes(&mut ticker, &mut physics, &world);

        let mut expected = LocalPhysicsController::default();
        expected.reanchor_network_position(target, 104, true);
        expected.skip_next_travel_tick();
        run_one_tick(&mut expected, &world);
        assert_eq!(
            physics.network_position(),
            expected.network_position(),
            "stamp {stamp}"
        );
        assert_eq!(
            run_one_tick(&mut physics, &world).position,
            run_one_tick(&mut expected, &world).position,
            "stamp {stamp}"
        );
    }
}

/// The rewind an earlier correction asked for takes the place of a teleport of the newest tick: the
/// player walks on from the corrected path and acknowledges the teleport there. Without a rewind
/// the player stands at the target.
#[test]
fn a_rewind_overrules_the_teleport_that_arrived_with_it() {
    let target = [1.0, 2.620_01, 3.0];
    for rewinds in [true, false] {
        // Another registry fails the replay.
        let world = VersionedFloor(if rewinds { 1 } else { 2 });
        let (mut physics, mut ticker) = walked_physics(4);
        let correction = super::PhysicsAnchor {
            network_position: [0.0, 2.620_01, 6.0],
            tick: 102,
            on_ground: true,
            velocity: Some([0.0; 3]),
        };
        assert_eq!(
            super::record_prediction_correction(&ticker, &mut physics, correction),
            Ok(true)
        );
        ticker.note_server_teleport(super::teleport_ack::ServerTeleportKind::MovePlayer);
        super::reconcile_move_player_teleport(&mut ticker, &mut physics, target, 104, true, &world)
            .unwrap();
        let outcome = super::settle_server_writes(&mut ticker, &mut physics, &world).unwrap();
        if rewinds {
            assert!(matches!(outcome, PhysicsCorrectionOutcome::Replayed { .. }));
            assert!(physics.sample_at(104).unwrap().position[2] > 5.0);
        } else {
            assert_eq!(outcome, PhysicsCorrectionOutcome::Snapped { tick: 104 });
            // The snap drops the time of the frame it ran in.
            let dropped = physics.advance(
                simulation_clock::TICK_DURATION,
                forward_physics_input(),
                &world,
            );
            assert!(dropped.samples.is_empty());
        }

        let landed = run_one_tick(&mut physics, &world);
        let place = landed.position;
        assert_eq!(landed.tick, 105);
        if rewinds {
            let before = physics.sample_at(104).unwrap().position;
            assert_eq!(place[0], 0.0);
            assert!(place[2] < before[2], "{place:?} after {before:?}");
        } else {
            assert_eq!((place, landed.velocity), (target, [0.0; 3]));
        }
        ticker.enqueue_completed_physics(landed).unwrap();
        let mut acknowledged = Vec::new();
        flush_player_auth_inputs(&mut ticker, 5, Some(evidence_context()), |_, packet| {
            let sample = protocol::player_auth_input_trace_sample(&packet).unwrap();
            if sample.flag_names.contains(&"HandledTeleport") {
                acknowledged.push((sample.tick, sample.position));
            }
            Ok::<_, &str>(())
        })
        .unwrap();
        assert_eq!(acknowledged, [(105, place)], "rewinds {rewinds}");
        assert_ne!(run_one_tick(&mut physics, &world).position, target);
    }
}

#[test]
fn an_impulse_after_a_teleport_survives_its_replay() {
    let world = VersionedFloor(1);
    let (mut physics, mut ticker) = walked_physics(4);
    let target = [1.0, 2.620_01, 3.0];
    super::reconcile_move_player_teleport(&mut ticker, &mut physics, target, 104, true, &world)
        .unwrap();
    physics.queue_server_motion([0.0, 0.4, 0.0], 104);
    for _ in 0..2 {
        let sample = run_one_tick(&mut physics, &world);
        ticker.enqueue_completed_physics(sample).unwrap();
    }
    let live = physics.state().cloned();
    assert!(live.as_ref().unwrap().position.y > 1.3);
    reconcile_timeline_rewind(&mut ticker, &mut physics, 102, &world).unwrap();
    assert_eq!(physics.state(), live.as_ref());
}

#[test]
fn queued_inputs_older_than_a_teleport_do_not_acknowledge_it() {
    let world = VersionedFloor(1);
    let (mut physics, mut ticker) = walked_physics(2);
    ticker.note_server_teleport(super::teleport_ack::ServerTeleportKind::MovePlayer);
    let target = [1.0, 2.620_01, 3.0];
    super::reconcile_move_player_teleport(&mut ticker, &mut physics, target, 102, true, &world)
        .unwrap();
    let sample = run_one_tick(&mut physics, &world);
    ticker.enqueue_completed_physics(sample).unwrap();
    let mut acknowledged = Vec::new();
    flush_player_auth_inputs(&mut ticker, 3, Some(evidence_context()), |_, packet| {
        let sample = protocol::player_auth_input_trace_sample(&packet).unwrap();
        acknowledged.push((
            sample.position == target,
            sample.flag_names.contains(&"HandledTeleport"),
        ));
        Ok::<_, &str>(())
    })
    .unwrap();
    assert_eq!(acknowledged, [(false, false), (false, false), (true, true)]);
}

#[test]
fn a_correction_of_the_current_tick_takes_effect_one_tick_later() {
    for rewind_history_size in [20, 0] {
        check_current_tick_correction(rewind_history_size);
    }
}

fn check_current_tick_correction(rewind_history_size: i32) {
    let world = VersionedFloor(1);
    let (mut physics, mut ticker) = walked_physics(4);
    physics.set_rewind_history_size(rewind_history_size);
    let (mut plain, _) = walked_physics(4);
    let corrected = [3.0, 2.620_01, 6.0];
    let outcome = super::reconcile_prediction_correction(
        &mut ticker,
        &mut physics,
        corrected,
        104,
        true,
        [0.0; 3],
        &world,
    )
    .unwrap();
    assert_eq!(outcome, None);
    let next = run_one_tick(&mut physics, &world);
    assert_eq!(next.position, run_one_tick(&mut plain, &world).position);
    ticker.enqueue_completed_physics(next).unwrap();

    super::settle_server_writes(&mut ticker, &mut physics, &world);
    let mut expected = LocalPhysicsController::default();
    expected.reanchor_network_position(corrected, 104, true);
    run_one_tick(&mut expected, &world);
    assert_eq!(physics.network_position(), expected.network_position());
    assert_eq!(
        run_one_tick(&mut physics, &world).position,
        run_one_tick(&mut expected, &world).position
    );
}
