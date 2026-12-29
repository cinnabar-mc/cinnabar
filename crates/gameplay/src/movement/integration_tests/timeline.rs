// Tick-stamped authoritative updates entering the rewind timeline.

fn walked_physics(ticks: u64) -> (LocalPhysicsController, MovementTicker) {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 100, [0.0, 2.620_01, 0.0]);
    ticker.set_source(MovementSource::Physics);
    for _ in 0..ticks {
        let sample = run_one_tick(&mut physics, &VersionedFloor(1));
        ticker.enqueue_completed_physics(sample).unwrap();
    }
    (physics, ticker)
}

/// Delayed knockback must rewind to its tick instead of waiting for a coincidental replay.
#[test]
fn delayed_server_motion_rewinds_to_its_tick_and_matches_on_time_delivery() {
    let motion = [0.45, 0.42, -0.35];
    let (mut on_time, _) = walked_physics(2);
    assert_eq!(on_time.queue_server_motion(motion, 102), None);
    run_one_tick(&mut on_time, &VersionedFloor(1));
    run_one_tick(&mut on_time, &VersionedFloor(1));

    let (mut delayed, mut ticker) = walked_physics(4);
    assert_eq!(delayed.queue_server_motion(motion, 102), Some(102));
    let outcome =
        reconcile_timeline_rewind(&mut ticker, &mut delayed, 102, &VersionedFloor(1)).unwrap();
    assert_eq!(
        outcome,
        PhysicsCorrectionOutcome::Replayed {
            corrected_tick: 102,
            replayed_ticks: 2,
        }
    );
    assert_replayed_state(&delayed, &on_time);
    let pending: Vec<_> = ticker
        .pending_samples()
        .iter()
        .map(|pending| pending.snapshot.position)
        .collect();
    assert_eq!(
        pending.last(),
        delayed.network_position().as_ref(),
        "unsent samples carry the replayed knockback"
    );
}

#[test]
fn stale_server_motion_clamps_to_the_oldest_retained_frame() {
    let (mut physics, _) = walked_physics(3);
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 200, true);
    for _ in 0..3 {
        run_one_tick(&mut physics, &VersionedFloor(1));
    }
    assert_eq!(
        physics.queue_server_motion([0.1, 0.0, 0.0], 150),
        Some(201),
        "older than history: rewind from the oldest retained frame"
    );
}

#[test]
fn current_and_future_server_motion_apply_to_live_state() {
    let (mut physics, _) = walked_physics(2);
    assert_eq!(physics.queue_server_motion([0.3, 0.0, 0.0], 102), None);
    assert_eq!(physics.state().unwrap().velocity.x, f64::from(0.3_f32));
    assert_eq!(physics.queue_server_motion([-0.2, 0.0, 0.0], 150), None);
    assert_eq!(physics.state().unwrap().velocity.x, f64::from(-0.2_f32));
}

fn run_tick_with(physics: &mut LocalPhysicsController, input: MovementInput) {
    let frame = physics.advance(Duration::from_millis(50), input, &VersionedFloor(1));
    assert_eq!(frame.completed_ticks, 1, "{:?}", frame.blocked);
}

/// Ticks replayed after a delayed movement-speed attribute run at its speed from its stamp on.
#[test]
fn delayed_movement_speed_rewinds_to_its_tick_and_matches_on_time_delivery() {
    let faster = MovementInput {
        movement_speed: Some(0.2),
        ..forward_physics_input()
    };
    let (mut on_time, _) = walked_physics(2);
    run_tick_with(&mut on_time, faster);
    run_tick_with(&mut on_time, faster);

    let (mut delayed, mut ticker) = walked_physics(4);
    assert_eq!(
        delayed.retime_movement_speed(
            102,
            crate::movement::MovementSpeedUpdate::Attribute(attribute(0.2, 0.2, None))
        ),
        Some(102)
    );
    reconcile_timeline_rewind(&mut ticker, &mut delayed, 102, &VersionedFloor(1)).unwrap();
    assert_replayed_state(&delayed, &on_time);
    assert_eq!(
        delayed.retime_movement_speed(
            102,
            crate::movement::MovementSpeedUpdate::Attribute(attribute(0.2, 0.2, None))
        ),
        None,
        "a repeated value changes nothing and needs no replay"
    );
}

