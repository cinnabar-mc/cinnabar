//! A Normal-mode local `MovePlayer` eases over Bedrock's interpolation steps.

use super::*;
use crate::movement::{PhysicsMovementSample, flush_player_auth_inputs};

mod normal_targets;

/// A floor under the whole fixture; the far half reports unloaded terrain.
pub(super) struct Floor;

impl CollisionWorld for Floor {
    fn ensure_movement_origin(&self, feet: sim::Vec3) -> Result<(), sim::WorldQueryError> {
        if feet.x >= 64.0 {
            return Err(sim::WorldQueryError::UnloadedChunk(world::ChunkKey {
                dimension: 0,
                x: 4,
                z: 0,
            }));
        }
        Ok(())
    }

    fn collision_boxes(
        &self,
        query: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        let floor = sim::Aabb::new(
            sim::Vec3::new(-128.0, 0.0, -128.0),
            sim::Vec3::new(128.0, 1.0, 128.0),
        );
        Ok(sim::CollisionQuery::synthetic(
            floor
                .intersects(query)
                .then_some(floor)
                .into_iter()
                .collect(),
        ))
    }
}

/// Creates a grounded Normal-mode movement event for the local player.
fn normal_move(position: [f32; 3]) -> CommittedControlEvent {
    CommittedControlEvent::MovePlayer {
        sequence: 3,
        riding_actor_resolved: false,
        source_cohort: None,
        movement: protocol::MovePlayerEvent {
            runtime_id: 42,
            position,
            yaw: 135.0,
            pitch: -4.0,
            mode: protocol::MovePlayerMode::Normal,
            on_ground: true,
            source_tick: 0,
            ..Default::default()
        },
        resolved: ResolvedServerPosition {
            position,
            surface_anchor: None,
        },
    }
}

/// Applies one control event to the active fixture session and returns its disposition.
fn apply(
    movement: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    control: CommittedControlEvent,
) -> ControlDisposition {
    apply_in(movement, physics, control, &Floor)
}

/// Applies a control with the fixture's committed terrain.
fn apply_in(
    movement: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    control: CommittedControlEvent,
    world: &impl CollisionWorld,
) -> ControlDisposition {
    let mut effects = LocalMovementEffectTimeline::default();
    effects.begin_session(7);
    let mut speed = LocalMovementSpeedAuthority::default();
    speed.begin_session(7, 0);
    CommittedGameplayState {
        movement,
        physics,
        effects: &mut effects,
        speed: &mut speed,
        session_generation: 7,
        dimension: 0,
        dimension_transfer_active: false,
    }
    .apply(control, world, |_| {})
}

/// Advances the loaded fixture world by complete ticks and returns their samples.
fn advance(physics: &mut LocalPhysicsController, ticks: u32) -> Vec<PhysicsMovementSample> {
    let frame = physics.advance(
        simulation_clock::TICK_DURATION * ticks,
        sim::MovementInput::default(),
        &Floor,
    );
    assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
    frame.samples
}

/// Checks each position or velocity component within the fixture's float tolerance.
fn assert_near(actual: [f32; 3], expected: [f32; 3]) {
    for axis in 0..3 {
        assert!(
            (actual[axis] - expected[axis]).abs() < 1.0e-4,
            "{actual:?} != {expected:?}"
        );
    }
}

/// Encodes each completed tick and records its successful transport acknowledgement.
fn sent_inputs(movement: &mut MovementTicker) -> Vec<protocol::PlayerAuthInputTraceSample> {
    let mut identities = Vec::new();
    let mut inputs = Vec::new();
    flush_player_auth_inputs(
        movement,
        usize::MAX,
        Some(crate::test_support::survival_mining::evidence()),
        |identity, packet| {
            identities.push(identity);
            inputs.push(protocol::player_auth_input_trace_sample(&packet).unwrap());
            Ok::<_, ()>(())
        },
    )
    .unwrap();
    for identity in identities {
        assert!(movement.acknowledge_physics_send(identity));
    }
    inputs
}

