use super::*;
use crate::movement::{MovementSource, MovementTicker};

struct EmptyWorld;

impl CollisionWorld for EmptyWorld {
    fn collision_boxes(
        &self,
        _query: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        Ok(sim::CollisionQuery {
            value: Vec::new(),
            identity: WorldCollisionIdentity::new(registry(), []).unwrap(),
        })
    }
}

fn registry() -> sim::CollisionRegistryIdentity {
    sim::CollisionRegistry::new().identity()
}

#[test]
fn loading_keeps_destination_stationary_and_input_ticks_contiguous() {
    let position = [4.5, 72.0 + PLAYER_NETWORK_OFFSET, -8.5];
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position(position, 100, false);
    physics.queue_server_motion([0.3, -0.8, 0.5], 0);
    let mut ticker = MovementTicker::default();
    ticker.reset(9, 100, position);
    ticker.set_source(MovementSource::Physics);
    let context = PhysicsSampleContext {
        raw_move_vector: [1.0, 1.0],
        analogue_move_vector: [1.0, 1.0],
        mode_intent: ModeIntent {
            can_fly: true,
            ..ModeIntent::default()
        },
        ..PhysicsSampleContext::default()
    };
    for _ in 0..20 {
        let frame = physics.advance_dimension_wait(
            Duration::from_millis(25),
            0.0,
            context,
            registry(),
            &mut NoMovementEffects,
        );
        assert!(frame.blocked.is_none());
        assert_eq!(frame.dropped_ticks, 0);
        for sample in frame.samples {
            assert_eq!(sample.position, position);
            assert_eq!(physics.state().unwrap().velocity, Vec3::ZERO);
            assert_eq!(sample.velocity, [0.0; 3]);
            assert_eq!(sample.movement, [0.0; 3]);
            assert!(sample.world_identity.chunks.is_empty());
            ticker.enqueue_completed_physics(sample).unwrap();
        }
        assert_eq!(physics.network_position(), Some(position));
    }
    let snapshots = ticker.pending_snapshots();
    assert_eq!(snapshots.len(), 10);
    for (index, snapshot) in snapshots.iter().enumerate() {
        assert_eq!(snapshot.tick, 101 + index as u64);
        assert_eq!(snapshot.position, position);
        assert_eq!(snapshot.delta, [0.0; 3]);
        assert_eq!(snapshot.move_vector, [0.0; 2]);
        assert_eq!(snapshot.raw_move_vector, [0.0; 2]);
        assert_eq!(snapshot.analogue_move_vector, [0.0; 2]);
    }
    assert_eq!(physics.state().unwrap().tick, 110);
    assert!(physics.retained.history.is_empty());
}

/// A player who waits for terrain keeps its pose and sprint, as the server does.
#[test]
fn loading_keeps_the_movement_mode() {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([4.5, 72.0, -8.5], 100, false);
    physics
        .modes
        .adopt_actor_flags(client_world::MovementFlagUpdate {
            gliding: Some(true),
            sprinting: Some(true),
            ..Default::default()
        });
    let before = physics.pose_flags();
    assert_ne!(before, Default::default());
    for _ in 0..3 {
        let frame = physics.advance_dimension_wait(
            simulation_clock::TICK_DURATION,
            0.0,
            PhysicsSampleContext::default(),
            registry(),
            &mut NoMovementEffects,
        );
        assert_eq!(frame.completed_ticks, 1);
        assert_eq!(physics.pose_flags(), before);
        assert!(physics.modes.sprinting());
    }
}

/// Feet and offset do not add up to every height a server can name.
#[test]
fn loading_reports_the_height_the_server_sent() {
    let position = [0.5, -1.0, 0.5];
    assert_ne!(
        (position[1] - PLAYER_NETWORK_OFFSET) + PLAYER_NETWORK_OFFSET,
        position[1]
    );
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position(position, 100, false);
    let frame = physics.advance_dimension_wait(
        Duration::from_millis(50),
        0.0,
        PhysicsSampleContext::default(),
        registry(),
        &mut NoMovementEffects,
    );
    assert_eq!(frame.samples[0].position, position);
}

