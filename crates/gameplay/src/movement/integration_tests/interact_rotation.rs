use super::*;
use crate::movement::{LocomotionState, MovementTicker, PhysicsFrameInput};

/// The look table's rounding, in degrees.
const TABLE_ERROR: f32 = 0.02;

/// The direction a frame drawn along `[pitch, yaw]` leaves for clicks.
fn drawn([pitch, yaw]: [f32; 2]) -> Option<[f32; 3]> {
    let direction = sim::view_direction(pitch, yaw);
    Some([direction.x as f32, direction.y as f32, direction.z as f32])
}

/// Asserts that `rotation` looks along `aim`, both `[pitch, yaw]`.
fn assert_looks_along(rotation: [f32; 2], aim: [f32; 2]) {
    let offset = [
        rotation[0] - aim[0],
        sim::wrap_degrees(rotation[1] - aim[1]),
    ];
    assert!(
        offset.iter().all(|axis| axis.abs() < TABLE_ERROR),
        "{rotation:?} against {aim:?}"
    );
}

/// Runs frames that each look along an aim after the last frame drew another, and returns the
/// ticks they queue.
fn queued(frames: impl IntoIterator<Item = PhysicsFrameInput>) -> MovementTicker {
    let (mut physics, mut ticker) = walked_physics(0);
    let mut locals = LocomotionState::default();
    for frame in frames {
        assert!(locals.advance(
            frame,
            &mut physics,
            &mut ticker,
            &mut Default::default(),
            &mut Default::default(),
            &VersionedFloor(1),
        ));
    }
    ticker
}

/// A frame of `millis` looking along `aim` after a frame drawn along `aimed`.
fn looking(millis: u64, aim: [f32; 2], aimed: Option<[f32; 3]>) -> PhysicsFrameInput {
    PhysicsFrameInput {
        delta: Duration::from_millis(millis),
        pitch: aim[0],
        yaw: aim[1],
        interaction_aim: aimed,
        ..speed_frame(Default::default())
    }
}

/// Every tick reports the frame drawn before it beside its own body aim, in frames shorter than
/// a tick and in one that runs two.
#[test]
fn a_tick_reports_the_aim_of_the_frame_drawn_before_it() {
    let aim = |frame: u8| {
        let turned = f32::from(frame) * 3.0;
        [turned - 20.0, sim::wrap_degrees(170.0 + turned)]
    };
    for (millis, frames, ticks) in [(10, 20, 4), (25, 8, 4), (100, 3, 6)] {
        let ticker = queued((1..=frames).map(|n| looking(millis, aim(n), drawn(aim(n - 1)))));
        let sent = ticker.pending_snapshots();
        assert_eq!(sent.len(), ticks);
        for (index, input) in sent.iter().enumerate() {
            let frame = ((index as u64 + 1) * 50).div_ceil(millis) as u8;
            assert_eq!([input.pitch, input.yaw], aim(frame), "{millis} ms");
            assert_looks_along(input.interact_rotation, aim(frame - 1));
        }
    }
}

/// Standing still, or with no frame drawn since a server reset, a tick reports its own aim.
#[test]
fn an_unturned_or_undrawn_tick_reports_its_own_aim() {
    let aim = [12.3, -45.6];
    for aimed in [drawn(aim), None, Some([0.0; 3]), Some([f32::NAN; 3])] {
        let ticker = queued([looking(50, aim, aimed)]);
        let input = ticker.pending_snapshots()[0];
        assert_eq!([input.pitch, input.yaw], aim);
        assert_looks_along(input.interact_rotation, aim);
    }
}