/// Each sent tick closes 1/3, then 1/2 of the remaining gap and the third lands on the
/// target, with no correction reset and no teleport acknowledgement.
#[test]
fn a_normal_move_player_eases_the_sent_positions_over_three_ticks() {
    let (mut movement, mut physics, _, _) = owners();
    let start = physics.network_position().unwrap();
    let target = [12.5, start[1], 6.5];
    let disposition = apply(&mut movement, &mut physics, normal_move(target));
    assert_eq!(disposition, ControlDisposition::Aim);
    assert_eq!(physics.network_position(), Some(start));

    let samples = advance(&mut physics, 4);
    let positions: Vec<_> = samples.iter().map(|sample| sample.position).collect();
    assert_near(positions[0], [4.5, start[1], 2.5]);
    assert_near(positions[1], [8.5, start[1], 4.5]);
    assert_eq!(positions[2], target);
    assert_eq!(positions[3], target);
    assert_eq!(
        samples.iter().map(|sample| sample.tick).collect::<Vec<_>>(),
        [101, 102, 103, 104]
    );

    for sample in samples {
        let position = sample.position;
        let velocity = sample.velocity;
        movement.enqueue_completed_physics(sample).unwrap();
        let sent = movement.newest_unsent_sample().unwrap();
        assert_eq!(sent.position, position);
        assert_eq!(sent.delta, velocity);
    }
    let sent = sent_inputs(&mut movement);
    assert_eq!(
        sent.iter().map(|input| input.tick).collect::<Vec<_>>(),
        [101, 102, 103, 104]
    );
    assert_eq!(
        sent.iter().map(|input| input.position).collect::<Vec<_>>(),
        positions
    );
    assert!(
        sent.iter()
            .all(|input| !input.flag_names.contains(&"HandledTeleport"))
    );
}

#[test]
fn a_rotation_move_player_adopts_its_ground_flag_without_moving() {
    let walk = |physics: &mut LocalPhysicsController, ticks| {
        let frame = physics.advance(
            simulation_clock::TICK_DURATION * ticks,
            sim::MovementInput {
                forward: 1.0,
                ..Default::default()
            },
            &Floor,
        );
        assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
        frame.samples
    };
    let (mut movement, mut physics, _, _) = owners();
    let stale = physics.network_position().unwrap();
    walk(&mut physics, 3);
    let live = physics.network_position();
    let mut control = normal_move(stale);
    if let CommittedControlEvent::MovePlayer { movement, .. } = &mut control {
        movement.mode = protocol::MovePlayerMode::Rotation;
    }
    let disposition = apply(&mut movement, &mut physics, control);
    assert_eq!(disposition, ControlDisposition::Aim);
    assert_eq!(physics.network_position(), live);
    walk(&mut physics, 2);
    if let CommittedControlEvent::MovePlayer { movement, .. } = &mut control {
        movement.on_ground = false;
    }
    apply(&mut movement, &mut physics, control);
    assert!(!physics.state().unwrap().on_ground);
}

/// Rendering eases from where each tick started rather than jumping a third at a time.
#[test]
fn the_rendered_eye_slides_between_eased_ticks() {
    let (mut movement, mut physics, _, _) = owners();
    let start = physics.network_position().unwrap();
    apply(
        &mut movement,
        &mut physics,
        normal_move([12.5, start[1], 6.5]),
    );
    advance(&mut physics, 1);
    let half = physics.advance(
        simulation_clock::TICK_DURATION / 2,
        sim::MovementInput::default(),
        &Floor,
    );
    assert!(half.samples.is_empty());
    let x = physics.render_feet_position().unwrap()[0];
    assert!(x > 0.5 && x < 4.5, "{x}");
}

/// A correction replaying across eased ticks steps the ease again from the corrected state.
#[test]
fn a_correction_replay_reproduces_the_ease() {
    let (mut movement, mut physics, _, _) = owners();
    let start = physics.network_position().unwrap();
    let mut samples = advance(&mut physics, 1);
    let target = [12.5, start[1], 6.5];
    apply(&mut movement, &mut physics, normal_move(target));
    samples.extend(advance(&mut physics, 2));
    for sample in samples {
        movement.enqueue_completed_physics(sample).unwrap();
    }
    let corrected = [3.5, start[1], 0.5];
    crate::movement::reconcile_physics_anchor(
        &mut movement,
        &mut physics,
        crate::movement::PhysicsAnchor {
            network_position: corrected,
            tick: 101,
            on_ground: true,
            velocity: Some([0.0; 3]),
        },
        PhysicsCorrectionMode::ReplayIfRetained,
        &Floor,
    )
    .unwrap();
    // Two of three steps from the corrected anchor, then the last step lands.
    assert_near(
        physics.network_position().unwrap(),
        [3.5 + 9.0 * (2.0 / 3.0), start[1], 0.5 + 6.0 * (2.0 / 3.0)],
    );
    advance(&mut physics, 1);
    assert_eq!(physics.network_position(), Some(target));
}

