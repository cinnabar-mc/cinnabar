/// Samples one forward movement frame at the gameplay coordinator boundary.
fn speed_frame(sprint: semantic_input::ActionPhase) -> super::PhysicsFrameInput {
    super::PhysicsFrameInput {
        delta: Duration::from_millis(50),
        now: Duration::from_secs(1),
        active: true,
        input_authority_released: false,
        resolved_movement: false,
        movement_override: false,
        movement: [0.0, 1.0],
        raw_movement: [0.0, 1.0],
        analogue_movement: [0.0, 1.0],
        movement_buttons: semantic_input::MovementButtons {
            forward: true,
            ..Default::default()
        },
        touch_steering: false,
        yaw: -180.0,
        pitch: 0.0,
        camera_orientation: [0.0, 0.0, -1.0],
        interaction_aim: None,
        assisted_aim: None,
        input_mode: PlayerInputMode::Mouse,
        jump: Default::default(),
        sprint,
        sneak: Default::default(),
        toggle_sprint: false,
        always_sprint: false,
        fly_up_slow: Default::default(),
        fly_down_slow: Default::default(),
        touch_auto_jump: false,
        toggle_sneak: false,
        facts: Default::default(),
        item_use_modifier: None,
        hold: None,
    }
}

#[test]
fn loading_and_spawn_search_share_stationary_ticks_but_differ_in_wire_admission() {
    let (mut physics, mut ticker) = walked_physics(0);
    let position = physics.network_position().unwrap();
    let mut locals = super::LocomotionState::default();
    let mut speed = super::LocalMovementSpeedAuthority::default();
    let mut effects = super::LocalMovementEffectTimeline::default();
    ticker.begin_respawn_search(&mut physics);
    for withhold_input in [true, false] {
        let mut frame = speed_frame(semantic_input::ActionPhase {
            pressed: true,
            held: true,
            released: false,
        });
        frame.jump = semantic_input::ActionPhase {
            pressed: true,
            held: true,
            released: false,
        };
        frame.hold = Some(super::PhysicsFrameHold {
            registry: sim::CollisionRegistry::new().identity(),
            withhold_input,
            joining: false,
        });
        assert!(locals.advance(
            frame,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedFloor(1),
        ));
        assert_eq!(physics.network_position(), Some(position));
        assert_eq!(ticker.has_unsent_inputs(), !withhold_input);
    }
    assert_eq!(ticker.completed_tick(), 102);
    let snapshots = ticker.pending_snapshots();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].tick, 102);
    assert_eq!(snapshots[0].delta, [0.0; 3]);
    assert_eq!(snapshots[0].move_vector, [0.0; 2]);
    assert!(locals.advance(
        speed_frame(Default::default()),
        &mut physics,
        &mut ticker,
        &mut effects,
        &mut speed,
        &VersionedFloor(1),
    ));
    assert_eq!(ticker.completed_tick(), 103);
    assert_ne!(physics.network_position(), Some(position));
}

/// While the client joins, its inputs carry a pitch and yaw of zero and only the head follows
/// the view. Other waits and every tick after joining report the view, also without terrain.
#[test]
fn inputs_report_the_view_only_once_the_client_is_loaded() {
    let (mut physics, mut ticker) = walked_physics(0);
    let mut locals = super::LocomotionState::default();
    let mut speed = super::LocalMovementSpeedAuthority::default();
    let mut effects = super::LocalMovementEffectTimeline::default();
    let world = DeferredCollisionWorld::default();
    for (hold, loaded) in [
        (Some(true), false),
        (None, false),
        (Some(false), true),
        (None, true),
    ] {
        world.available.set(loaded);
        let mut frame = speed_frame(Default::default());
        [frame.pitch, frame.yaw] = [15.0, 64.0];
        frame.hold = hold.map(|joining| super::PhysicsFrameHold {
            registry: sim::CollisionRegistry::new().identity(),
            withhold_input: false,
            joining,
        });
        assert!(locals.advance(
            frame,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &world,
        ));
    }
    let views: Vec<_> = ticker
        .pending_snapshots()
        .iter()
        .map(|input| [input.pitch, input.yaw, input.head_yaw])
        .collect();
    assert_eq!(
        views,
        [
            [0.0, 0.0, 64.0],
            [15.0, 64.0, 64.0],
            [15.0, 64.0, 64.0],
            [15.0, 64.0, 64.0]
        ]
    );
}

