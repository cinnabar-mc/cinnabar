//! Touch control modes and the tap, hold and turn gestures of the world under the controls.

use std::time::Duration;

use crate::TouchContact;

/// Bedrock's touch control mode, which a touch client also reports as its interaction model.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TouchControlMode {
    /// Joystick movement; tapping or holding the world interacts where the finger is.
    #[default]
    Touch,
    /// Joystick movement; attack and use buttons act on the crosshair.
    Crosshair,
    /// Classic D-pad movement; tapping or holding the world interacts where the finger is.
    Classic,
}

impl TouchControlMode {
    /// Whether the world takes taps and holds and picks along the finger instead of the crosshair.
    #[must_use]
    pub const fn interacts_by_touch(self) -> bool {
        !matches!(self, Self::Crosshair)
    }

    /// Whether movement uses the classic D-pad instead of the joystick.
    #[must_use]
    pub const fn uses_dpad(self) -> bool {
        matches!(self, Self::Classic)
    }
}

/// Travel in screen widths that disqualifies a Classic tap or pending hold.
const CLASSIC_DRAG_TRAVEL: f32 = 0.05;
/// Distance from touchdown through which joystick Touch waits before turning.
const TOUCH_DRAG_PIXELS: f32 = 10.0;
/// A single Classic step longer than this many logical pixels is a jump in the reported position
/// rather than finger travel.
const MAX_STEP_PIXELS: f32 = 200.0;
/// A still finger held this long becomes a hold.
const HOLD_AFTER: Duration = Duration::from_millis(400);
/// A still finger lifted within this long is a tap.
const TAP_WITHIN: Duration = Duration::from_millis(250);

/// Classic classifies cumulative travel. Joystick Touch measures from the last turn,
/// keeping touchdown as its origin until the first turn.
#[derive(Clone, Copy, Debug)]
enum Motion {
    Classic { travel: f32 },
    Touch { previous: [f32; 2], turning: bool },
}

/// A world touch's classified gesture this frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TouchGesture {
    /// Lifted quickly before starting a drag.
    Tap,
    /// Became a hold this frame.
    HoldStarted,
    /// A holding finger lifted.
    HoldEnded,
}

#[derive(Clone, Copy, Debug)]
struct Gesture {
    contact_id: u64,
    started: Duration,
    motion: Motion,
    holding: bool,
}

/// Test the minimum displacement after allowing for rounding each endpoint to logical
/// pixels and back. Only the comparison needs this allowance, not the routed delta.
fn past_touch_threshold(from: [f32; 2], to: [f32; 2]) -> bool {
    let distance = |a: f32, b: f32| {
        let rounding = (a.abs() + b.abs()) * f32::EPSILON;
        ((a - b).abs() - rounding).max(0.0)
    };
    distance(from[0], to[0]).hypot(distance(from[1], to[1])) > TOUCH_DRAG_PIXELS
}

impl Gesture {
    /// A drag prevents a new tap or hold, but does not interrupt a hold in progress.
    fn dragging(&self) -> bool {
        match self.motion {
            Motion::Classic { travel } => travel >= CLASSIC_DRAG_TRAVEL,
            Motion::Touch { turning, .. } => turning,
        }
    }

    /// Classifies travel separately from look motion. Classic always passes its delta through.
    fn apply_motion(
        &mut self,
        sample: &mut TouchContact,
        size: [f32; 2],
        positions: impl Iterator<Item = [f32; 2]>,
    ) {
        match &mut self.motion {
            Motion::Classic { travel } => {
                let step = (sample.delta[0] * size[0]).hypot(sample.delta[1] * size[1]);
                if step <= MAX_STEP_PIXELS {
                    *travel += step / size[0];
                }
            }
            Motion::Touch { previous, turning } => {
                // A finger can cross the threshold and return inside it in a single frame.
                let from = *previous;
                for position in positions {
                    if *turning || past_touch_threshold(from, position) {
                        *turning = true;
                        *previous = position;
                    }
                }
                sample.delta = std::array::from_fn(|i| (previous[i] - from[i]) / size[i]);
            }
        }
    }
}