#[test]
fn a_replay_starting_inside_an_ease_takes_up_its_remaining_steps() {
    // An ease from x = 0.5 to 9.5 corrected at its first step: the two steps after it run again,
    // whether the last one ran before the correction or not.
    for (ticks, expected) in [(3, 9.5), (2, 6.5)] {
        let (mut movement, mut physics, _, _) = owners();
        let start = physics.network_position().unwrap();
        apply(
            &mut movement,
            &mut physics,
            normal_move([start[0] + 9.0, start[1], start[2]]),
        );
        let samples = advance(&mut physics, ticks);
        for sample in &samples {
            movement.enqueue_completed_physics(sample.clone()).unwrap();
        }
        crate::movement::reconcile_physics_anchor(
            &mut movement,
            &mut physics,
            crate::movement::PhysicsAnchor {
                network_position: samples[0].position,
                tick: samples[0].tick,
                on_ground: true,
                velocity: Some([0.0; 3]),
            },
            PhysicsCorrectionMode::ReplayIfRetained,
            &Floor,
        )
        .unwrap();
        assert_near(
            physics.network_position().unwrap(),
            [expected, start[1], start[2]],
        );
        advance(&mut physics, 1);
        assert_near(
            physics.network_position().unwrap(),
            [9.5, start[1], start[2]],
        );
    }
}

/// A jump off a surface that server moves carry upwards is lost when a correction rewinds to the
/// last step of the ease: the step puts the player back on its target without speed.
#[test]
fn a_replayed_last_step_takes_back_a_jump() {
    let (mut movement, mut physics, _, _) = owners();
    let start = physics.network_position().unwrap();
    let target = [start[0], start[1] + 0.3, start[2]];
    apply(&mut movement, &mut physics, normal_move(target));
    let mut samples = advance(&mut physics, 3);
    let jump = physics.advance(
        simulation_clock::TICK_DURATION,
        sim::MovementInput {
            jumping: true,
            ..Default::default()
        },
        &Floor,
    );
    samples.extend(jump.samples);
    let left = samples[3].position[1];
    assert!(left > target[1] + 0.4, "{left}");
    for sample in &samples {
        movement.enqueue_completed_physics(sample.clone()).unwrap();
    }
    let second = &samples[1];
    crate::movement::reconcile_prediction_correction(
        &mut movement,
        &mut physics,
        [start[0], start[1] + 1.0, start[2]],
        second.tick,
        false,
        [0.0, 0.3332, 0.0],
        &Floor,
    )
    .unwrap();
    let height = physics.network_position().unwrap()[1];
    assert!(height < target[1], "{height}");
}

/// A teleport snap ends an ease in flight, as a Bedrock teleport clears the interpolator.
#[test]
fn a_teleport_snap_cancels_the_ease() {
    let (mut movement, mut physics, _, _) = owners();
    let start = physics.network_position().unwrap();
    apply(
        &mut movement,
        &mut physics,
        normal_move([12.5, start[1], 6.5]),
    );
    advance(&mut physics, 1);
    let teleport = [-20.5, start[1], -20.5];
    physics.reanchor_network_position(teleport, 101, true);
    advance(&mut physics, 3);
    assert_eq!(physics.network_position(), Some(teleport));
}

/// An unloaded target is placed directly without starting an ease.
#[test]
fn an_unloaded_target_does_not_ease() {
    let (mut movement, mut physics, _, _) = owners();
    let start = physics.network_position().unwrap();
    let target = [80.5, start[1], 0.5];
    let disposition = apply(&mut movement, &mut physics, normal_move(target));
    assert_eq!(
        disposition,
        ControlDisposition::Spatial(SpatialReset::Correction)
    );
    assert_eq!(physics.network_position(), Some(target));
}