/// A player that dies with its controls held respawns over missing terrain with them let go,
/// even when the respawn lands before any held tick.
#[test]
fn respawning_without_terrain_sends_none_of_the_controls_held_at_death() {
    let held = semantic_input::ActionPhase {
        pressed: true,
        held: true,
        released: false,
    };
    let mut sprinting = speed_frame(held);
    sprinting.analogue_movement = [0.0; 2];
    let mut sneaking = speed_frame(Default::default());
    sneaking.sneak = held;
    for (walk, start) in [
        (sprinting, PlayerInputFlags::START_SPRINTING),
        (sneaking, PlayerInputFlags::START_SNEAKING),
    ] {
        for hold_frames in [0, 2] {
            let world = DeferredCollisionWorld::default();
            world.set_available();
            let (mut physics, mut ticker) = walked_physics(0);
            let mut locals = super::LocomotionState::default();
            let mut speed = super::LocalMovementSpeedAuthority::default();
            let mut effects = super::LocalMovementEffectTimeline::default();
            let mut advance = |frame: super::PhysicsFrameInput,
                               physics: &mut LocalPhysicsController,
                               ticker: &mut MovementTicker| {
                assert!(locals.advance(frame, physics, ticker, &mut effects, &mut speed, &world));
            };
            advance(walk.clone(), &mut physics, &mut ticker);
            let alive = ticker.pending_snapshots()[0];
            assert_ne!(alive.flags.bits() & start.bits(), 0);
            assert_ne!(alive.move_vector, [0.0; 2]);

            ticker.begin_respawn_search(&mut physics);
            for _ in 0..hold_frames {
                let mut dead = walk.clone();
                dead.hold = Some(super::PhysicsFrameHold {
                    registry: sim::CollisionRegistry::new().identity(),
                    withhold_input: true,
                    joining: false,
                });
                advance(dead, &mut physics, &mut ticker);
            }
            world.available.set(false);
            ticker.discard_respawn_actions(&mut physics);
            let tick = ticker.completed_tick();
            reconcile_candidate_physics_correction(
                &mut ticker,
                &mut physics,
                [32.5, 2.620_01, 32.5],
                tick,
                false,
                PhysicsCorrectionMode::Snap,
                &world,
            )
            .unwrap();
            for _ in 0..3 {
                advance(walk.clone(), &mut physics, &mut ticker);
            }
            let waiting = ticker.pending_snapshots();
            assert!(!waiting.is_empty());
            let controls = PlayerInputFlags::UP
                | PlayerInputFlags::START_SPRINTING
                | PlayerInputFlags::STOP_SPRINTING
                | PlayerInputFlags::SPRINTING
                | PlayerInputFlags::SPRINT_DOWN
                | PlayerInputFlags::START_SNEAKING
                | PlayerInputFlags::STOP_SNEAKING
                | PlayerInputFlags::SNEAKING
                | PlayerInputFlags::SNEAK_DOWN;
            for snapshot in waiting {
                assert_eq!(snapshot.position, [32.5, 2.620_01, 32.5]);
                assert_eq!(snapshot.move_vector, [0.0; 2]);
                assert_eq!(snapshot.analogue_move_vector, [0.0; 2]);
                assert_eq!(snapshot.raw_move_vector, [0.0, 1.0]);
                assert_eq!(snapshot.flags.bits() & controls.bits(), 0);
            }
        }
    }
}

