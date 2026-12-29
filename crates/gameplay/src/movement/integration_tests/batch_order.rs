//! What a rewind reads from the server batch that caused it and from the live player.

use super::*;
use crate::movement::MovementSpeedUpdate;

const WORLD: VersionedFloor = VersionedFloor(1);

fn correct(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    position: [f32; 3],
    tick: u64,
) {
    let velocity = physics
        .sample_at(tick)
        .map_or([0.0; 3], |sample| sample.velocity);
    crate::movement::reconcile_prediction_correction(
        ticker, physics, position, tick, true, velocity, &WORLD,
    )
    .unwrap();
}

/// A nearly matching correction confirms the prediction, whether or not an earlier edit of its
/// batch rewound past it.
#[test]
fn a_nearly_matching_correction_confirms_after_its_batch_rewound() {
    for rewound in [false, true] {
        let (mut physics, mut ticker) = walked_physics(4);
        if rewound {
            crate::movement::reconcile_timeline_rewind(&mut ticker, &mut physics, 101, &WORLD)
                .unwrap();
        }
        let sent = physics.sample_at(102).unwrap().position;
        let corrected = [sent[0] + 0.001, sent[1], sent[2]];
        correct(&mut ticker, &mut physics, corrected, 102);
        assert_eq!(
            physics.state().unwrap().position.x,
            0.0,
            "rewound {rewound}"
        );
    }
}

/// An attribute that follows a correction in one batch reaches the ticks the correction replays.
#[test]
fn an_attribute_behind_a_correction_reaches_its_replayed_ticks() {
    let (mut physics, mut ticker) = walked_physics(4);
    correct(&mut ticker, &mut physics, [3.0, 2.620_01, 6.0], 102);
    let slow = attribute(0.2, 0.2, None);
    assert!(
        physics
            .retime_movement_speed(102, MovementSpeedUpdate::Attribute(slow))
            .is_some()
    );
    run_one_tick(&mut physics, &WORLD);
}

#[test]
fn a_delayed_effect_replays_from_its_stamp() {
    let (mut physics, _) = walked_physics(4);
    let levitating = sim::MovementEffects {
        levitation: Some(0),
        ..Default::default()
    };
    let id = protocol_ids::Effect::Levitation.wire_value();
    assert_eq!(physics.retime_effect(102, id, levitating), Some(102));
    assert_eq!(physics.retime_effect(102, id, levitating), None);
    assert_eq!(physics.retime_effect(104, id, levitating), None);
}

/// The jump cooldown belongs to the live player, so a correction cannot shorten it.
#[test]
fn a_correction_keeps_the_live_jump_cooldown() {
    let (mut physics, mut ticker) = walked_physics(1);
    let jump = MovementInput {
        jumping: true,
        jump_pressed: true,
        ..forward_physics_input()
    };
    for _ in 0..2 {
        let frame = physics.advance(Duration::from_millis(50), jump, &WORLD);
        ticker
            .enqueue_completed_physics(frame.samples.into_iter().next().unwrap())
            .unwrap();
    }
    let cooldown = physics.state().unwrap().jump_delay;
    assert!(cooldown > 0);
    correct(&mut ticker, &mut physics, [3.0, 8.620_01, 6.0], 101);
    assert_eq!(physics.state().unwrap().jump_delay, cooldown);
}

/// The tick that stands still for a teleport reports the contacts of the move before it.
#[test]
fn a_teleport_tick_repeats_the_preceding_contacts() {
    let (mut physics, mut ticker) = walked_physics(3);
    assert!(physics.sample_at(103).unwrap().vertical_collision);
    crate::movement::reconcile_move_player_teleport(
        &mut ticker,
        &mut physics,
        [40.0, 9.620_01, 3.0],
        0,
        true,
        &WORLD,
    )
    .unwrap();
    assert!(run_one_tick(&mut physics, &WORLD).vertical_collision);
    assert!(!run_one_tick(&mut physics, &WORLD).vertical_collision);
}

/// A server sprint stop counts for the tick after its stamp even when the client's own sprint
/// already ended there.
#[test]
fn a_stamped_sprint_stop_reaches_a_tick_that_already_stopped() {
    let (mut physics, _) = walked_physics(0);
    for sprinting in [true, true, false] {
        let input = MovementInput {
            sprinting,
            ..forward_physics_input()
        };
        physics.advance(Duration::from_millis(50), input, &WORLD);
    }
    let stop = client_world::MovementFlagUpdate {
        sprinting: Some(false),
        ..Default::default()
    };
    assert_eq!(physics.apply_server_movement_flags(102, stop), Some(102));
}