/// A raised landing is followed by delayed echoes of each eased position, then falling.
#[test]
fn raised_landing_corrections_do_not_pull_the_player_back() {
    let (mut movement, mut physics, _, _) = owners();
    let start = physics.network_position().unwrap();
    let target = [14.75, start[1] + 0.875, -17.5];
    // Retain a pre-landing tick so delayed corrections have a replay anchor.
    for sample in advance(&mut physics, 1) {
        movement.enqueue_completed_physics(sample).unwrap();
    }
    sent_inputs(&mut movement);
    apply(&mut movement, &mut physics, normal_move(target));
    assert!(physics.state().unwrap().on_ground);
    let expected = [
        [5.25, 2.911_676_6, -5.5],
        [10.0, 3.203_343_4, -11.5],
        target,
    ];
    let mut landing_samples: Vec<PhysicsMovementSample> = Vec::new();
    for step in 0..6 {
        // Each echo arrives two ticks later, including one after easing finishes.
        if step >= 2 {
            let corrected = &landing_samples[step - 2];
            let before = physics.network_position().unwrap();
            crate::movement::reconcile_prediction_correction(
                &mut movement,
                &mut physics,
                corrected.position,
                corrected.tick,
                // Eased ticks have no vertical travel, so they keep the packet's ground flag.
                step - 2 < expected.len(),
                corrected.velocity,
                &Floor,
            )
            .unwrap();
            assert_eq!(physics.network_position(), Some(before));
        }
        let sample = advance(&mut physics, 1).pop().unwrap();
        if step < expected.len() {
            assert_near(sample.position, expected[step]);
            assert_near(sample.velocity, [0.0, -0.0784, 0.0]);
        } else {
            assert_eq!(sample.position[0], target[0]);
            assert_eq!(sample.position[2], target[2]);
            assert!(sample.position[1] < target[1]);
            assert!(sample.velocity[1] < landing_samples[step - 1].velocity[1]);
        }
        movement.enqueue_completed_physics(sample.clone()).unwrap();
        let sent = sent_inputs(&mut movement);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].position, sample.position);
        assert_eq!(sent[0].pos_delta, sample.velocity);
        assert!(!sent[0].flag_names.contains(&"HandledTeleport"));
        landing_samples.push(sample);
    }
}

/// Stamped motion arriving with a landing is cleared by interpolation in live ticks and replay.
#[test]
fn an_eased_tick_clears_stamped_motion_before_travel() {
    let (mut movement, mut physics, _, _) = owners();
    let start = physics.network_position().unwrap();
    for sample in advance(&mut physics, 1) {
        movement.enqueue_completed_physics(sample).unwrap();
    }
    apply(
        &mut movement,
        &mut physics,
        normal_move([12.5, start[1], 6.5]),
    );
    physics.queue_server_motion([1.0, 0.5, -0.5], 101);
    let sample = advance(&mut physics, 1).pop().unwrap();
    assert_near(sample.position, [4.5, start[1], 2.5]);
    assert_near(sample.velocity, [0.0, -0.0784, 0.0]);
    movement.enqueue_completed_physics(sample).unwrap();
    crate::movement::reconcile_physics_anchor(
        &mut movement,
        &mut physics,
        crate::movement::PhysicsAnchor {
            network_position: start,
            tick: 101,
            on_ground: true,
            velocity: Some([0.0; 3]),
        },
        PhysicsCorrectionMode::ReplayIfRetained,
        &Floor,
    )
    .unwrap();
    assert_near(physics.network_position().unwrap(), [4.5, start[1], 2.5]);
}

/// Float rounding belongs to the sent position, before converting back to collision feet.
#[test]
fn an_eased_height_uses_network_position_precision() {
    let (mut movement, mut physics, _, _) = owners();
    let start = physics.network_position().unwrap();
    let target = [12.5, start[1] + 0.875, 6.5];
    apply(&mut movement, &mut physics, normal_move(target));
    let sample = advance(&mut physics, 1).pop().unwrap();
    assert_eq!(sample.position[1], 2.911_676_6);
}

