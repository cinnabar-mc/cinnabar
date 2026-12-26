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

/// A nearly matching correction normally confirms the prediction. Once an earlier edit of its
/// batch rewound past it, it places the player exactly.
#[test]
fn a_correction_applies_exactly_after_its_batch_rewound() {
    for rewound in [false, true] {
        let (mut physics, mut ticker) = walked_physics(4);
        if rewound {
            crate::movement::reconcile_timeline_rewind(&mut ticker, &mut physics, 101, &WORLD)
                .unwrap();
        }
        let sent = physics.sample_at(102).unwrap().position;
        let corrected = [sent[0] + 0.001, sent[1], sent[2]];
        correct(&mut ticker, &mut physics, corrected, 102);
        let moved = physics.state().unwrap().position.x != 0.0;
        assert_eq!(moved, rewound);
    }
}

/// An attribute that follows a correction in one batch reaches the ticks the correction replays.
#[test]
fn an_attribute_behind_a_correction_reaches_its_replayed_ticks() {
    let (mut physics, mut ticker) = walked_physics(4);
    correct(&mut ticker, &mut physics, [3.0, 2.620_01, 6.0], 102);
    assert_eq!(physics.batch_rewind(), Some(102));
    let slow = attribute(0.2, 0.2, None);
    assert!(
        physics
            .retime_movement_speed(102, MovementSpeedUpdate::Attribute(slow))
            .is_some()
    );
    run_one_tick(&mut physics, &WORLD);
    assert_eq!(physics.batch_rewind(), None);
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

/// The server's echo of an earlier speed must not undo a sprint started since.
#[test]
fn an_attribute_equal_to_its_stamped_tick_is_a_repeat() {
    let (mut physics, _) = walked_physics(2);
    let walking = attribute(f64::from(0.1_f32), 0.1, None);
    physics.retime_movement_speed(101, MovementSpeedUpdate::Attribute(walking));
    run_one_tick(&mut physics, &WORLD);
    assert!(physics.recorded_speed_matches(102, &walking));
    assert!(!physics.recorded_speed_matches(102, &attribute(0.2, 0.2, None)));
    assert!(!physics.recorded_speed_matches(0, &walking));
}