/// A frame between ticks must leave the server's impulse for the first playable tick.
#[test]
fn server_motion_survives_a_zero_tick_loading_frame() {
    for already_waiting in [false, true] {
        for stamp in [0, 100] {
            let mut physics = LocalPhysicsController::default();
            physics.reanchor_network_position([0.5, 72.0, 0.5], 99, false);
            if already_waiting {
                physics.advance_dimension_wait(
                    simulation_clock::TICK_DURATION,
                    0.0,
                    PhysicsSampleContext::default(),
                    registry(),
                    &mut NoMovementEffects,
                );
            }
            let motion = [0.25, 0.125, -0.5];
            assert_eq!(physics.queue_server_motion(motion, stamp), None);
            let half_tick = simulation_clock::TICK_DURATION / 2;
            let waiting = physics.advance_dimension_wait(
                half_tick,
                0.0,
                PhysicsSampleContext::default(),
                registry(),
                &mut NoMovementEffects,
            );
            assert_eq!(waiting.due_ticks, 0);
            assert!(waiting.samples.is_empty());
            let released = physics.advance(half_tick, MovementInput::default(), &EmptyWorld);
            assert_eq!(released.completed_ticks, 1);
            assert_eq!(released.samples[0].movement, motion);
        }
    }
}

#[test]
fn physics_resumes_immediately_after_loading_ends() {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, 72.0 + PLAYER_NETWORK_OFFSET, 0.5], 100, false);
    physics.advance_dimension_wait(
        Duration::from_millis(50),
        0.0,
        PhysicsSampleContext::default(),
        registry(),
        &mut NoMovementEffects,
    );
    let resumed = physics.advance(
        Duration::from_millis(50),
        physics_movement_input([0.0, 1.0], 0.0, true, false, false, false, None),
        &EmptyWorld,
    );
    assert!(resumed.blocked.is_none());
    assert_eq!(resumed.samples.len(), 1);
    assert_eq!(resumed.samples[0].tick, 102);
    assert!(
        resumed.samples[0].velocity[1] < 0.0,
        "gravity resumes on the first released tick"
    );
    assert!(resumed.samples[0].movement[2] > 0.0);
    assert!(!physics.dimension_waiting);
    assert_eq!(physics.retained.history.len(), 1);
}

#[test]
fn loading_discards_pre_anchor_time_once_and_preserves_fractional_ticks_on_release() {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position_before_advance(
        [4.5, 72.0 + PLAYER_NETWORK_OFFSET, -8.5],
        200,
        false,
    );
    let discard = physics.advance_dimension_wait(
        Duration::from_secs(2),
        0.0,
        PhysicsSampleContext::default(),
        registry(),
        &mut NoMovementEffects,
    );
    assert_eq!(discard.due_ticks, 0);
    assert!(discard.samples.is_empty());
    let partial = physics.advance_dimension_wait(
        Duration::from_millis(25),
        0.0,
        PhysicsSampleContext::default(),
        registry(),
        &mut NoMovementEffects,
    );
    assert!(partial.samples.is_empty());
    let resumed = physics.advance(
        Duration::from_millis(25),
        MovementInput::default(),
        &EmptyWorld,
    );
    assert!(resumed.blocked.is_none());
    assert_eq!(resumed.samples.len(), 1);
    assert_eq!(resumed.samples[0].tick, 201);
}

/// Loading drops movement requests and corrections from the discarded prediction history.
#[test]
fn loading_discards_previous_movement_and_deferred_corrections() {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, 72.0 + PLAYER_NETWORK_OFFSET, 0.5], 100, false);
    let moved = physics.advance(
        Duration::from_millis(50),
        physics_movement_input([0.0, 1.0], 0.0, true, false, false, false, None),
        &EmptyWorld,
    );
    assert_eq!(moved.samples.len(), 1);
    assert_ne!(physics.state().unwrap().requested_movement, Vec3::ZERO);
    physics.record_correction(crate::movement::PhysicsAnchor {
        network_position: [20.0, 80.0, 30.0],
        tick: 500,
        on_ground: true,
        velocity: Some([0.0; 3]),
    });
    assert!(physics.rewind_is_due());
    physics.advance_dimension_wait(
        Duration::from_millis(50),
        0.0,
        PhysicsSampleContext::default(),
        registry(),
        &mut NoMovementEffects,
    );
    assert_eq!(physics.state().unwrap().requested_movement, Vec3::ZERO);
    assert!(!physics.rewind_is_due());
}