/// A click between ticks is reported by the tick it precedes and no later one, unless a server
/// reset revokes it; a replayed correction keeps it.
#[test]
fn a_click_between_ticks_names_the_next_tick_aim() {
    let clicked = [-30.0, 60.0];
    let body = [10.0, 20.0];
    for reset in [false, true] {
        let mut ticker = queued([]);
        let tick = ticker.next_tick();
        assert!(!ticker.report_click_aim(tick + 1, drawn(clicked).unwrap()));
        assert!(ticker.report_click_aim(tick, drawn(clicked).unwrap()));
        if reset {
            ticker.position_authority_changed();
        } else {
            ticker.correction_authority_changed(false);
        }
        for expected in [if reset { [4.0, 15.0] } else { clicked }, [4.0, 15.0]] {
            let mut sample = completed_sample(ticker.next_tick(), [0.0, 2.620_01, 0.0]);
            [sample.pitch, sample.yaw] = body;
            ticker
                .enqueue_completed_physics_at(sample, None, drawn([4.0, 15.0]), None)
                .unwrap();
            let input = *ticker.pending_snapshots().last().unwrap();
            assert_eq!([input.pitch, input.yaw], body);
            assert_looks_along(input.interact_rotation, expected);
        }
    }
}

/// Frames pick from the aim the last tick started from towards the live one, a snap restarts them
/// there, and a controller that has not ticked picks along the live aim.
#[test]
fn a_frame_aim_follows_the_fraction_of_the_tick() {
    let (mut physics, _) = walked_physics(0);
    let live = [-170.0, 40.0];
    assert_eq!(physics.frame_aim(live), live);
    let turned = MovementInput {
        yaw_degrees: 170.0,
        ..MovementInput::default()
    };
    let context = PhysicsSampleContext {
        pitch: 20.0,
        ..Default::default()
    };
    physics.advance_with_context(
        Duration::from_millis(50),
        turned,
        context,
        &VersionedFloor(1),
    );
    assert_eq!(physics.frame_aim(live), [170.0, 20.0]);
    physics.advance_with_context(
        Duration::from_millis(20),
        turned,
        context,
        &VersionedFloor(1),
    );
    let [yaw, pitch] = physics.frame_aim(live);
    assert!(
        (yaw - 178.0).abs() < 1.0e-3 && (pitch - 28.0).abs() < 1.0e-3,
        "{yaw} {pitch}"
    );
    assert_eq!(physics.frame_aim([170.0, 20.0]), [170.0, 20.0]);
    physics.snap_frame_aim(live);
    assert_eq!(physics.frame_aim(live), live);
}

/// A target is chosen for one tick, so of a frame's two ticks only the first reports it. Mining on
/// the second that followed the target reports it there too.
#[test]
fn a_catch_up_frame_reports_its_target_once() {
    let (crosshair, target) = ([4.0, 15.0], [-20.0, 70.0]);
    for (millis, ticks) in [(50, 1), (100, 2)] {
        let mut frame = looking(millis, [10.0, 20.0], drawn(crosshair));
        frame.assisted_aim = drawn(target);
        let ticker = queued([frame, looking(50, [10.0, 20.0], drawn(crosshair))]);
        let sent = ticker.pending_snapshots();
        assert_eq!(sent.len(), ticks + 1);
        assert_looks_along(sent[0].interact_rotation, target);
        for input in &sent[1..] {
            assert_looks_along(input.interact_rotation, crosshair);
        }
    }
}

/// Just short of a tick the fraction of it rounds to one in 32 bits, which would drop the rest of
/// the turn.
#[test]
fn a_frame_a_nanosecond_before_a_tick_keeps_its_share_of_the_turn() {
    let (mut physics, _) = walked_physics(0);
    let start = MovementInput::default();
    let context = PhysicsSampleContext {
        pitch: 80.0,
        ..Default::default()
    };
    physics.advance_with_context(
        Duration::from_millis(50),
        start,
        context,
        &VersionedFloor(1),
    );
    let short = Duration::from_nanos(49_999_999);
    physics.advance_with_context(short, start, context, &VersionedFloor(1));
    // Near zero a 32-bit angle can still hold what is left.
    let [_, pitch] = physics.frame_aim([0.0, 0.0]);
    assert!(pitch > 0.0 && pitch < 1.0e-5, "{pitch}");
}