#[test]
fn live_and_stale_movement_speed_stamps_leave_retained_inputs_alone() {
    let (mut physics, _) = walked_physics(3);
    assert_eq!(
        physics.retime_movement_speed(
            0,
            crate::movement::MovementSpeedUpdate::Attribute(attribute(0.2, 0.2, None))
        ),
        None
    );
    assert_eq!(
        physics.retime_movement_speed(
            103,
            crate::movement::MovementSpeedUpdate::Attribute(attribute(0.2, 0.2, None))
        ),
        None
    );
    assert_eq!(
        physics.retime_movement_speed(
            50,
            crate::movement::MovementSpeedUpdate::Attribute(attribute(0.2, 0.2, None))
        ),
        None
    );
}

#[test]
fn empty_modifier_server_sprint_runs_at_one_boost_and_custom_speed_survives() {
    fn ground_speed(current: f32, sprinting: bool) -> f64 {
        let (mut physics, _) = walked_physics(0);
        let mut authority =
            crate::movement::speed_authority::LocalMovementSpeedAuthority::default();
        authority.begin_session(7, 0);
        assert!(authority.apply(7, 1, 0, attribute(f64::from(current), current, None)));
        authority.adopt_server_sprinting(Some(sprinting));
        let mut speed = 0.0;
        for _ in 0..40 {
            authority.set_sprinting(sprinting);
            let input = MovementInput {
                sprinting,
                movement_speed: authority.prediction_speed(),
                ..forward_physics_input()
            };
            let before = physics.state().unwrap().position;
            run_tick_with(&mut physics, input);
            let movement = physics.state().unwrap().position - before;
            speed = movement.x.hypot(movement.z) * f64::from(simulation_clock::TICKS_PER_SECOND);
        }
        speed
    }
    let walking = ground_speed(0.1, false);
    let sprinting = ground_speed(0.13, true);
    assert!((walking - 4.3173).abs() < 0.001, "{walking}");
    assert!((sprinting - 5.6125).abs() < 0.001, "{sprinting}");
    assert!((sprinting / walking - sim::SPRINT_SPEED_MULTIPLIER).abs() < 0.0001);
    let custom = ground_speed(0.12, false);
    assert!((custom / walking - f64::from(0.12_f32 / 0.1_f32)).abs() < 0.0001);
}

#[test]
fn delayed_effective_speed_replays_only_sprint_edges_after_its_stamp() {
    let (mut physics, _) = walked_physics(0);
    for sprinting in [true, true, false, false, true] {
        run_tick_with(&mut physics, sprinting_input(sprinting));
    }
    assert_eq!(
        physics.queue_server_motion([0.3, 0.2, -0.1], 102),
        Some(102)
    );
    let edit = attribute(f64::from(0.13_f32), 0.1, None);
    assert_eq!(
        physics.retime_movement_speed(101, crate::movement::MovementSpeedUpdate::Attribute(edit)),
        Some(101)
    );
    let speed = physics.latest_movement_speed().unwrap();
    // Re-entry recalculates from packet default after the empty-modifier stop.
    assert_eq!(
        speed.prediction_speed(),
        Some(crate::test_support::pre_sprint_speed(
            0.1 * sim::SPRINT_SPEED_MULTIPLIER as f32
        ))
    );
}

fn sprinting_input(sprinting: bool) -> MovementInput {
    MovementInput {
        sprinting,
        ..forward_physics_input()
    }
}

fn flags(
    update: impl FnOnce(&mut client_world::MovementFlagUpdate),
) -> client_world::MovementFlagUpdate {
    let mut flags = client_world::MovementFlagUpdate::default();
    update(&mut flags);
    flags
}

/// A server sprint stop applies from its tick through replay and reaches the live latch.
#[test]
fn delayed_sprint_stop_rewinds_to_its_tick_and_is_adopted_live() {
    let stop = flags(|flags| flags.sprinting = Some(false));
    let (mut on_time, _) = walked_physics(0);
    for index in 0..4 {
        if index == 2 {
            assert_eq!(on_time.apply_server_movement_flags(102, stop), None);
        }
        run_tick_with(&mut on_time, sprinting_input(index < 2));
    }
    let (mut delayed, mut ticker) = walked_physics(0);
    for index in 0..4 {
        let frame = delayed.advance(
            Duration::from_millis(50),
            sprinting_input(index < 2),
            &VersionedFloor(1),
        );
        ticker
            .enqueue_completed_physics(frame.samples[0].clone())
            .unwrap();
    }
    assert_eq!(delayed.apply_server_movement_flags(102, stop), Some(102));
    reconcile_timeline_rewind(&mut ticker, &mut delayed, 102, &VersionedFloor(1)).unwrap();
    assert_replayed_state(&delayed, &on_time);
    assert_eq!(delayed.latest_sneak_sprint(), Some((false, false)));
    let adopted = delayed.take_server_control_flags().unwrap();
    assert_eq!(adopted.sprinting, Some(false));
    assert_eq!(adopted.sneaking, None);
}