/// The server's echo of an earlier speed must not undo a sprint started since. An attribute that
/// joined a retained frame suspends the comparison until a rewind has replayed it.
#[test]
fn an_attribute_equal_to_its_stamped_tick_is_a_repeat() {
    let (mut physics, mut ticker) = walked_physics(2);
    let walking = attribute(f64::from(0.1_f32), 0.1, None);
    physics.retime_movement_speed(101, MovementSpeedUpdate::Attribute(walking));
    ticker
        .enqueue_completed_physics(run_one_tick(&mut physics, &WORLD))
        .unwrap();
    assert!(!physics.recorded_speed_matches(102, &walking));
    crate::movement::reconcile_timeline_rewind(&mut ticker, &mut physics, 101, &WORLD).unwrap();
    assert!(physics.recorded_speed_matches(102, &walking));
    assert!(!physics.recorded_speed_matches(102, &attribute(0.2, 0.2, None)));
    assert!(!physics.recorded_speed_matches(0, &walking));
}

/// A speed changed on the newest tick suspends the comparison from the next tick on, whether or
/// not a rewind comes in between, while one ahead of every tick suspends it at once.
#[test]
fn a_speed_changed_on_the_newest_tick_outlives_a_rewind_before_the_next() {
    let walking = attribute(f64::from(0.1_f32), 0.1, None);
    for (stamp, at_once) in [(104, false), (105, true)] {
        let (mut physics, mut ticker) = walked_physics(2);
        physics.retime_movement_speed(101, MovementSpeedUpdate::Attribute(walking));
        for _ in 0..2 {
            let sample = run_one_tick(&mut physics, &WORLD);
            ticker.enqueue_completed_physics(sample).unwrap();
        }
        let rewind = |ticker: &mut MovementTicker, physics: &mut LocalPhysicsController| {
            crate::movement::reconcile_timeline_rewind(ticker, physics, 101, &WORLD).unwrap();
        };
        rewind(&mut ticker, &mut physics);
        assert!(physics.recorded_speed_matches(102, &walking));
        physics.note_live_speed(stamp);
        assert_eq!(!physics.recorded_speed_matches(102, &walking), at_once);
        rewind(&mut ticker, &mut physics);
        assert!(physics.recorded_speed_matches(102, &walking));
        let sample = run_one_tick(&mut physics, &WORLD);
        ticker.enqueue_completed_physics(sample).unwrap();
        assert_eq!(!physics.recorded_speed_matches(102, &walking), !at_once);
    }
}

/// Repeating a sprint stop for one tick leaves a sprint the client started after it alone.
#[test]
fn a_repeated_sprint_stop_keeps_the_sprint_started_after_it() {
    let (mut physics, _) = walked_physics(1);
    let stop = client_world::MovementFlagUpdate {
        sprinting: Some(false),
        ..Default::default()
    };
    let context = PhysicsSampleContext {
        input: crate::movement::TickInput {
            server_sprinting: Some(false),
            ..Default::default()
        },
        ..Default::default()
    };
    let sprint = MovementInput {
        sprinting: true,
        ..forward_physics_input()
    };
    let frame =
        physics.advance_with_context(simulation_clock::TICK_DURATION, sprint, context, &WORLD);
    assert!(frame.samples[0].processed.sprinting);
    physics.apply_server_movement_flags(101, stop);
    assert_eq!(physics.take_server_control_flags(), None);
    assert_eq!(physics.latest_sneak_sprint(), Some((false, true)));
}

/// Completes one tick, leaving its sample queued, then rewinds a correction held for the
/// tick before it.
fn tick_then_settle(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    input: MovementInput,
    world: &impl CollisionWorld,
) {
    let frame = physics.advance(simulation_clock::TICK_DURATION, input, world);
    for sample in frame.samples {
        ticker.enqueue_completed_physics(sample).unwrap();
    }
    crate::movement::settle_server_writes(ticker, physics, world);
}

/// A floor whose air is cobweb while the flag is set.
struct WebbedFloor(std::cell::Cell<bool>);

impl WebbedFloor {
    /// Attributes a read to one column whose revision follows the web.
    fn attribute(&self, identity: &mut sim::WorldCollisionIdentity) {
        identity.chunks = [world::ChunkCollisionRevision {
            chunk: world::ChunkKey::new(0, 0, 0),
            revision: 1 + u64::from(self.0.get()),
        }]
        .into();
    }
}

impl CollisionWorld for WebbedFloor {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let mut boxes = WORLD.collision_boxes(query)?;
        self.attribute(&mut boxes.identity);
        Ok(boxes)
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<sim::BlockPhysicsSample, WorldQueryError> {
        let mut sample = WORLD.block_physics(block)?;
        self.attribute(&mut sample.identity);
        if self.0.get() && block[1] >= 1 {
            for layer in &mut sample.layers {
                layer.flags = sim::BlockPhysicsFlags::COBWEB;
            }
        }
        Ok(sample)
    }
}