/// A position update followed by a marked landing still snaps and acknowledges once.
#[test]
fn an_actor_position_then_teleport_cancels_a_normal_landing() {
    let (mut movement, mut physics, _, _) = owners();
    let start = physics.network_position().unwrap();
    apply(
        &mut movement,
        &mut physics,
        normal_move([12.5, start[1], 6.5]),
    );
    for sample in advance(&mut physics, 1) {
        movement.enqueue_completed_physics(sample).unwrap();
    }
    sent_inputs(&mut movement);
    let target = [-20.5, start[1], -20.5];
    use protocol::test_support::packets::{ActorAbsoluteFixture, move_actor_absolute_event};
    let protocol::WorldEvent::Actor(protocol::ActorEvent::Move(actor_move)) =
        move_actor_absolute_event(ActorAbsoluteFixture {
            runtime_id: 42,
            flags: 1,
            position: target,
            ..Default::default()
        })
        .unwrap()
        .unwrap()
    else {
        panic!("absolute actor movement");
    };
    apply(
        &mut movement,
        &mut physics,
        CommittedControlEvent::LocalActorMove {
            sequence: 4,
            movement: actor_move,
            aim: [0.0; 2],
            resolved: ResolvedServerPosition {
                position: target,
                surface_anchor: None,
            },
        },
    );
    let mut teleport = normal_move(target);
    if let CommittedControlEvent::MovePlayer { movement, .. } = &mut teleport {
        movement.mode = protocol::MovePlayerMode::Teleport;
        movement.teleported = true;
    }
    apply(&mut movement, &mut physics, teleport);
    assert_eq!(physics.network_position(), Some(target));
    let samples = advance(&mut physics, 3);
    assert_eq!(samples.len(), 3);
    assert!(samples.iter().all(|sample| sample.position == target));
    for sample in samples {
        movement.enqueue_completed_physics(sample).unwrap();
    }
    let sent = sent_inputs(&mut movement);
    assert_eq!(
        sent.iter()
            .filter(|input| input.flag_names.contains(&"HandledTeleport"))
            .count(),
        1
    );
    assert_eq!(movement.pending_teleport_ack_admitted_ticks(), None);
}

/// A teleport supersedes an active ease and its already recorded steps.
#[test]
fn retained_teleport_cancels_active_and_recorded_easing() {
    for teleport_tick in [102, 101] {
        let (mut movement, mut physics, _, _) = owners();
        let start = physics.network_position().unwrap();
        for sample in advance(&mut physics, 1) {
            movement.enqueue_completed_physics(sample).unwrap();
        }
        apply(
            &mut movement,
            &mut physics,
            normal_move([9.5, start[1], 0.5]),
        );
        for sample in advance(&mut physics, 1) {
            movement.enqueue_completed_physics(sample).unwrap();
        }
        let target = [2.5, start[1], 0.5];
        let outcome = crate::movement::reconcile_move_player_teleport(
            &mut movement,
            &mut physics,
            target,
            teleport_tick,
            true,
            &Floor,
        )
        .unwrap();
        assert!(matches!(
            outcome,
            crate::movement::PhysicsCorrectionOutcome::Snapped { .. }
        ));
        assert_near(physics.network_position().unwrap(), target);
        advance(&mut physics, 3);
        assert_near(physics.network_position().unwrap(), target);
    }
}

/// A server move's ground flag counts for the live tick. A rewind through that tick takes the
/// ground flag of the correction instead, and with it the decision to jump.
#[test]
fn a_rewind_replaces_a_server_moves_ground_flag() {
    for (mode, packet_ground) in [
        (protocol::MovePlayerMode::Normal, true),
        (protocol::MovePlayerMode::Normal, false),
        (protocol::MovePlayerMode::Rotation, true),
        (protocol::MovePlayerMode::Rotation, false),
    ] {
        let (mut movement, mut physics, _, _) = owners();
        let start = [0.5, 12.620_01, 0.5];
        physics.reanchor_network_position(start, 100, false);
        movement.reset(7, 100, start);
        movement.set_source(MovementSource::Physics);
        let tick = |movement: &mut MovementTicker, physics: &mut LocalPhysicsController| {
            let input = sim::MovementInput {
                jumping: true,
                ..Default::default()
            };
            let frame = physics.advance(simulation_clock::TICK_DURATION, input, &Floor);
            assert!(frame.blocked.is_none());
            let sample = frame.samples[0].clone();
            movement.enqueue_completed_physics(sample.clone()).unwrap();
            sample
        };
        let anchor = tick(&mut movement, &mut physics);
        let mut packet = normal_move(anchor.position);
        if let CommittedControlEvent::MovePlayer { movement, .. } = &mut packet {
            movement.mode = mode;
            movement.on_ground = packet_ground;
        }
        apply(&mut movement, &mut physics, packet);
        let live = tick(&mut movement, &mut physics);
        assert_eq!(live.processed.jump_initiated, packet_ground);
        crate::movement::reconcile_prediction_correction(
            &mut movement,
            &mut physics,
            anchor.position,
            anchor.tick,
            !packet_ground,
            anchor.velocity,
            &Floor,
        )
        .unwrap();
        assert_eq!(physics.state().unwrap().velocity.y > 0.0, !packet_ground);
        let sent = sent_inputs(&mut movement);
        assert_eq!(
            sent.last().unwrap().flag_names.contains(&"StartJumping"),
            packet_ground
        );
    }
}