#[test]
fn a_redundant_flag_echo_changes_nothing() {
    let (mut physics, _) = walked_physics(0);
    for _ in 0..3 {
        run_tick_with(&mut physics, sprinting_input(true));
    }
    let before = physics.state().cloned();
    let echo = flags(|flags| {
        flags.sprinting = Some(true);
        flags.sneaking = Some(false);
    });
    assert_eq!(physics.apply_server_movement_flags(102, echo), None);
    assert_eq!(physics.state().cloned(), before);
    assert_eq!(physics.take_server_control_flags(), None);
}

/// A stop that differs from what the tick after its stamp started with is written live, as in
/// vanilla.
#[test]
fn a_stop_older_than_the_live_sprint_is_written_live() {
    let (mut physics, _) = walked_physics(0);
    for _ in 0..4 {
        run_tick_with(&mut physics, sprinting_input(true));
    }
    let stop = flags(|flags| flags.sprinting = Some(false));
    assert_eq!(physics.apply_server_movement_flags(101, stop), Some(101));
    assert_eq!(
        physics
            .take_server_control_flags()
            .and_then(|flags| flags.sprinting),
        Some(false)
    );
}

#[test]
fn a_server_glide_clear_ends_the_retained_glide_and_the_live_mode() {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 50.620_01, 0.0], 100, false);
    let context = PhysicsSampleContext {
        mode_intent: super::ModeIntent {
            elytra_ready: true,
            ..super::ModeIntent::default()
        },
        ..PhysicsSampleContext::default()
    };
    for jumping in [false, true, false, false] {
        let input = MovementInput {
            jumping,
            ..MovementInput::default()
        };
        let frame = physics.advance_with_context(
            Duration::from_millis(50),
            input,
            context,
            &VersionedFloor(1),
        );
        assert_eq!(frame.completed_ticks, 1);
    }
    assert_eq!(physics.mode(), sim::MovementMode::Gliding);
    let clear = flags(|flags| flags.gliding = Some(false));
    assert_eq!(physics.apply_server_movement_flags(102, clear), Some(102));
    assert_eq!(physics.mode(), sim::MovementMode::Walking);
}

#[test]
fn an_unstamped_flag_update_applies_live() {
    let (mut physics, _) = walked_physics(0);
    run_tick_with(&mut physics, sprinting_input(true));
    let stop = flags(|flags| flags.sprinting = Some(false));
    assert_eq!(physics.apply_server_movement_flags(0, stop), None);
    assert_eq!(
        physics
            .take_server_control_flags()
            .and_then(|flags| flags.sprinting),
        Some(false)
    );
}

#[test]
fn start_game_rewind_history_size_follows_the_vanilla_initializer() {
    let mut physics = LocalPhysicsController::default();
    for (wire, expected) in [(20, 20), (0, 1), (65_536, 1), (5_000, 1_000), (-1, 1_000)] {
        physics.set_rewind_history_size(wire);
        assert_eq!(physics.history_capacity(), expected, "wire {wire}");
    }
}

/// A server window longer than the outbox must still replay from its oldest tick.
#[test]
fn a_server_window_longer_than_the_outbox_retains_and_replays_every_tick() {
    let mut physics = LocalPhysicsController::default();
    physics.set_rewind_history_size(40);
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 100, [0.0, 2.620_01, 0.0]);
    ticker.set_source(MovementSource::Physics);
    for _ in 0..45 {
        let sample = run_one_tick(&mut physics, &VersionedFloor(1));
        ticker.enqueue_completed_physics(sample).unwrap();
        ticker.pop_pending().unwrap();
    }
    assert_eq!(physics.history_len(), 40);
    let oldest = 106;
    let outcome = reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        [0.5, 2.620_01, 0.0],
        oldest,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &VersionedFloor(1),
    )
    .unwrap();
    assert_eq!(
        outcome,
        PhysicsCorrectionOutcome::Replayed {
            corrected_tick: oldest,
            replayed_ticks: 39,
        }
    );
}