/// A server sprint stop outlives a terrain wait, whether it comes before the teleport or during
/// the wait, live or stamped. With terrain back, the held sprint key sends a new start, and
/// forward alone does not sprint.
#[test]
fn a_server_sprint_stop_outlives_a_terrain_wait() {
    let start = PlayerInputFlags::START_SPRINTING.bits();
    let edges = start | PlayerInputFlags::STOP_SPRINTING.bits();
    let key = semantic_input::ActionPhase {
        held: true,
        ..Default::default()
    };
    let stop = client_world::MovementFlagUpdate {
        sprinting: Some(false),
        ..Default::default()
    };
    for sprint in [key, Default::default()] {
        for (before_teleport, stamped) in [(true, false), (false, false), (false, true)] {
            let case = format!(
                "key {}, before teleport {before_teleport}, stamped {stamped}",
                sprint.held
            );
            let world = DeferredCollisionWorld::default();
            world.set_available();
            let (mut physics, mut ticker) = walked_physics(0);
            let mut locals = super::LocomotionState::default();
            let mut speed = super::LocalMovementSpeedAuthority::default();
            let mut effects = super::LocalMovementEffectTimeline::default();
            // Returns the newest tick's sprint and the sprint edges its packet carries.
            let mut advance = |sprint: semantic_input::ActionPhase,
                               physics: &mut LocalPhysicsController,
                               ticker: &mut MovementTicker| {
                assert!(locals.advance(
                    speed_frame(sprint),
                    physics,
                    ticker,
                    &mut effects,
                    &mut speed,
                    &world,
                ));
                let sprinting = physics
                    .latest_sneak_sprint()
                    .map(|(_, sprinting)| sprinting);
                let packets = ticker.pending_snapshots();
                (
                    sprinting,
                    packets.last().map(|packet| packet.flags.bits() & edges),
                )
            };
            let started = advance(key, &mut physics, &mut ticker);
            assert_eq!(started, (Some(true), Some(start)), "{case}");
            let running = advance(sprint, &mut physics, &mut ticker);
            assert_eq!(running, (Some(true), Some(0)), "{case}");
            if before_teleport {
                assert_eq!(physics.apply_server_movement_flags(0, stop), None);
            }

            world.available.set(false);
            let tick = ticker.completed_tick();
            reconcile_candidate_physics_correction(
                &mut ticker,
                &mut physics,
                [32.5, 2.620_01, 32.5],
                tick,
                false,
                PhysicsCorrectionMode::Snap,
                &world,
            )
            .unwrap();
            // The first frame after a snap runs no tick.
            advance(sprint, &mut physics, &mut ticker);
            for _ in 0..2 {
                let waited = advance(sprint, &mut physics, &mut ticker);
                assert_eq!(waited, (Some(!before_teleport), Some(0)), "{case}");
            }
            if !before_teleport {
                let stamp = stamped.then(|| ticker.completed_tick() - 1);
                let rewind = physics.apply_server_movement_flags(stamp.unwrap_or(0), stop);
                assert_eq!(rewind, stamp, "{case}");
                if let Some(tick) = rewind {
                    reconcile_timeline_rewind(&mut ticker, &mut physics, tick, &world).unwrap();
                }
            }
            for _ in 0..2 {
                let waited = advance(sprint, &mut physics, &mut ticker);
                assert_eq!(waited, (Some(false), Some(0)), "{case}");
                let synced = physics.prediction_sync_flags().sprinting;
                assert_eq!(synced, Some(false), "{case}");
            }

            world.set_available();
            let resumed = advance(sprint, &mut physics, &mut ticker);
            let expected = if sprint.held {
                (Some(true), Some(start))
            } else {
                (Some(false), Some(0))
            };
            assert_eq!(resumed, expected, "{case}");
        }
    }
}

#[test]
fn gameplay_frame_applies_local_sprint_modifier_once() {
    let (mut physics, mut ticker) = walked_physics(0);
    let mut speed = super::LocalMovementSpeedAuthority::default();
    speed.begin_session(7, 0);
    assert!(speed.apply(7, 1, 0, attribute(f64::from(0.12_f32), 0.12, None)));
    let mut locals = super::LocomotionState::default();
    let mut effects = super::LocalMovementEffectTimeline::default();
    for pressed in [true, false] {
        assert!(locals.advance(
            speed_frame(semantic_input::ActionPhase {
                pressed,
                held: true,
                released: false,
            }),
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedFloor(1),
        ));
        assert_eq!(
            speed.current(),
            Some(f64::from(0.12_f32 * sim::SPRINT_SPEED_MULTIPLIER as f32)),
            "the frame owner must apply the local sprint edge exactly once"
        );
    }
}

