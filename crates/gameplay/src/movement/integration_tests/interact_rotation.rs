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

/// An aim policy without a target leaves the drawn frame's aim, and one with a target replaces it.
#[test]
fn an_untargeted_policy_keeps_the_drawn_aim() {
    let mut ticker = queued([looking(50, [10.3, 20.7], drawn([4.0, 15.0]))]);
    let before = ticker.pending_snapshots()[0];
    assert!(ticker.publish_interaction_aim(before.tick, None));
    assert_eq!(ticker.pending_snapshots()[0], before);
    assert_looks_along(before.interact_rotation, [4.0, 15.0]);
    assert!(ticker.publish_interaction_aim(before.tick, Some([1.0, 1.0, 0.0])));
    assert_looks_along(
        ticker.pending_snapshots()[0].interact_rotation,
        [-45.0, -90.0],
    );
}