#[test]
fn a_nearby_teleport_keeps_history_and_a_distant_one_clears_it() {
    let (mut physics, mut ticker) = walked_physics(4);
    for (target, history) in [([1.0, 2.620_01, 1.0], 4), ([40.0, 2.620_01, 1.0], 0)] {
        let outcome = crate::movement::reconcile_move_player_teleport(
            &mut ticker,
            &mut physics,
            target,
            102,
            true,
            &VersionedFloor(1),
        )
        .unwrap();
        assert_eq!(outcome, PhysicsCorrectionOutcome::Snapped { tick: 104 });
        assert_eq!(physics.network_position(), Some(target));
        assert_eq!(physics.history_len(), history);
    }
}

#[test]
fn an_impulse_stamped_ahead_belongs_to_the_current_frame_in_a_replay() {
    let motion = [0.0, 0.4, 0.0];
    let (mut physics, mut ticker) = walked_physics(4);
    assert_eq!(physics.queue_server_motion(motion, 109), None);
    let (mut expected, mut expected_ticker) = walked_physics(4);
    assert_eq!(expected.queue_server_motion(motion, 103), Some(103));

    for (physics, ticker) in [
        (&mut physics, &mut ticker),
        (&mut expected, &mut expected_ticker),
    ] {
        reconcile_timeline_rewind(ticker, physics, 102, &VersionedFloor(1)).unwrap();
    }
    assert_eq!(physics.state(), expected.state());
}

#[test]
fn an_item_use_modifier_slows_the_simulated_walk() {
    let walk = physics_movement_input([0.0, 1.0], 180.0, true, false, false, false, None);
    let drawing = physics_movement_input([0.0, 1.0], 180.0, true, false, false, false, Some(0.35));
    let (mut plain, _) = walked_physics(0);
    let (mut slowed, _) = walked_physics(0);
    for _ in 0..5 {
        run_tick_with(&mut plain, walk);
        run_tick_with(&mut slowed, drawing);
    }
    let travel = |physics: &LocalPhysicsController| physics.state().unwrap().position.z.abs();
    assert!(
        travel(&slowed) < travel(&plain) * 0.5,
        "{} vs {}",
        travel(&slowed),
        travel(&plain)
    );
}

#[test]
fn server_motion_of_any_size_is_adopted_and_prediction_keeps_running() {
    for (motion, travelled) in [([0.0, 200.0, 0.0], 16.0), ([0.0, 1.0e6, 0.0], 0.0)] {
        let (mut physics, _) = walked_physics(1);
        let start = physics.state().unwrap().position.y;
        assert_eq!(physics.queue_server_motion(motion, 0), None);
        assert_eq!(physics.state().unwrap().velocity.y, f64::from(motion[1]));
        let frame = physics.advance(
            Duration::from_millis(50),
            MovementInput::default(),
            &VersionedFloor(1),
        );
        assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
        let moved = physics.state().unwrap().position.y - start;
        assert!((moved - travelled).abs() < 1.0e-5, "moved {moved}");
        assert!(physics.state().unwrap().velocity.y > f64::from(motion[1]) * 0.9);
    }
}

fn air_drag(current: f32) -> client_world::MovementModifiers {
    client_world::MovementModifiers {
        air_drag: Some(current),
        ..Default::default()
    }
}

fn vertical_input(vertical_physics: sim::VerticalPhysics) -> MovementInput {
    MovementInput {
        vertical_physics,
        ..forward_physics_input()
    }
}

/// A delayed `HasGravity` clear stops gravity from its tick through replay.
#[test]
fn delayed_gravity_clear_rewinds_to_its_tick_and_matches_on_time_delivery() {
    let weightless = sim::VerticalPhysics {
        has_gravity: false,
        ..sim::VerticalPhysics::default()
    };
    let (mut on_time, _) = walked_physics(2);
    run_tick_with(&mut on_time, vertical_input(weightless));
    run_tick_with(&mut on_time, vertical_input(weightless));

    let (mut delayed, mut ticker) = walked_physics(4);
    assert_ne!(delayed.state(), on_time.state());
    let clear = flags(|flags| flags.has_gravity = Some(false));
    assert_eq!(delayed.apply_server_movement_flags(102, clear), Some(102));
    reconcile_timeline_rewind(&mut ticker, &mut delayed, 102, &VersionedFloor(1)).unwrap();
    assert_replayed_state(&delayed, &on_time);
    assert_eq!(delayed.state().unwrap().velocity.y, 0.0);
    let echo = flags(|flags| flags.has_gravity = Some(false));
    assert_eq!(delayed.apply_server_movement_flags(102, echo), None);
}