/// Once a tick selects the sprint, gliding keeps its speed between fixed ticks, including with
/// a Speed effect.
#[test]
fn gliding_sprint_speed_stays_stable_between_physics_ticks_and_after_replay() {
    for base_speed in [sim::DEFAULT_MOVEMENT_SPEED as f32, 0.14_f32] {
        let position = [0.0, 100.0, 0.0];
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position(position, 100, false);
        let mut ticker = MovementTicker::default();
        ticker.reset(7, 100, position);
        ticker.set_source(MovementSource::Physics);
        let mut locals = super::LocomotionState::default();
        let mut effects = super::LocalMovementEffectTimeline::default();
        let mut speed = super::LocalMovementSpeedAuthority::default();
        speed.begin_session(7, 0);
        assert!(speed.apply(7, 1, 0, attribute(f64::from(base_speed), base_speed, None)));
        let expected = f64::from(base_speed * sim::SPRINT_SPEED_MULTIPLIER as f32);
        for index in 0..12 {
            let mut frame = speed_frame(semantic_input::ActionPhase {
                held: true,
                ..Default::default()
            });
            frame.facts.elytra_ready = true;
            // Hold the press into the second 25 ms frame so the first tick samples it held.
            frame.jump.pressed = index == 0;
            frame.jump.held = index < 2;
            frame.delta = Duration::from_millis(25);
            frame.now += frame.delta * index;
            assert!(locals.advance(
                frame,
                &mut physics,
                &mut ticker,
                &mut effects,
                &mut speed,
                &VersionedFloor(1),
            ));
            if index > 0 {
                assert_eq!(speed.current(), Some(expected), "render frame {index}");
                assert_eq!(physics.mode(), sim::MovementMode::Gliding);
                assert_eq!(physics.latest_sneak_sprint(), Some((false, true)));
            }
        }
        reconcile_timeline_rewind(&mut ticker, &mut physics, 102, &VersionedFloor(1)).unwrap();
        assert_eq!(physics.mode(), sim::MovementMode::Gliding);
        assert_eq!(physics.latest_sneak_sprint(), Some((false, true)));
        for snapshot in ticker.pending_snapshots() {
            assert!(
                physics
                    .sample_at(snapshot.tick)
                    .unwrap()
                    .processed
                    .sprinting
            );
            assert_eq!(
                snapshot.flags.bits() & PlayerInputFlags::STOP_SPRINTING.bits(),
                0
            );
        }
    }
}

#[test]
fn gameplay_frame_adopts_server_sprint_without_double_boosting() {
    let (mut physics, mut ticker) = walked_physics(0);
    let mut expected = physics.clone();
    expected.advance(
        Duration::from_millis(50),
        MovementInput {
            sprinting: true,
            movement_speed: Some(f64::from(0.13_f32 / sim::SPRINT_SPEED_MULTIPLIER as f32)),
            ..forward_physics_input()
        },
        &VersionedFloor(1),
    );
    let mut speed = super::LocalMovementSpeedAuthority::default();
    speed.begin_session(7, 0);
    assert!(speed.apply(7, 1, 0, attribute(f64::from(0.13_f32), 0.1, None)));
    physics.apply_server_movement_flags(0, flags(|flags| flags.sprinting = Some(true)));
    assert!(super::LocomotionState::default().advance(
        speed_frame(Default::default()),
        &mut physics,
        &mut ticker,
        &mut super::LocalMovementEffectTimeline::default(),
        &mut speed,
        &VersionedFloor(1),
    ));
    assert_eq!(speed.current(), Some(f64::from(0.13_f32)));
    assert!(physics.sample_at(101).unwrap().sprinting);
    assert_eq!(
        ticker.pending_snapshots()[0].flags.bits() & PlayerInputFlags::START_SPRINTING.bits(),
        0,
        "a server-authored sprint is not a local start action"
    );
    assert_eq!(
        physics.state(),
        expected.state(),
        "the frame owner must cancel the simulator's multiplier for effective server speed"
    );
}

/// A held sprint can restart after metadata clears it between completed ticks.
#[test]
fn server_sprint_stop_preserves_the_held_key_restart_action() {
    for toggle_sprint in [false, true] {
        let (mut physics, mut ticker) = walked_physics(0);
        let mut locals = super::LocomotionState::default();
        let mut effects = super::LocalMovementEffectTimeline::default();
        let mut speed = super::LocalMovementSpeedAuthority::default();
        let held = semantic_input::ActionPhase {
            held: true,
            ..Default::default()
        };
        for pressed in [true, false] {
            assert!(locals.advance(
                super::PhysicsFrameInput {
                    toggle_sprint,
                    ..speed_frame(semantic_input::ActionPhase { pressed, ..held })
                },
                &mut physics,
                &mut ticker,
                &mut effects,
                &mut speed,
                &VersionedFloor(1),
            ));
        }
        assert!(physics.sample_at(102).unwrap().processed.sprinting);
        physics.apply_server_movement_flags(0, flags(|flags| flags.sprinting = Some(false)));
        let mut tickless = speed_frame(held);
        tickless.toggle_sprint = toggle_sprint;
        tickless.delta = Duration::ZERO;
        assert!(locals.advance(
            tickless,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedFloor(1),
        ));
        let mut catch_up = speed_frame(held);
        catch_up.toggle_sprint = toggle_sprint;
        catch_up.delta = Duration::from_millis(100);
        assert!(locals.advance(
            catch_up,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedFloor(1),
        ));
        let start = PlayerInputFlags::START_SPRINTING.bits();
        let packets = ticker.pending_snapshots();
        assert_ne!(packets[2].flags.bits() & start, 0);
        assert_eq!(packets[3].flags.bits() & start, 0);
        assert!(physics.sample_at(103).unwrap().processed.sprinting);
        reconcile_timeline_rewind(&mut ticker, &mut physics, 101, &VersionedFloor(1)).unwrap();
        let replayed = ticker.pending_snapshots();
        assert_ne!(replayed[1].flags.bits() & start, 0);
        assert_eq!(replayed[2].flags.bits() & start, 0);
    }
}