/// Classifies taps and holds and filters look motion for world touches.
#[derive(Clone, Debug, Default)]
pub struct TouchGestures {
    gestures: Vec<Gesture>,
}

impl TouchGestures {
    /// Updates a world contact in viewport fractions, leaving this frame's look movement in
    /// `sample.delta`. Classic classifies in logical pixels. Joystick Touch takes physical
    /// dimensions and ordered physical positions, starting with touchdown on the first frame.
    pub fn advance(
        &mut self,
        sample: &mut TouchContact,
        mode: TouchControlMode,
        size: [f32; 2],
        positions: impl IntoIterator<Item = [f32; 2]>,
        now: Duration,
    ) -> Option<TouchGesture> {
        let contact_id = sample.contact_id;
        let mut positions = positions.into_iter();
        let gesture = match self
            .gestures
            .iter_mut()
            .find(|g| g.contact_id == contact_id)
        {
            Some(gesture) => gesture,
            None => {
                let motion = if mode == TouchControlMode::Classic {
                    Motion::Classic { travel: 0.0 }
                } else {
                    Motion::Touch {
                        previous: positions.next().unwrap_or_default(),
                        turning: false,
                    }
                };
                self.gestures.push_mut(Gesture {
                    contact_id,
                    started: now,
                    motion,
                    holding: false,
                })
            }
        };
        gesture.apply_motion(sample, size, positions);
        if !gesture.holding
            && !gesture.dragging()
            && now.saturating_sub(gesture.started) >= HOLD_AFTER
        {
            gesture.holding = true;
            return Some(TouchGesture::HoldStarted);
        }
        None
    }

    /// Forgets fingers that `keep` rejects without completing a gesture, as on a cancelled touch.
    pub fn retain(&mut self, mut keep: impl FnMut(u64) -> bool) {
        self.gestures.retain(|gesture| keep(gesture.contact_id));
    }

    /// Finishes a lifted finger, returning a tap or the end of its hold.
    pub fn end(&mut self, contact_id: u64, now: Duration) -> Option<TouchGesture> {
        let index = self
            .gestures
            .iter()
            .position(|gesture| gesture.contact_id == contact_id)?;
        let gesture = self.gestures.remove(index);
        if gesture.holding {
            Some(TouchGesture::HoldEnded)
        } else if !gesture.dragging() && now.saturating_sub(gesture.started) <= TAP_WITHIN {
            Some(TouchGesture::Tap)
        } else {
            None
        }
    }