/// A delayed air-drag modifier applies from its tick through replay, not from arrival.
#[test]
fn delayed_air_drag_modifier_rewinds_to_its_tick_and_matches_on_time_delivery() {
    let doubled = sim::VerticalPhysics {
        air_drag_modifier: Some(2.0),
        ..sim::VerticalPhysics::default()
    };
    let (mut on_time, _) = walked_physics(2);
    run_tick_with(&mut on_time, vertical_input(doubled));
    run_tick_with(&mut on_time, vertical_input(doubled));

    let (mut delayed, mut ticker) = walked_physics(4);
    assert_ne!(delayed.state(), on_time.state());
    assert_eq!(
        delayed.retime_movement_modifiers(102, air_drag(2.0)),
        Some(102)
    );
    reconcile_timeline_rewind(&mut ticker, &mut delayed, 102, &VersionedFloor(1)).unwrap();
    assert_replayed_state(&delayed, &on_time);
    assert_eq!(
        delayed.retime_movement_modifiers(102, air_drag(2.0)),
        None,
        "a repeated value changes nothing and needs no replay"
    );
    assert_eq!(delayed.retime_movement_modifiers(0, air_drag(3.0)), None);
    assert_eq!(delayed.retime_movement_modifiers(150, air_drag(3.0)), None);
}

#[test]
fn delayed_friction_and_bounciness_rewind_to_their_tick() {
    let modified = sim::VerticalPhysics {
        friction_modifier: Some(0.5),
        bounciness: Some(0.25),
        ..sim::VerticalPhysics::default()
    };
    let (mut on_time, _) = walked_physics(2);
    run_tick_with(&mut on_time, vertical_input(modified));
    run_tick_with(&mut on_time, vertical_input(modified));

    let (mut delayed, mut ticker) = walked_physics(4);
    assert_ne!(delayed.state(), on_time.state());
    let modifiers = client_world::MovementModifiers {
        friction: Some(0.5),
        bounciness: Some(0.25),
        ..Default::default()
    };
    assert_eq!(delayed.retime_movement_modifiers(102, modifiers), Some(102));
    reconcile_timeline_rewind(&mut ticker, &mut delayed, 102, &VersionedFloor(1)).unwrap();
    assert_replayed_state(&delayed, &on_time);
}

/// A later update with the same stamp replaces the earlier one in replay and sync.
#[test]
fn same_tick_server_updates_replay_the_latest_value() {
    let tripled = sim::VerticalPhysics {
        air_drag_modifier: Some(3.0),
        ..sim::VerticalPhysics::default()
    };
    let (mut on_time, _) = walked_physics(2);
    run_tick_with(&mut on_time, vertical_input(tripled));
    run_tick_with(&mut on_time, vertical_input(tripled));

    let (mut delayed, mut ticker) = walked_physics(4);
    assert_eq!(
        delayed.retime_movement_modifiers(102, air_drag(2.0)),
        Some(102)
    );
    assert_eq!(
        delayed.retime_movement_modifiers(102, air_drag(3.0)),
        Some(102)
    );
    reconcile_timeline_rewind(&mut ticker, &mut delayed, 102, &VersionedFloor(1)).unwrap();
    assert_replayed_state(&delayed, &on_time);

    let (untouched, _) = walked_physics(4);
    let (mut restored, mut ticker) = walked_physics(4);
    let clear = flags(|flags| flags.has_gravity = Some(false));
    let restore = flags(|flags| flags.has_gravity = Some(true));
    assert_eq!(restored.apply_server_movement_flags(102, clear), Some(102));
    assert_eq!(
        restored.apply_server_movement_flags(102, restore),
        Some(102)
    );
    reconcile_timeline_rewind(&mut ticker, &mut restored, 102, &VersionedFloor(1)).unwrap();
    assert_eq!(restored.state(), untouched.state());
}