/// The tick a teleport keeps from travelling passes while the client loads, so the first tick
/// after the wait falls. A teleport after the last waiting tick still holds the next one.
#[test]
fn a_waiting_tick_uses_up_the_travel_a_teleport_skips() {
    for (waited, speed) in [(1, -0.0784), (0, 0.0)] {
        let position = [0.5, 72.0 + PLAYER_NETWORK_OFFSET, 0.5];
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position(position, 100, false);
        physics.skip_next_travel_tick();
        for _ in 0..waited {
            physics.advance_dimension_wait(
                simulation_clock::TICK_DURATION,
                0.0,
                PhysicsSampleContext::default(),
                registry(),
                &mut NoMovementEffects,
            );
        }
        let first = physics.advance(
            simulation_clock::TICK_DURATION,
            MovementInput::default(),
            &EmptyWorld,
        );
        assert_eq!(first.completed_ticks, 1);
        assert!(
            (first.samples[0].velocity[1] - speed).abs() < 1.0e-6,
            "{waited}: {:?}",
            first.samples[0].velocity
        );
    }
}

#[test]
fn loading_preserves_climber_authority_until_a_server_clear_or_contact_scan() {
    for snapped in [false, true] {
        for cleared in [false, true] {
            let position = [0.5, 72.0 + PLAYER_NETWORK_OFFSET, 0.5];
            let mut physics = LocalPhysicsController::default();
            physics.reanchor_network_position(position, 100, false);
            let word = ClimberFlags {
                over_descending_block: true,
                ..Default::default()
            }
            .word();
            physics.apply_server_movement_flags(
                0,
                client_world::MovementFlagUpdate {
                    extended_flags: Some(word),
                    ..Default::default()
                },
            );
            if snapped {
                physics
                    .apply_correction(
                        crate::movement::PhysicsAnchor {
                            network_position: position,
                            tick: 100,
                            on_ground: false,
                            velocity: None,
                        },
                        PhysicsCorrectionMode::Snap,
                        &EmptyWorld,
                    )
                    .unwrap();
            }
            physics.advance_dimension_wait(
                simulation_clock::TICK_DURATION,
                0.0,
                PhysicsSampleContext::default(),
                registry(),
                &mut NoMovementEffects,
            );
            if cleared {
                physics.apply_server_movement_flags(
                    0,
                    client_world::MovementFlagUpdate {
                        extended_flags: Some(0),
                        ..Default::default()
                    },
                );
            }
            let resumed = physics.advance(
                simulation_clock::TICK_DURATION,
                MovementInput {
                    sneaking: true,
                    ..Default::default()
                },
                &EmptyWorld,
            );
            assert_eq!(resumed.completed_ticks, 1);
            assert_eq!(
                resumed.samples[0].movement[1] == -0.15,
                !cleared,
                "snapped={snapped} cleared={cleared}"
            );
        }
    }
}

fn sprint(value: bool) -> client_world::MovementFlagUpdate {
    client_world::MovementFlagUpdate {
        sprinting: Some(value),
        ..Default::default()
    }
}

/// A player who has sprinted up to `tick`.
fn sprinting_at(tick: u64) -> LocalPhysicsController {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, 72.0, 0.5], tick, false);
    physics.modes.adopt_actor_flags(sprint(true));
    physics
}

/// Completes `ticks` ticks of loading.
fn wait(physics: &mut LocalPhysicsController, ticks: usize) {
    for _ in 0..ticks {
        let frame = physics.advance_dimension_wait(
            simulation_clock::TICK_DURATION,
            0.0,
            PhysicsSampleContext::default(),
            registry(),
            &mut NoMovementEffects,
        );
        assert_eq!(frame.completed_ticks, 1);
    }
}