/// A held correction rewinds with the slowing contact it arrived on, even if the web is gone.
#[test]
fn a_held_correction_keeps_the_web_it_arrived_in() {
    let world = WebbedFloor(true.into());
    let (mut physics, mut ticker) = walked_physics(0);
    let input = forward_physics_input();
    for _ in 0..2 {
        tick_then_settle(&mut ticker, &mut physics, input, &world);
    }
    let sample = physics.sample_at(102).unwrap().clone();
    let corrected = [sample.position[0], sample.position[1], 3.0];
    correct(&mut ticker, &mut physics, corrected, 102);
    world.0.set(false);
    tick_then_settle(&mut ticker, &mut physics, input, &world);
    let moved = physics.state().unwrap().position.z - 3.0;
    assert!((-0.05..0.0).contains(&moved), "moved {moved}");
}

/// Vanilla reads a whole server batch before it rewinds, so blocks that follow a correction in it
/// already meet the replayed ticks.
#[test]
fn a_correction_replays_on_the_blocks_behind_it_in_the_batch() {
    let settled = |webbed_first: bool| {
        let world = WebbedFloor(false.into());
        let (mut physics, mut ticker) = walked_physics(0);
        for _ in 0..4 {
            tick_then_settle(&mut ticker, &mut physics, forward_physics_input(), &world);
        }
        world.0.set(webbed_first);
        let correction = crate::movement::PhysicsAnchor {
            network_position: [0.0, 2.620_01, 3.0],
            tick: 101,
            on_ground: true,
            velocity: Some([0.0, -0.0784, 0.0]),
        };
        crate::movement::record_prediction_correction(&ticker, &mut physics, correction).unwrap();
        world.0.set(true);
        crate::movement::settle_server_writes(&mut ticker, &mut physics, &world);
        physics.network_position().unwrap()
    };
    assert_eq!(settled(false), settled(true));
}

/// The next sprint decision measures from where the live tick stood, so a correction against a
/// wall does not end the sprint by itself.
#[test]
fn a_correction_against_a_wall_keeps_the_sprint_for_one_tick() {
    let world = VersionedWall(1);
    let (mut physics, mut ticker) = walked_physics(0);
    let sprint = MovementInput {
        sprinting: true,
        ..forward_physics_input()
    };
    for _ in 0..3 {
        tick_then_settle(&mut ticker, &mut physics, sprint, &world);
    }
    correct(&mut ticker, &mut physics, [0.0, 2.620_01, -1.2], 103);
    tick_then_settle(&mut ticker, &mut physics, sprint, &world);
    for sprinting in [true, false] {
        tick_then_settle(&mut ticker, &mut physics, sprint, &world);
        let newest = physics.state().unwrap().tick;
        let sample = physics.sample_at(newest).unwrap();
        assert_eq!(sample.position[2], -1.2);
        assert_eq!(sample.processed.sprinting, sprinting, "tick={newest}");
    }
}

/// An impulse for the newest tick rewinds past an earlier nearby teleport, whose stationary
/// tick then travels.
#[test]
fn an_impulse_for_the_newest_tick_replays_a_nearby_teleport() {
    let (mut physics, mut ticker) = walked_physics(3);
    crate::movement::reconcile_move_player_teleport(
        &mut ticker,
        &mut physics,
        [1.0, 2.620_01, 3.0],
        102,
        true,
        &WORLD,
    )
    .unwrap();
    let input = forward_physics_input();
    for _ in 0..2 {
        tick_then_settle(&mut ticker, &mut physics, input, &WORLD);
    }
    assert_eq!(physics.sample_at(104).unwrap().movement, [0.0; 3]);
    assert_eq!(physics.queue_server_motion([0.0, 0.42, 0.0], 105), None);
    tick_then_settle(&mut ticker, &mut physics, input, &WORLD);
    assert_ne!(physics.sample_at(104).unwrap().movement, [0.0; 3]);
}

/// Blocks nudge an embedded player only once a server move has finished easing it in.
#[test]
fn an_eased_player_is_not_nudged_out_of_blocks() {
    let (mut physics, _) = walked_physics(0);
    let sunk = [0.0, 0.5 + protocol::PLAYER_NETWORK_OFFSET, 0.0];
    assert!(physics.start_server_movement_lerp(sunk, true, Default::default(), &WORLD));
    let input = MovementInput {
        push_towards_closest_space: true,
        ..Default::default()
    };
    for eased in [true, true, true, false] {
        let frame = physics.advance(simulation_clock::TICK_DURATION, input, &WORLD);
        assert_eq!(frame.samples[0].velocity[0] == 0.0, eased);
    }
}