/// One event a glide test applies before simulating the tick after `at`.
#[derive(Clone, Copy)]
enum BoostEvent {
    Rocket {
        at: u64,
    },
    Server {
        at: u64,
        stamp: u64,
        span: super::BoostSpan,
    },
}

/// Glides from a jump press at height, applying boost events on the ticks they name.
fn glide_with_events(
    ticks: u64,
    events: &[BoostEvent],
) -> (LocalPhysicsController, MovementTicker) {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 50.620_01, 0.0], 100, false);
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 100, [0.0, 50.620_01, 0.0]);
    ticker.set_source(MovementSource::Physics);
    let context = PhysicsSampleContext {
        pitch: 20.0,
        mode_intent: super::ModeIntent {
            elytra_ready: true,
            ..super::ModeIntent::default()
        },
        ..PhysicsSampleContext::default()
    };
    for index in 0..ticks {
        let tick = physics.state().unwrap().tick;
        for event in events {
            match *event {
                BoostEvent::Rocket { at } if at == tick => physics.predict_rocket_boost(tick + 1),
                BoostEvent::Server { at, stamp, span } if at == tick => {
                    if let Some(rewind) =
                        physics.record_server_boost(super::MovementBoost::Glide, stamp, span)
                    {
                        reconcile_timeline_rewind(
                            &mut ticker,
                            &mut physics,
                            rewind,
                            &VersionedFloor(1),
                        )
                        .unwrap();
                    }
                }
                _ => {}
            }
        }
        let input = MovementInput {
            jumping: index == 1,
            ..MovementInput::default()
        };
        let frame = physics.advance_with_context(
            Duration::from_millis(50),
            input,
            context,
            &VersionedFloor(1),
        );
        assert_eq!(frame.completed_ticks, 1, "{:?}", frame.blocked);
        for sample in frame.samples {
            ticker.enqueue_completed_physics(sample).unwrap();
        }
    }
    (physics, ticker)
}

fn glide_history(physics: &LocalPhysicsController) -> Vec<(u64, bool, sim::PlayerState)> {
    physics.retained_glide()
}

/// Replays all retained ticks and checks they match what live prediction simulated, tick for tick,
/// with every lane following the boost timeline.
fn assert_replay_matches_live(physics: &mut LocalPhysicsController) {
    let live = glide_history(physics);
    for (tick, lane, _) in &live {
        assert_eq!(
            *lane,
            physics.boosted(super::MovementBoost::Glide, *tick),
            "tick {tick}"
        );
    }
    let oldest = physics.oldest_retained_tick().unwrap();
    physics
        .replay_retained_from(oldest, &VersionedFloor(1))
        .unwrap();
    assert_eq!(glide_history(physics), live);
}

fn boosted_ticks(physics: &LocalPhysicsController, ticks: std::ops::Range<u64>) -> Vec<u64> {
    ticks
        .filter(|tick| physics.boosted(super::MovementBoost::Glide, *tick))
        .collect()
}

/// A rocket fired before a tick boosts that tick live, and replay keeps it.
#[test]
fn a_rocket_boosts_its_first_tick_live_and_in_replay() {
    let (mut physics, _) = glide_with_events(8, &[BoostEvent::Rocket { at: 104 }]);
    assert_eq!(physics.mode(), sim::MovementMode::Gliding);
    let lanes: Vec<(u64, bool)> = glide_history(&physics)
        .into_iter()
        .map(|(tick, lane, _)| (tick, lane))
        .filter(|(tick, _)| (104..=105).contains(tick))
        .collect();
    assert_eq!(lanes, [(104, false), (105, true)]);
    assert_replay_matches_live(&mut physics);
}

/// A rocket that has stopped boosting live still boosts its retained ticks in replay.
#[test]
fn an_expired_rocket_still_boosts_its_retained_ticks_in_replay() {
    let (mut physics, _) = glide_with_events(28, &[BoostEvent::Rocket { at: 102 }]);
    assert_eq!(
        boosted_ticks(&physics, 100..130),
        (103..123).collect::<Vec<_>>()
    );
    assert_replay_matches_live(&mut physics);
}

