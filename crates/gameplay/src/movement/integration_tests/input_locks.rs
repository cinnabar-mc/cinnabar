#[test]
fn server_input_locks_filter_processed_input_and_keep_raw_device_vectors() {
    let mut physics = LocalPhysicsController::default();
    let position = [0.0, 1.0 + protocol::PLAYER_NETWORK_OFFSET, 0.0];
    physics.reanchor_network_position(position, 100, true);
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 100, position);
    ticker.set_source(MovementSource::Physics);
    let mut locals = super::LocomotionState::default();
    let mut effects = super::LocalMovementEffectTimeline::default();
    let mut speed = super::LocalMovementSpeedAuthority::default();
    for (index, locked) in [true, false].into_iter().enumerate() {
        let mut frame = speed_frame(Default::default());
        frame.now += Duration::from_millis(index as u64 * 50);
        frame.facts.input_locks = protocol::ClientInputLocks::from_bits(if locked {
            protocol::ClientInputLock::Movement as u32
        } else {
            0
        });
        frame.raw_movement = [0.25, 1.0];
        frame.analogue_movement = frame.raw_movement;
        frame.jump.held = true;
        frame.sneak.held = true;
        frame.movement_buttons.forward = true;
        assert!(locals.advance(
            frame,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedFloor(1)
        ));
        let sample = physics.sample_at(101 + index as u64).unwrap();
        assert_eq!(sample.raw_move_vector, [0.25, 1.0]);
        assert_eq!(sample.analogue_move_vector, [0.25, 1.0]);
        assert_eq!(sample.jumping, !locked);
        assert_eq!(sample.sneaking, !locked);
        assert_eq!(sample.move_vector[1] > 0.0, !locked);
        assert_eq!(sample.input.movement_buttons.forward, !locked);
    }
}

fn forward_left_under(
    locks: &[protocol::ClientInputLock],
    movement_buttons: semantic_input::MovementButtons,
) -> super::PhysicsMovementSample {
    let mut physics = LocalPhysicsController::default();
    let position = [0.0, 1.0 + protocol::PLAYER_NETWORK_OFFSET, 0.0];
    physics.reanchor_network_position(position, 100, true);
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 100, position);
    ticker.set_source(MovementSource::Physics);
    let mut frame = speed_frame(Default::default());
    frame.raw_movement = [-1.0, 1.0];
    frame.movement = semantic_input::clamp_movement_vector(frame.raw_movement);
    frame.analogue_movement = [0.0; 2];
    frame.movement_buttons = movement_buttons;
    frame.facts.input_locks = protocol::ClientInputLocks::from_bits(
        locks.iter().fold(0, |bits, lock| bits | *lock as u32),
    );
    assert!(super::LocomotionState::default().advance(
        frame,
        &mut physics,
        &mut ticker,
        &mut super::LocalMovementEffectTimeline::default(),
        &mut super::LocalMovementSpeedAuthority::default(),
        &VersionedFloor(1)
    ));
    physics.sample_at(101).unwrap().clone()
}

#[test]
fn locking_one_side_of_a_diagonal_keeps_full_speed_on_the_other() {
    use protocol::ClientInputLock::{MoveForward, MoveLeft};
    let buttons = semantic_input::MovementButtons {
        forward: true,
        left: true,
        ..Default::default()
    };
    let strafe = forward_left_under(&[MoveForward], buttons).move_vector;
    let forward = forward_left_under(&[MoveLeft], buttons).move_vector;
    assert_eq!(strafe, [-1.0, 0.0]);
    assert_eq!(forward, [0.0, 1.0]);
}

#[test]
fn a_locked_dpad_diagonal_presses_its_other_side() {
    use protocol::ClientInputLock::{MoveForward, MoveLeft};
    let dpad = semantic_input::MovementButtons {
        forward_left: true,
        ..Default::default()
    };
    for (locks, expected) in [
        (&[][..], dpad),
        (
            &[MoveLeft],
            semantic_input::MovementButtons {
                forward: true,
                ..Default::default()
            },
        ),
        (
            &[MoveForward],
            semantic_input::MovementButtons {
                left: true,
                ..Default::default()
            },
        ),
        (&[MoveForward, MoveLeft], Default::default()),
    ] {
        let sample = forward_left_under(locks, dpad);
        assert_eq!(sample.input.movement_buttons, expected, "{locks:?}");
    }
}

#[test]
fn server_input_locks_block_dismount_and_its_trigger_until_unlock() {
    use protocol::ClientInputLock::{Dismount, Jump, Movement, Sneak};
    // Both buttons are pressed together; a boat dismounts through whichever one is allowed.
    for (ride, locks, locked_sends) in [
        (super::RideKind::Boat, vec![Jump], 1),
        (super::RideKind::Boat, vec![Sneak], 1),
        (super::RideKind::Boat, vec![Jump, Sneak], 0),
        (super::RideKind::Boat, vec![Dismount], 0),
        (super::RideKind::Boat, vec![Movement], 0),
        (super::RideKind::Other, vec![Sneak], 0),
        (super::RideKind::Other, vec![Dismount], 0),
        (super::RideKind::Other, vec![Movement], 0),
    ] {
        let mut locals = super::LocomotionState::default();
        let mut frame = speed_frame(Default::default());
        frame.facts.ride = Some(ride);
        frame.facts.mount_runtime_id = Some(7);
        frame.facts.input_locks = protocol::ClientInputLocks::from_bits(
            locks.iter().fold(0, |bits, lock| bits | *lock as u32),
        );
        frame.jump.pressed = true;
        frame.sneak.pressed = true;
        locals.observe_dismount(&frame, 1);
        let mut sends = 0;
        locals.flush_dismount([0.0; 3], |_| {
            sends += 1;
            Ok(())
        });
        assert_eq!(sends, locked_sends, "{ride:?} {locks:?}");
        if locked_sends == 1 {
            continue;
        }
        frame.facts.input_locks = Default::default();
        locals.observe_dismount(&frame, 1);
        locals.flush_dismount([0.0; 3], |_| {
            sends += 1;
            Ok(())
        });
        assert_eq!(sends, 1, "{ride:?} {locks:?} after unlock");
    }
}