#[test]
fn always_sprint_keeps_request_flags_while_actor_sprint_is_gated() {
    let (mut physics, mut ticker) = walked_physics(0);
    let mut locals = super::LocomotionState::default();
    let mut effects = super::LocalMovementEffectTimeline::default();
    let mut speed = super::LocalMovementSpeedAuthority::default();
    for (index, (forward, sneak, blocked, enabled, expected)) in [
        (1.0, false, false, true, true),
        (0.0, false, false, true, false),
        (1.0, false, false, true, true),
        (1.0, true, false, true, false),
        (1.0, false, true, true, false),
        (1.0, false, false, true, true),
        (1.0, false, false, false, false),
        (-1.0, false, false, true, false),
    ]
    .into_iter()
    .enumerate()
    {
        let mut frame = speed_frame(Default::default());
        frame.now += Duration::from_millis(index as u64 * 50);
        frame.movement = [0.0, forward];
        frame.raw_movement = frame.movement;
        frame.analogue_movement = frame.movement;
        frame.sneak.held = sneak;
        frame.facts.sprint_blocked = blocked;
        frame.always_sprint = enabled;
        assert!(locals.advance(
            frame,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedFloor(1)
        ));
        let packet = &ticker.queues.outbox.back().unwrap().snapshot;
        assert_eq!(
            packet.flags.bits() & PlayerInputFlags::SPRINTING.bits() != 0,
            enabled,
            "case {index}"
        );
        assert_eq!(
            packet.flags.bits() & PlayerInputFlags::SPRINT_DOWN.bits() != 0,
            enabled,
            "case {index}"
        );
        assert_eq!(
            physics.sample_at(packet.tick).unwrap().processed.sprinting,
            expected,
            "case {index}"
        );
        if !expected {
            assert_eq!(
                packet.flags.bits() & PlayerInputFlags::START_SPRINTING.bits(),
                0,
                "case {index}"
            );
        }
    }
}

/// Suspended input drops toggled sneak on keyboard but persistent controls keep it.
#[test]
fn suspended_input_keeps_toggled_sneak_only_under_persistent_controls() {
    let has = |flags: PlayerInputFlags, flag: PlayerInputFlags| flags.bits() & flag.bits() != 0;
    for (mode, kept) in [
        (PlayerInputMode::Mouse, false),
        (PlayerInputMode::GamePad, true),
    ] {
        let (mut physics, mut ticker) = walked_physics(0);
        let mut locals = super::LocomotionState::default();
        let mut speed = super::LocalMovementSpeedAuthority::default();
        let mut effects = super::LocalMovementEffectTimeline::default();
        let mut toggle = speed_frame(Default::default());
        toggle.input_mode = mode;
        toggle.toggle_sneak = true;
        toggle.sneak = semantic_input::ActionPhase {
            pressed: true,
            held: true,
            released: false,
        };
        assert!(locals.advance(
            toggle,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedFloor(1),
        ));
        let mut suspended = speed_frame(Default::default());
        suspended.active = false;
        suspended.toggle_sneak = true;
        assert!(locals.advance(
            suspended,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedFloor(1),
        ));
        let flags = ticker.pending_snapshots().last().unwrap().flags;
        assert_eq!(has(flags, PlayerInputFlags::SNEAK_DOWN), kept, "{mode:?}");
        assert_eq!(
            has(flags, PlayerInputFlags::STOP_SNEAKING),
            !kept,
            "{mode:?}"
        );
        assert_eq!(
            has(flags, PlayerInputFlags::PERSIST_SNEAK),
            kept,
            "{mode:?}"
        );
    }
}

