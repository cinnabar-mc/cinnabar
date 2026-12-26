use super::*;
use crate::movement::{
    MovementSource, MovementTicker, PhysicsAuthorityFault, integration_tests::VersionedFloor,
    reconcile_timeline_rewind,
};

/// Leaves the last four ticks on the unsent queue.
fn predict(
    ticks: u64,
    motion: Option<(u64, [f32; 3])>,
) -> (LocalPhysicsController, MovementTicker) {
    let mut physics = LocalPhysicsController::default();
    physics.set_rewind_history_size(i32::from(MAX_REWIND_HISTORY_SIZE));
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 0, true);
    let mut ticker = MovementTicker::default();
    for tick in 1..=ticks {
        let input = MovementInput {
            strafe: if tick % 20 < 10 { 0.5 } else { -0.5 },
            ..Default::default()
        };
        let frame = physics.advance(simulation_clock::TICK_DURATION, input, &VersionedFloor(1));
        assert_eq!(frame.completed_ticks, 1, "{:?}", frame.blocked);
        if let Some((stamp, velocity)) = motion
            && stamp == tick
        {
            assert_eq!(physics.queue_server_motion(velocity, stamp), None);
        }
        if tick == ticks - 4 {
            ticker.reset(1, tick, frame.samples[0].position);
            ticker.set_source(MovementSource::Physics);
        } else if tick > ticks - 4 {
            ticker
                .enqueue_completed_physics(frame.samples[0].clone())
                .unwrap();
        }
    }
    (physics, ticker)
}

#[test]
fn full_window_replay_matches_on_time_states_and_unsent_packet_bytes() {
    let ticks = u64::from(MAX_REWIND_HISTORY_SIZE) + 7;
    let (mut late, mut ticker) = predict(ticks, None);
    let anchor = late.retained.history.oldest_tick().unwrap();
    let motion = [0.45, 0.0, -0.35];
    let (expected, on_time) = predict(ticks, Some((anchor, motion)));
    assert_eq!(late.queue_server_motion(motion, anchor), Some(anchor));
    let outcome =
        reconcile_timeline_rewind(&mut ticker, &mut late, anchor, &VersionedFloor(1)).unwrap();
    assert_eq!(
        outcome,
        PhysicsCorrectionOutcome::Replayed {
            corrected_tick: anchor,
            replayed_ticks: usize::from(MAX_REWIND_HISTORY_SIZE) - 1,
        }
    );
    for tick in anchor..=ticks {
        assert_eq!(
            late.retained.history.state_at(tick),
            expected.retained.history.state_at(tick),
            "tick {tick}"
        );
    }
    assert_eq!(late.state(), expected.state());
    let packets = |ticker: &MovementTicker| {
        ticker
            .pending_snapshots()
            .into_iter()
            .map(|snapshot| {
                protocol::encode(&protocol::player_auth_input(snapshot).unwrap()).unwrap()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(ticker.pending_count(), 4);
    assert_eq!(packets(&ticker), packets(&on_time));
}

#[test]
fn rollback_restores_replay_changes_and_keeps_new_live_input() {
    let (mut physics, _) = predict(12, None);
    physics.note_edit(8, Edit::Rewinds);
    let restore = physics.replay_rollback(10, Some(7));
    let before = physics.clone();
    physics.retained.sample_history.back_mut().unwrap().position[0] += 1.0;
    physics.postpone_rewind();
    physics.jump.processed_jump_arc_active = !before.jump.processed_jump_arc_active;
    physics.jump.jump_edge_pending = true;
    physics.clock.accumulated_seconds = 0.012;
    physics.easing.eased_rotation = Some([10.0, 20.0]);
    physics.view.previous_position.x += 2.0;
    restore(&mut physics);
    assert_eq!(
        physics.retained.sample_history,
        before.retained.sample_history
    );
    assert_eq!(physics.due_rewind(), Some(8));
    assert_eq!(
        physics.jump.processed_jump_arc_active,
        before.jump.processed_jump_arc_active
    );
    assert!(physics.jump.jump_edge_pending);
    assert_eq!(physics.clock.accumulated_seconds, 0.012);
    assert_eq!(physics.easing.eased_rotation, before.easing.eased_rotation);
    assert_eq!(
        physics.view.previous_position,
        before.view.previous_position
    );
}

#[test]
fn queue_rejection_restores_the_suffix_and_leaves_the_edit_due() {
    let (mut physics, mut ticker) = predict(12, None);
    let wrong = VersionedFloor(2).registry_identity();
    ticker
        .queues
        .outbox
        .back_mut()
        .unwrap()
        .world_identity
        .registry = wrong;
    let queued = ticker.pending_snapshots();
    let tick = physics.queue_server_motion([0.4, 0.2, 0.0], 9).unwrap();
    let before = physics.clone();
    assert_eq!(
        reconcile_timeline_rewind(&mut ticker, &mut physics, tick, &VersionedFloor(1)),
        Err(PhysicsAuthorityFault::PendingWorldIdentityMismatch { tick: 12 })
    );
    assert_eq!(ticker.pending_snapshots(), queued);
    assert_eq!(physics.state(), before.state());
    assert_eq!(physics.retained.history, before.retained.history);
    assert_eq!(
        physics.retained.sample_history,
        before.retained.sample_history
    );
    for (actual, original) in physics
        .retained
        .controller_history
        .iter()
        .zip(&before.retained.controller_history)
    {
        assert_eq!(actual.position_before_tick, original.position_before_tick);
        assert_eq!(actual.entry_velocity, original.entry_velocity);
        assert_eq!(actual.input, original.input);
    }
    assert_eq!(physics.edit_before(11), Some(tick));
    ticker
        .queues
        .outbox
        .back_mut()
        .unwrap()
        .world_identity
        .registry = VersionedFloor(1).registry_identity();
    let outcome =
        reconcile_timeline_rewind(&mut ticker, &mut physics, 11, &VersionedFloor(1)).unwrap();
    assert_eq!(
        outcome,
        PhysicsCorrectionOutcome::Replayed {
            corrected_tick: tick,
            replayed_ticks: 3
        }
    );
    assert_ne!(physics.network_position(), before.network_position());
}