/// A delayed server boost for the first of two rockets keeps the second rocket's boost.
#[test]
fn a_delayed_older_rocket_boost_keeps_the_newer_rocket() {
    let span = super::BoostSpan::Ticks(20);
    let events = [
        BoostEvent::Rocket { at: 100 },
        BoostEvent::Rocket { at: 120 },
        BoostEvent::Server {
            at: 125,
            stamp: 100,
            span,
        },
    ];
    let (mut physics, _) = glide_with_events(30, &events);
    assert_eq!(
        boosted_ticks(&physics, 100..150),
        (101..141).collect::<Vec<_>>()
    );
    assert_replay_matches_live(&mut physics);
}

/// A boost stamped at the largest tick applies live instead of overflowing.
#[test]
fn a_boost_stamped_at_the_last_tick_applies_live() {
    let span = super::BoostSpan::Ticks(5);
    let (mut physics, _) = glide_with_events(6, &[]);
    assert_eq!(
        physics.record_server_boost(super::MovementBoost::Glide, u64::MAX, span),
        None
    );
}

/// A delayed firework boost rewinds to its stamp and matches on-time delivery.
#[test]
fn delayed_glide_boost_rewinds_to_its_tick_and_matches_on_time_delivery() {
    let span = super::BoostSpan::Ticks(5);
    let (on_time, _) = glide_with_events(
        10,
        &[BoostEvent::Server {
            at: 103,
            stamp: 103,
            span,
        }],
    );
    let (mut delayed, mut ticker) = glide_with_events(6, &[]);
    assert_eq!(delayed.mode(), sim::MovementMode::Gliding);
    assert_eq!(
        delayed.record_server_boost(super::MovementBoost::Glide, 103, span),
        Some(103)
    );
    reconcile_timeline_rewind(&mut ticker, &mut delayed, 103, &VersionedFloor(1)).unwrap();
    let replayed = glide_history(&delayed);
    let live = glide_history(&on_time);
    assert_eq!(replayed[..], live[..replayed.len()]);
    assert_eq!(
        boosted_ticks(&delayed, 100..120),
        (104..109).collect::<Vec<_>>()
    );
    assert_eq!(
        delayed.record_server_boost(super::MovementBoost::Glide, 103, span),
        None,
        "a restated boost replays nothing"
    );
    assert_replay_matches_live(&mut delayed);
}

/// A delayed liquid speed attribute rewrites the retained inputs after its stamp once.
#[test]
fn delayed_liquid_movement_speeds_rewrite_retained_inputs_once() {
    let (mut physics, _) = walked_physics(4);
    let speeds = super::speed_authority::LiquidMovementSpeeds {
        underwater: Some(0.05),
        lava: None,
    };
    assert_eq!(
        physics.retime_liquid_movement_speeds(102, speeds),
        Some(102)
    );
    assert_eq!(physics.retime_liquid_movement_speeds(102, speeds), None);
    assert_eq!(
        physics.retime_liquid_movement_speeds(104, speeds),
        None,
        "a current stamp applies live"
    );
}

/// A replay turns with the view its first tick recorded: camera jitter between the ticks that
/// follow is too small to have been recorded, so they replay as if the view had held still.
#[test]
fn a_replay_keeps_its_first_view_through_camera_jitter() {
    const STEADY: f64 = -31.003_433;
    const JITTER: f64 = -31.003_418;
    let walk = |yaws: [f64; 5]| {
        let (mut physics, mut ticker) = walked_physics(0);
        let samples: Vec<_> = yaws
            .into_iter()
            .map(|yaw_degrees| {
                let input = MovementInput {
                    yaw_degrees,
                    ..forward_physics_input()
                };
                let frame = physics.advance(Duration::from_millis(50), input, &VersionedFloor(1));
                let sample = frame.samples[0].clone();
                ticker.enqueue_completed_physics(sample.clone()).unwrap();
                sample
            })
            .collect();
        // Both walks replay from the same anchor, which rounds the first tick to the wire.
        reconcile_candidate_physics_correction(
            &mut ticker,
            &mut physics,
            samples[0].position,
            samples[0].tick,
            samples[0].grounded_after_tick,
            PhysicsCorrectionMode::ReplayIfRetained,
            &VersionedFloor(1),
        )
        .unwrap();
        physics.state().unwrap().clone()
    };
    let held = walk([STEADY, JITTER, JITTER, JITTER, JITTER]);
    let jittered = walk([STEADY, JITTER, STEADY, JITTER, STEADY]);
    assert_eq!(jittered.position, held.position);
    assert_eq!(jittered.velocity, held.velocity);
}