/// A held gamepad sneak control is the toggle-sneak control under either sneak
/// setting, so its descent request and SneakToggleDown survive hold-to-sneak.
#[test]
fn a_held_gamepad_sneak_is_the_toggle_sneak_control() {
    let has = |flags: PlayerInputFlags, flag: PlayerInputFlags| flags.bits() & flag.bits() != 0;
    for (mode, toggle_sneak, toggle_down) in [
        (PlayerInputMode::Mouse, false, false),
        (PlayerInputMode::Mouse, true, true),
        (PlayerInputMode::GamePad, false, true),
        (PlayerInputMode::GamePad, true, true),
    ] {
        let (mut physics, mut ticker) = walked_physics(0);
        let mut locals = super::LocomotionState::default();
        let mut speed = super::LocalMovementSpeedAuthority::default();
        let mut effects = super::LocalMovementEffectTimeline::default();
        let mut frame = speed_frame(Default::default());
        frame.input_mode = mode;
        frame.toggle_sneak = toggle_sneak;
        frame.sneak = semantic_input::ActionPhase {
            pressed: true,
            held: true,
            released: false,
        };
        assert!(locals.advance(
            frame,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedFloor(1),
        ));
        let flags = ticker.pending_snapshots().last().unwrap().flags;
        assert_eq!(
            has(flags, PlayerInputFlags::SNEAK_TOGGLE_DOWN),
            toggle_down,
            "{mode:?} toggle={toggle_sneak}"
        );
    }
}

/// Body and head yaw both wrap to vanilla's [-180, 180), unlike the camera's own angle.
#[test]
fn outbound_yaw_and_head_yaw_use_vanilla_ranges() {
    for (degrees, yaw) in [
        (270.0, -90.0),
        (180.0, -180.0),
        (-180.0, -180.0),
        (0.0, 0.0),
        (540.0, -180.0),
    ] {
        assert_eq!(sim::wrap_degrees(degrees), yaw, "{degrees}");
    }
    for (yaw, camera) in [(135.0, -225.0), (90.0, 90.0), (-170.0, -170.0)] {
        assert_eq!(super::camera_yaw(yaw), camera, "{yaw}");
    }
    let (mut physics, mut ticker) = walked_physics(0);
    let mut locals = super::LocomotionState::default();
    let mut speed = super::LocalMovementSpeedAuthority::default();
    let mut effects = super::LocalMovementEffectTimeline::default();
    let mut frame = speed_frame(Default::default());
    frame.yaw = 135.0;
    assert!(locals.advance(
        frame,
        &mut physics,
        &mut ticker,
        &mut effects,
        &mut speed,
        &VersionedFloor(1),
    ));
    let snapshot = *ticker.pending_snapshots().last().unwrap();
    assert_eq!((snapshot.yaw, snapshot.head_yaw), (135.0, 135.0));
}

/// A one-second render stall runs two ticks and loses the rest instead of catching up.
#[test]
fn stalled_render_frame_runs_two_ticks_and_leaves_no_backlog() {
    let (mut physics, mut ticker) = walked_physics(0);
    let mut locals = super::LocomotionState::default();
    let mut speed = super::LocalMovementSpeedAuthority::default();
    let mut effects = super::LocalMovementEffectTimeline::default();
    let start = ticker.completed_tick();
    for (delta, ticks) in [(Duration::from_secs(1), 2), (Duration::ZERO, 2)] {
        let mut frame = speed_frame(Default::default());
        frame.delta = delta;
        assert!(locals.advance(
            frame,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedFloor(1),
        ));
        assert_eq!(ticker.completed_tick(), start + ticks);
    }
    assert_eq!(physics.tick_alpha(), 0.0);
    assert_eq!(physics.dropped_tick_count(), 0);
}

/// A remainder just short of a tick must not reach other actors as a whole tick.
#[test]
fn shared_tick_remainder_stays_below_one_tick() {
    let (mut physics, mut ticker) = walked_physics(0);
    let mut locals = super::LocomotionState::default();
    let mut speed = super::LocalMovementSpeedAuthority::default();
    let mut effects = super::LocalMovementEffectTimeline::default();
    let mut frame = speed_frame(Default::default());
    frame.delta = Duration::from_nanos(49_999_999);
    assert!(locals.advance(
        frame,
        &mut physics,
        &mut ticker,
        &mut effects,
        &mut speed,
        &VersionedFloor(1),
    ));
    let (ticks, remainder) = effects.simulation_step().unwrap();
    assert_eq!(ticks, 0);
    assert!(remainder < simulation_clock::TICK_DURATION, "{remainder:?}");
}