#[test]
fn full_keyboard_turns_once_per_tick_and_preserves_the_last_drawn_pick() {
    use semantic_input::KeyboardLook;
    let aim = [-30.0, 150.0];
    let mut frame = looking(100, aim, drawn(aim));
    frame.keyboard_look = KeyboardLook::Turn {
        yaw: 45.0,
        pitch: -45.0,
    };
    let ticker = queued([frame]);
    let sent = ticker.pending_snapshots();
    assert_eq!(sent.len(), 2);
    for (input, expected) in sent.iter().zip([[-75.0, -165.0], [-90.0, -120.0]]) {
        assert_eq!([input.pitch, input.yaw], expected);
        assert_looks_along(input.interact_rotation, aim);
    }
}

#[test]
fn full_keyboard_center_levels_pitch_unless_the_camera_is_locked() {
    use protocol::{ClientInputLock, ClientInputLocks};
    for (lock, expected) in [(0, 0.0), (ClientInputLock::Camera as u32, 27.0)] {
        let mut frame = looking(50, [27.0, 80.0], None);
        frame.keyboard_look = semantic_input::KeyboardLook::Center;
        frame.facts.input_locks = ClientInputLocks::from_bits(lock);
        let ticker = queued([frame]);
        let input = ticker.pending_snapshots()[0];
        assert_eq!([input.pitch, input.yaw], [expected, 80.0]);
    }
}

#[test]
fn full_keyboard_obeys_the_camera_lock_in_direct_physics_calls() {
    use protocol::{ClientInputLock, ClientInputLocks};
    use semantic_input::KeyboardLook;

    let (mut physics, _) = walked_physics(0);
    let context = PhysicsSampleContext {
        pitch: 25.0,
        ..Default::default()
    };
    for look in [
        KeyboardLook::Turn {
            yaw: 45.0,
            pitch: -15.0,
        },
        KeyboardLook::Center,
    ] {
        for locked in [true, false] {
            let mut context = context;
            if locked {
                context.input.locks = ClientInputLocks::from_bits(ClientInputLock::Camera as u32);
            }
            context.keyboard_look = look;
            let frame = physics.advance_with_context(
                simulation_clock::TICK_DURATION,
                MovementInput::default(),
                context,
                &VersionedFloor(1),
            );
            let sample = &frame.samples[0];
            let expected = match (locked, look) {
                (true, _) => [0.0, 25.0],
                (_, KeyboardLook::Center) => [0.0, 0.0],
                _ => [45.0, 10.0],
            };
            assert_eq!([sample.yaw, sample.pitch], expected);
            let mut shown = None;
            physics.publish_eased_rotation(|aim| {
                shown = Some(aim);
                aim
            });
            assert_eq!(shown, (!locked).then_some(expected));
        }
    }
}

#[test]
fn full_keyboard_horizontal_turns_keep_pitch_through_a_server_ease_past_vertical() {
    let (mut physics, _) = walked_physics(0);
    let world = VersionedFloor(1);
    let position = physics.network_position().unwrap();
    assert!(physics.start_server_movement_lerp(position, true, Default::default(), &world));
    physics.set_server_movement_lerp_rotation([0.0, 170.0]);
    let frame = physics.advance_with_context(
        simulation_clock::TICK_DURATION * 3,
        MovementInput::default(),
        PhysicsSampleContext {
            pitch: 80.0,
            keyboard_look: semantic_input::KeyboardLook::Turn {
                yaw: 15.0,
                pitch: 0.0,
            },
            ..Default::default()
        },
        &world,
    );
    let pitches: Vec<_> = frame.samples.iter().map(|sample| sample.pitch).collect();
    assert_eq!(pitches, [110.0, 140.0, 170.0]);
    for (sample, yaw) in frame.samples.iter().zip([15.0, 22.5, 15.0]) {
        assert_eq!([sample.yaw, sample.head_yaw], [yaw; 2]);
    }
}