/// The sprint that server writes left for the controls to adopt.
fn adopted_sprint(physics: &mut LocalPhysicsController) -> Option<bool> {
    physics
        .take_server_control_flags()
        .and_then(|flags| flags.sprinting)
}

/// Recorded case: the server repeats the sprint of a tick from before the change after the player
/// has already stopped it. Only a write that differs from its tick is news, also once the server
/// has moved the player since.
#[test]
fn a_late_echo_from_before_a_wait_does_not_restart_a_sprint() {
    for snapped in [false, true] {
        for (stamp, value, adopted) in [
            (100, true, None),
            (101, true, None),
            (101, false, Some(false)),
        ] {
            let mut physics = sprinting_at(100);
            wait(&mut physics, 3);
            if snapped {
                physics
                    .apply_correction(
                        crate::movement::PhysicsAnchor {
                            network_position: [40.5, 72.0, 0.5],
                            tick: 103,
                            on_ground: false,
                            velocity: None,
                        },
                        PhysicsCorrectionMode::Snap,
                        &EmptyWorld,
                    )
                    .unwrap();
            }
            physics.modes.adopt_actor_flags(sprint(adopted.is_some()));
            physics.apply_server_movement_flags(stamp, sprint(value));
            assert_eq!(
                adopted_sprint(&mut physics),
                adopted,
                "stamp {stamp} value {value} snapped {snapped}"
            );
        }
    }
}

/// A new life owes nothing to the ticks the old one waited.
#[test]
fn a_respawn_forgets_the_ticks_that_waited() {
    let mut physics = sprinting_at(100);
    wait(&mut physics, 3);
    physics.discard_server_flag_writes();
    physics.modes.adopt_actor_flags(sprint(false));
    physics.apply_server_movement_flags(101, sprint(true));
    assert_eq!(adopted_sprint(&mut physics), Some(true));
}

/// Each flag is compared with its own tick, and stamp zero names none of them.
#[test]
fn an_echo_filter_keeps_flags_apart_and_unstamped_writes() {
    for (start, stamp, adopted) in [(100, 100, None), (0, 1, None), (0, 0, Some(true))] {
        let mut physics = sprinting_at(start);
        for sneaking in [false, false, true] {
            physics
                .modes
                .adopt_actor_flags(client_world::MovementFlagUpdate {
                    sneaking: Some(sneaking),
                    ..Default::default()
                });
            wait(&mut physics, 1);
        }
        physics.modes.adopt_actor_flags(sprint(false));
        physics.apply_server_movement_flags(stamp, sprint(true));
        assert_eq!(
            adopted_sprint(&mut physics),
            adopted,
            "wait after {start}, stamp {stamp}"
        );
    }
}

/// A sprint that ends in the middle of a wait leaves what the ticks before it held.
#[test]
fn a_flag_that_changes_while_waiting_keeps_its_earlier_ticks() {
    for (stamp, adopted) in [
        (100, None),
        (101, None),
        (102, Some(true)),
        (103, Some(true)),
    ] {
        let mut physics = sprinting_at(100);
        wait(&mut physics, 2);
        physics.modes.adopt_actor_flags(sprint(false));
        wait(&mut physics, 2);
        physics.apply_server_movement_flags(stamp, sprint(true));
        assert_eq!(adopted_sprint(&mut physics), adopted, "stamp {stamp}");
    }
}

/// As on ordinary ticks, a write that repeats what its tick started with changes nothing, even
/// after another write with that stamp did.
#[test]
fn a_second_write_with_one_stamp_is_still_compared_with_its_tick() {
    let mut physics = sprinting_at(100);
    wait(&mut physics, 3);
    for value in [false, true] {
        physics.apply_server_movement_flags(101, sprint(value));
    }
    assert_eq!(adopted_sprint(&mut physics), Some(false));
    assert!(!physics.modes.sprinting());
}

/// A server that keeps changing a flag cannot grow the record of a long wait.
#[test]
fn waited_flags_keep_only_the_window_of_ticks() {
    let mut waited = WaitedFlags::default();
    for tick in 1..=100 {
        waited.record(tick, sprint(tick % 2 == 0), 10);
    }
    assert_eq!(waited.0.len(), 11);
}