/// Cancelling a bite with Forward still held must not count as a second forward tap.
#[test]
fn releasing_food_resumes_walking_unless_sprint_is_held() {
    let held = PlayerInputFlags::SPRINT_DOWN | PlayerInputFlags::SPRINTING;
    let start = PlayerInputFlags::START_SPRINTING;
    let stop = PlayerInputFlags::STOP_SPRINTING;
    let using = PlayerInputFlags::START_USING_ITEM;
    let mask = (held | start | stop | using).bits();
    for (sprint, toggle) in [(false, false), (true, false), (true, true)] {
        let (mut physics, mut ticker) = walked_physics(0);
        let mut locals = super::LocomotionState::default();
        let mut speed = super::LocalMovementSpeedAuthority::default();
        let mut effects = super::LocalMovementEffectTimeline::default();
        let floor = VersionedFloor(1);
        for tick in 101..=103 {
            let mut frame = speed_frame(semantic_input::ActionPhase {
                held: sprint && (!toggle || tick == 101),
                pressed: sprint && tick == 101,
                released: toggle && tick == 102,
            });
            frame.toggle_sprint = toggle;
            if tick == 102 {
                assert!(ticker.mark_started_using_item(tick));
                frame.item_use_modifier = Some(assets::item_use::DEFAULT_USE_MOVEMENT_MODIFIER);
                frame.facts.sprint_start_blocked = true;
            }
            assert!(locals.advance(
                frame,
                &mut physics,
                &mut ticker,
                &mut effects,
                &mut speed,
                &floor
            ));
        }
        let packets = ticker.pending_snapshots();
        let [before, eating, released] = packets.as_slice() else {
            panic!("expected three movement ticks");
        };
        let request = if sprint {
            held | start
        } else {
            PlayerInputFlags::NONE
        };
        assert_eq!(before.flags.bits() & mask, request.bits());
        let eating_flags = if sprint { held | stop | using } else { using };
        assert_eq!(eating.flags.bits() & mask, eating_flags.bits());
        assert_eq!(eating.move_vector, [0.0, 0.35_f32 * 0.35_f32]);
        assert_eq!(eating.raw_move_vector, [0.0, 1.0]);
        assert_eq!(released.flags.bits() & mask, request.bits());
        assert_eq!(released.move_vector, [0.0, 1.0]);
        assert_eq!(physics.sample_at(103).unwrap().processed.sprinting, sprint);

        reconcile_timeline_rewind(&mut ticker, &mut physics, before.tick, &floor).unwrap();
        assert_eq!(ticker.pending_snapshots(), packets[1..]);
    }
}

/// Even a speed boost blocks double-tap sprint unless the modifier rounds to neutral.
#[test]
fn only_neutral_item_use_allows_a_forward_double_tap() {
    for (modifier, allows_sprint) in [
        (1.0 - f32::EPSILON, true),
        (1.0 + f32::EPSILON, true),
        (1.2, false),
    ] {
        let (mut physics, mut ticker) = walked_physics(0);
        let mut locals = super::LocomotionState::default();
        let mut speed = super::LocalMovementSpeedAuthority::default();
        let mut effects = super::LocalMovementEffectTimeline::default();
        for forward in [true, false, true] {
            let mut frame = speed_frame(Default::default());
            frame.facts.sprint_start_blocked = true;
            frame.item_use_modifier = Some(f64::from(modifier));
            if !forward {
                frame.movement = [0.0; 2];
                frame.raw_movement = frame.movement;
                frame.analogue_movement = frame.movement;
                frame.movement_buttons.forward = false;
            }
            assert!(locals.advance(
                frame,
                &mut physics,
                &mut ticker,
                &mut effects,
                &mut speed,
                &VersionedFloor(1)
            ));
        }
        let packets = ticker.pending_snapshots();
        assert_eq!(
            packets[2].flags.bits() & PlayerInputFlags::START_SPRINTING.bits() != 0,
            allows_sprint,
            "modifier {modifier}"
        );
        assert_eq!(
            physics.sample_at(103).unwrap().processed.sprinting,
            allows_sprint
        );
    }
}