/// A Reset owns the ground flag over a rotation that arrived first, so a held jump cannot
/// launch from the airborne reset position, whether or not a tick ran between the packets.
#[test]
fn a_reset_replaces_an_earlier_rotation_ground_flag() {
    for (offset, ticks_between) in [(0.0, 0), (0.0, 1), (2.0, 0), (2.0, 1)] {
        let (mut movement, mut physics, _, _) = owners();
        let start = [0.5, 12.620_01, 0.5];
        physics.reanchor_network_position(start, 100, false);
        movement.reset(7, 100, start);
        movement.set_source(MovementSource::Physics);
        let tick = |movement: &mut MovementTicker, physics: &mut LocalPhysicsController| {
            let input = sim::MovementInput {
                jumping: true,
                ..Default::default()
            };
            let frame = physics.advance(simulation_clock::TICK_DURATION, input, &Floor);
            assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
            let sample = frame.samples[0].clone();
            movement.enqueue_completed_physics(sample.clone()).unwrap();
            sample
        };
        let anchor = tick(&mut movement, &mut physics);
        let mut packet = normal_move(anchor.position);
        if let CommittedControlEvent::MovePlayer { movement, .. } = &mut packet {
            movement.mode = protocol::MovePlayerMode::Rotation;
        }
        apply(&mut movement, &mut physics, packet);
        assert!(physics.state().unwrap().on_ground);
        for _ in 0..ticks_between {
            assert!(tick(&mut movement, &mut physics).processed.jump_initiated);
        }
        if let CommittedControlEvent::MovePlayer {
            movement, resolved, ..
        } = &mut packet
        {
            movement.mode = protocol::MovePlayerMode::Reset;
            movement.on_ground = false;
            movement.source_tick = anchor.tick;
            resolved.position[0] += offset;
        }
        apply(&mut movement, &mut physics, packet);
        let state = physics.state().unwrap();
        assert!(
            !state.on_ground && state.velocity.y <= 0.0,
            "{offset}, {ticks_between}"
        );
        let landed = tick(&mut movement, &mut physics);
        assert!(
            !landed.processed.jump_initiated,
            "{offset}, {ticks_between}"
        );
        assert!(landed.velocity[1] < 0.0);
    }
}

#[test]
fn in_place_moves_leave_their_offset_as_velocity() {
    for (mode, x) in [
        (protocol::MovePlayerMode::Rotation, 2.0),
        (protocol::MovePlayerMode::Normal, 72.0),
    ] {
        let (mut movement, mut physics, _, _) = owners();
        let start = physics.network_position().unwrap();
        let mut control = normal_move([x, start[1] + 0.5, start[2]]);
        let CommittedControlEvent::MovePlayer {
            movement: event, ..
        } = &mut control
        else {
            unreachable!()
        };
        event.mode = mode;
        apply(&mut movement, &mut physics, control);
        let velocity = physics.state().unwrap().velocity;
        assert_eq!(velocity.x as f32, x - start[0]);
        assert_eq!(velocity.y as f32, start[1] + 0.5 - start[1]);
        assert_eq!(velocity.z, 0.0);
    }
}

#[test]
fn a_reset_move_always_stops_the_player_and_travel_continues() {
    for (stamp, history) in [(0, 2), (101, 0), (102, 0)] {
        let (mut movement, mut physics, _, _) = owners();
        physics.queue_server_motion([0.3, 0.0, 0.0], 0);
        for sample in advance(&mut physics, 2) {
            movement.enqueue_completed_physics(sample).unwrap();
        }
        let position = physics.network_position().unwrap();
        let mut control = normal_move(position);
        let CommittedControlEvent::MovePlayer {
            movement: event, ..
        } = &mut control
        else {
            unreachable!()
        };
        event.mode = protocol::MovePlayerMode::Reset;
        event.source_tick = stamp;
        apply(&mut movement, &mut physics, control);
        assert_eq!(physics.state().unwrap().velocity, sim::Vec3::ZERO);
        assert_eq!(physics.network_position(), Some(position));
        assert_eq!(physics.history_len(), history, "stamp {stamp}");
    }
}