    /// Forgets every finger without completing a gesture, as on focus loss.
    pub fn clear(&mut self) {
        self.gestures.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use TouchControlMode::{Classic, Touch};

    const SIZE: [f32; 2] = [1000.0, 500.0];

    /// Samples one finger on a rectangular screen, in pixels relative to touchdown.
    fn drag(
        gestures: &mut TouchGestures,
        mode: TouchControlMode,
        from: [f32; 2],
        to: [f32; 2],
        at: u64,
    ) -> ([f32; 2], Option<TouchGesture>) {
        let mut sample = TouchContact {
            contact_id: 1,
            activity_sequence: 0,
            position: std::array::from_fn(|i| 0.5 + to[i] / SIZE[i]),
            delta: std::array::from_fn(|i| (to[i] - from[i]) / SIZE[i]),
            hit_id: Some(crate::touch::LOOK_SURFACE),
        };
        let event = gestures.advance(&mut sample, mode, SIZE, [from, to], ms(at));
        (sample.delta, event)
    }

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn only_the_classic_mode_uses_the_dpad_and_crosshair_aims_by_crosshair() {
        assert!(TouchControlMode::Classic.uses_dpad() && !TouchControlMode::Touch.uses_dpad());
        assert!(!TouchControlMode::Crosshair.interacts_by_touch());
    }

    #[test]
    fn joystick_touch_turns_just_beyond_ten_pixels() {
        let mut gestures = TouchGestures::default();
        let start = [0.; 2];
        let edge = [10., 0.];
        let turn = [11., 0.];
        assert_eq!(drag(&mut gestures, Touch, start, edge, 16), ([0.; 2], None));
        assert_eq!(
            drag(&mut gestures, Touch, edge, turn, 32),
            ([0.011, 0.], None)
        );
        assert_eq!(
            drag(&mut gestures, Touch, turn, edge, 48),
            ([-0.001, 0.], None)
        );
        assert_eq!(gestures.end(1, ms(64)), None);
    }

    #[test]
    fn scaled_diagonal_at_ten_pixels_waits_and_keeps_the_first_subpixel_turn() {
        let mut gestures = TouchGestures::default();
        let physical = |x: f32| x / 3.5 * 3.5;
        let start = [physical(220.875), 100.];
        let edge = [physical(228.875), 106.];
        let turn = [physical(228.875), 106.01];
        assert_eq!(drag(&mut gestures, Touch, start, edge, 0).0, [0.; 2]);
        assert_eq!(
            drag(&mut gestures, Touch, edge, turn, 16).0,
            std::array::from_fn(|i| (turn[i] - start[i]) / SIZE[i])
        );
    }

    #[test]
    fn joystick_touch_measures_displacement_in_pixels_not_path_length() {
        let mut gestures = TouchGestures::default();
        let mut from = [0.; 2];
        for to in [[8., 6.], [-6., -8.], [0., 10.]] {
            assert_eq!(drag(&mut gestures, Touch, from, to, 0).0, [0.; 2]);
            from = to;
        }
        assert_eq!(
            drag(&mut gestures, Touch, from, [6., 9.], 16).0,
            [0.006, 0.018]
        );
    }

    #[test]
    fn a_quick_lift_can_tap_after_small_movements_and_a_slow_one_does_nothing() {
        for mode in [Touch, Classic] {
            let mut gestures = TouchGestures::default();
            let (look, _) = drag(&mut gestures, mode, [0.; 2], [1., 1.], 0);
            assert_eq!(
                look,
                if mode == Classic {
                    [0.001, 0.002]
                } else {
                    [0.; 2]
                }
            );
            assert_eq!(gestures.end(1, ms(250)), Some(TouchGesture::Tap));
            drag(&mut gestures, mode, [0.; 2], [0.; 2], 0);
            assert_eq!(gestures.end(1, ms(300)), None);
        }
    }

    #[test]
    fn a_still_finger_holds_until_lift_even_when_turning() {
        for mode in [Touch, Classic] {
            let mut gestures = TouchGestures::default();
            let mut advance = |from, to, at| drag(&mut gestures, mode, [from, 0.], [to, 0.], at);
            assert_eq!(advance(0., 0., 0), ([0.; 2], None));
            assert_eq!(advance(0., 0., 399), ([0.; 2], None));
            assert_eq!(
                advance(0., 0., 400),
                ([0.; 2], Some(TouchGesture::HoldStarted))
            );
            if mode == Classic {
                assert_eq!(advance(0., 1., 410), ([0.001, 0.], None));
                assert_eq!(advance(1., 0., 420), ([-0.001, 0.], None));
            }
            assert_eq!(advance(0., 60., 520), ([0.06, 0.], None));
            assert_eq!(gestures.end(1, ms(600)), Some(TouchGesture::HoldEnded));
        }
    }

    #[test]
    fn classic_travel_disqualifies_a_tap_even_after_reversing() {
        let mut gestures = TouchGestures::default();
        let start = [0.; 2];
        let away = [30., 0.];
        assert_eq!(drag(&mut gestures, Classic, start, away, 0).0, [0.03, 0.]);
        assert_eq!(drag(&mut gestures, Classic, away, start, 16).0, [-0.03, 0.]);
        assert_eq!(gestures.end(1, ms(32)), None);
    }

    #[test]
    fn a_position_jump_is_not_classic_travel() {
        let mut gestures = TouchGestures::default();
        drag(&mut gestures, Classic, [0.; 2], [300., 0.], 0);
        assert_eq!(gestures.end(1, ms(100)), Some(TouchGesture::Tap));
    }
}