/// Holding sprint into a wall ends the sprint on the blocked tick. Render frames between
/// ticks must keep the speed that tick left, which the field of view reads, instead of
/// re-applying the held request, or the view pulses between sprint and walk.
#[test]
fn a_held_sprint_into_a_wall_keeps_walk_speed_between_ticks() {
    let (mut physics, mut ticker) = walked_physics(0);
    let mut speed = super::LocalMovementSpeedAuthority::default();
    speed.begin_session(7, 0);
    let walk = sim::DEFAULT_MOVEMENT_SPEED as f32;
    assert!(speed.apply(7, 1, 0, attribute(f64::from(walk), walk, None)));
    let mut locals = super::LocomotionState::default();
    let mut effects = super::LocalMovementEffectTimeline::default();
    let held = semantic_input::ActionPhase {
        held: true,
        ..Default::default()
    };
    let mut tick_speed = None;
    let mut ended_at_wall = false;
    for index in 0..40 {
        let mut frame = speed_frame(semantic_input::ActionPhase {
            pressed: index == 0,
            ..held
        });
        // Alternate fixed-tick frames with render frames that run no tick.
        let ticks = index % 2 == 0;
        if !ticks {
            frame.delta = Duration::ZERO;
        }
        assert!(locals.advance(
            frame,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedWall(1),
        ));
        if ticks {
            tick_speed = speed.current();
            ended_at_wall |= physics.state().unwrap().collisions.z
                && physics.latest_sneak_sprint() == Some((false, false));
        } else {
            assert_eq!(
                speed.current(),
                tick_speed,
                "render frame {index} changed the speed its tick left"
            );
        }
    }
    assert!(ended_at_wall, "the wall never ended the held sprint");
}

/// Opt-in sprint changes admission and speed while preserving the player's movement lanes.
#[test]
fn movement_override_preserves_direction_and_releases_with_the_override() {
    for direction in [
        [1.0, 0.0],
        [-1.0, 0.0],
        [0.0, -1.0],
        [0.8, -0.8],
        [0.0, 0.0],
    ] {
        let (mut physics, mut ticker) = walked_physics(0);
        let mut locals = super::LocomotionState::default();
        let mut speed = super::LocalMovementSpeedAuthority::default();
        speed.begin_session(7, 0);
        let walk_speed = 0.12_f32;
        assert!(speed.apply(7, 1, 0, attribute(f64::from(walk_speed), walk_speed, None)));
        let mut ended_speed = crate::test_support::joined_speed(walk_speed);
        let mut effects = super::LocalMovementEffectTimeline::default();
        for enabled in [false, true, true, false] {
            let mut frame = speed_frame(semantic_input::ActionPhase {
                held: true,
                ..Default::default()
            });
            frame.resolved_movement = true;
            frame.movement_override = enabled;
            frame.movement = direction;
            frame.raw_movement = direction;
            frame.analogue_movement = direction;
            assert!(locals.advance(
                frame,
                &mut physics,
                &mut ticker,
                &mut effects,
                &mut speed,
                &VersionedFloor(1)
            ));
            let sample = physics.sample_at(ticker.completed_tick()).unwrap();
            assert_eq!(
                sample.processed.sprinting,
                enabled && direction != [0.0; 2],
                "{direction:?}, enabled={enabled}"
            );
            let expected_speed = if sample.processed.sprinting {
                f64::from(walk_speed * sim::SPRINT_SPEED_MULTIPLIER as f32)
            } else {
                ended_speed
            };
            assert_eq!(speed.current(), Some(expected_speed));
            if sample.processed.sprinting {
                ended_speed = f64::from(walk_speed);
            }
            assert_eq!(
                sample.move_vector[0].partial_cmp(&0.0),
                direction[0].partial_cmp(&0.0)
            );
            assert_eq!(
                sample.move_vector[1].partial_cmp(&0.0),
                direction[1].partial_cmp(&0.0)
            );
        }
    }
}

/// Externally supplied controls retain hunger and item-use start restrictions.
#[test]
fn movement_override_keeps_ordinary_admission_restrictions() {
    for item_use in [false, true] {
        let (mut physics, mut ticker) = walked_physics(0);
        let mut locals = super::LocomotionState::default();
        let mut speed = super::LocalMovementSpeedAuthority::default();
        let mut effects = super::LocalMovementEffectTimeline::default();
        let mut frame = speed_frame(semantic_input::ActionPhase {
            held: true,
            ..Default::default()
        });
        frame.resolved_movement = true;
        frame.movement_override = true;
        frame.movement = [0.0, -1.0];
        frame.facts.sprint_blocked = !item_use;
        frame.facts.sprint_start_blocked = item_use;
        assert!(locals.advance(
            frame,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedFloor(1)
        ));
        assert!(
            !physics
                .sample_at(ticker.completed_tick())
                .unwrap()
                .processed
                .sprinting
        );
    }
}