/// A server push behind a correction in one batch eases in over the next ticks. The correction's
/// replay neither meets it nor drops it.
#[test]
fn a_correction_leaves_an_unstarted_push_for_the_next_tick() {
    let (mut physics, mut ticker) = walked_physics(3);
    let mut plain = (physics.clone(), ticker.clone());
    let push = [3.0, 2.620_01, 0.0];
    assert!(physics.start_server_movement_lerp(push, true, Default::default(), &WORLD));
    for (physics, ticker) in [(&mut physics, &mut ticker), (&mut plain.0, &mut plain.1)] {
        correct(ticker, physics, [0.0, 2.620_01, 6.0], 101);
    }
    let corrected = physics.network_position().unwrap();
    assert_eq!(Some(corrected), plain.0.network_position());
    let eased = run_one_tick(&mut physics, &WORLD).position;
    assert!((eased[0] - 1.0).abs() < 1e-5, "{eased:?}");
}

/// A rewind that cannot run keeps the live player, who already moved on from the corrections an
/// earlier rewind covered and from the placements that moved the player as they arrived.
#[test]
fn a_failed_rewind_does_not_return_to_where_the_player_moved_on_from() {
    let target = [0.0, 2.620_01, 6.0];
    for (placed, knocked) in [
        ("correction", 104),
        ("correction", 101),
        ("teleport", 104),
        ("actor move", 104),
    ] {
        let (mut physics, mut ticker) = walked_physics(3);
        match placed {
            "correction" => correct(&mut ticker, &mut physics, target, 101),
            "teleport" => {
                crate::movement::reconcile_move_player_teleport(
                    &mut ticker,
                    &mut physics,
                    target,
                    102,
                    true,
                    &WORLD,
                )
                .unwrap();
            }
            _ => physics.apply_server_actor_position(target, Some(true)),
        }
        for _ in 0..4 {
            tick_then_settle(&mut ticker, &mut physics, forward_physics_input(), &WORLD);
        }
        let live = physics.network_position().unwrap();
        assert!((live[2] - 6.0).abs() > 0.2, "{placed}: {live:?}");
        physics.queue_server_motion([0.0, 0.42, 0.0], knocked);
        assert!(physics.rewind_is_due(), "{placed}");
        crate::movement::settle_server_writes(&mut ticker, &mut physics, &UnavailableWorld);
        assert_eq!(physics.network_position(), Some(live), "{placed} {knocked}");
    }
}

/// Flags still queued when a life or world ends never reach the next one, and a game-mode change
/// that stops item use outlasts the flags before it.
#[test]
fn queued_flags_end_with_the_world_they_arrived_in() {
    for crossed in [false, true] {
        let (mut physics, mut ticker) = walked_physics(3);
        let flags = client_world::MovementFlagUpdate {
            gliding: Some(true),
            ..Default::default()
        };
        let mut small = client_world::ExplicitDimensions::for_spawn(1);
        small.height = Some(client_world::DimensionWrite {
            sequence: 1,
            value: 1.0,
        });
        physics.defer_actor_data(0, flags, Some(small));
        if crossed {
            physics.discard_server_flag_writes();
        }
        crate::movement::settle_server_writes(&mut ticker, &mut physics, &WORLD);
        assert_eq!(physics.mode() == sim::MovementMode::Gliding, !crossed);
        assert_eq!(
            physics.collision_size(),
            Some([sim::PLAYER_WIDTH as f32, 1.0]),
            "the size stays"
        );
    }
    for stopped in [false, true] {
        let (mut physics, mut ticker) = walked_physics(3);
        let flags = client_world::MovementFlagUpdate {
            using_item: Some(true),
            ..Default::default()
        };
        physics.defer_actor_data(0, flags, None);
        if stopped {
            physics.stop_item_use_for_game_mode();
        }
        crate::movement::settle_server_writes(&mut ticker, &mut physics, &WORLD);
        assert_eq!(physics.live_using_item(), !stopped);
    }
}

/// An attack between ticks names where the server has just put the player, not the last input's
/// position.
#[test]
fn an_attack_after_a_teleport_reports_the_new_position() {
    let target = [40.0, 2.620_01, 3.0];
    for teleport in [false, true] {
        let (mut physics, mut ticker) = walked_physics(3);
        crate::movement::flush_player_auth_inputs(
            &mut ticker,
            3,
            Some(crate::test_support::survival_mining::evidence()),
            |_, _| Ok::<(), ()>(()),
        )
        .unwrap();
        let sent = ticker.between_ticks_sample().unwrap();
        assert_ne!(sent.position, target);
        if teleport {
            crate::movement::reconcile_move_player_teleport(
                &mut ticker,
                &mut physics,
                target,
                0,
                true,
                &WORLD,
            )
            .unwrap();
        } else {
            ticker.move_tick_end(target);
        }
        let sample = ticker.between_ticks_sample().unwrap();
        assert_eq!((sample.tick, sample.position), (sent.tick, target));
    }
}
