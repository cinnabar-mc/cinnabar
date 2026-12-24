//! The spring that swings the first-person hand with camera turns in both Bedrock profiles.

use glam::Vec2;

/// Longer frames turn and settle the spring as if they took this long.
const MAX_FRAME_SECONDS: f32 = 0.2;
const MAX_STEP_SECONDS: f32 = 1.0 / 120.0;
/// The filtered turn speed keeps this share each frame and takes the rest from the new frame.
const TURN_KEEP: f32 = 0.8;
const TURN_GAIN: f32 = 0.2;
const MAX_TURN_DEGREES_PER_SECOND: f32 = 50.0;
const DRIVE: f32 = 90.0;
const STIFFNESS: f32 = 900.0;
const DAMPING: f32 = 42.0;

/// Spring state in Minecraft degrees, with pitch (down positive) in X and yaw (right) in Y.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HandSwaySpring {
    look: Option<Vec2>,
    turn_speed: Vec2,
    angle: Vec2,
    velocity: Vec2,
}

impl HandSwaySpring {
    /// Steps one rendered frame toward the `[pitch, yaw]` look. A frame without elapsed time
    /// leaves its turn to the next one.
    pub fn advance(&mut self, look: [f32; 2], frame_seconds: f32) {
        let look = Vec2::from_array(look);
        if !look.is_finite() {
            return;
        }
        let Some(previous) = self.look else {
            self.look = Some(look);
            return;
        };
        if !frame_seconds.is_finite() || frame_seconds <= 0.0 {
            return;
        }
        self.look = Some(look);
        let mut remaining = frame_seconds.min(MAX_FRAME_SECONDS);
        let turn = Vec2::new(look.x - previous.x, wrap_degrees(look.y - previous.y));
        self.turn_speed = (self.turn_speed * TURN_KEEP + turn / remaining * TURN_GAIN).clamp(
            Vec2::splat(-MAX_TURN_DEGREES_PER_SECOND),
            Vec2::splat(MAX_TURN_DEGREES_PER_SECOND),
        );
        while remaining > 0.0 {
            let step = remaining.min(MAX_STEP_SECONDS);
            remaining -= step;
            let acceleration =
                self.turn_speed * DRIVE - self.angle * STIFFNESS - self.velocity * DAMPING;
            self.velocity += acceleration * step;
            self.angle += self.velocity * step;
        }
    }

    /// Takes the next look as a new heading, so a relocated camera does not swing the hand.
    pub fn rebase(&mut self) {
        self.look = None;
    }

    /// Hand `(pitch, yaw)` turns in radians, applied about X and then Y.
    #[must_use]
    pub fn radians(&self) -> (f32, f32) {
        (self.angle.x.to_radians(), self.angle.y.to_radians())
    }
}

fn wrap_degrees(degrees: f32) -> f32 {
    (degrees + 180.0).rem_euclid(360.0) - 180.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f32 = 1.0 / 60.0;

    /// Turns at `[pitch, yaw]` degrees per second for `seconds` of `frame`-long frames.
    fn turned(rate: [f32; 2], frame: f32, seconds: f32) -> HandSwaySpring {
        let mut spring = HandSwaySpring::default();
        spring.advance([0.0; 2], frame);
        for index in 1..=(seconds / frame).round() as u32 {
            let time = index as f32 * frame;
            spring.advance(rate.map(|rate| rate * time), frame);
        }
        spring
    }

    /// A steady turn settles at a tenth of its speed up to 50 degrees a second at every frame rate.
    #[test]
    fn steady_turns_settle_at_a_tenth_of_the_capped_speed() {
        for (rate, settled) in [(25.0, 2.5), (50.0, 5.0), (100.0, 5.0), (360.0, 5.0)] {
            for frames_per_second in [20.0, 60.0, 240.0] {
                for sign in [-1.0, 1.0] {
                    let rate = rate * sign;
                    let spring = turned([rate, -rate], 1.0 / frames_per_second, 2.0);
                    let settled = settled * sign;
                    assert!(
                        spring.angle.abs_diff_eq(Vec2::new(settled, -settled), 2e-2),
                        "{rate} degrees at {frames_per_second} fps: {}",
                        spring.angle
                    );
                    let (pitch, yaw) = spring.radians();
                    assert_eq!(pitch, spring.angle.x.to_radians());
                    assert_eq!(yaw, spring.angle.y.to_radians());
                }
            }
        }
    }

    /// The first frames follow the filtered speed and the two 120 Hz steps inside each frame.
    #[test]
    fn a_turn_ramps_through_the_filter_and_substeps() {
        let first = turned([0.0, 25.0], FRAME, FRAME);
        assert!((first.turn_speed.y - 5.0).abs() < 1e-3);
        assert!((first.angle.y - 0.080_859).abs() < 1e-4);
        // A 1800 degree a second flick saturates in one frame.
        let mut flick = HandSwaySpring::default();
        flick.advance([0.0; 2], FRAME);
        flick.advance([0.0, 30.0], FRAME);
        assert_eq!(flick.turn_speed.y, MAX_TURN_DEGREES_PER_SECOND);
        assert!((flick.angle.y - 0.808_594).abs() < 1e-4);
    }

    #[test]
    fn a_stopped_turn_returns_to_rest() {
        let mut spring = turned([25.0, -100.0], FRAME, 1.0);
        let look = spring.look.unwrap().to_array();
        for _ in 0..120 {
            spring.advance(look, FRAME);
        }
        assert!(spring.angle.abs_diff_eq(Vec2::ZERO, 1e-4));
    }

    /// Both the turn speed and the integrated time of a long frame stop at a fifth of a second.
    #[test]
    fn long_frames_count_as_a_fifth_of_a_second() {
        let after = |seconds: f32| {
            let mut spring = HandSwaySpring::default();
            spring.advance([0.0; 2], seconds);
            spring.advance([-4.0, 8.0], seconds);
            spring
        };
        assert!((after(MAX_FRAME_SECONDS).turn_speed.y - 8.0).abs() < 1e-3);
        for seconds in [0.25, 0.5, 5.0] {
            assert_eq!(after(seconds), after(MAX_FRAME_SECONDS));
        }
        assert_ne!(after(0.1), after(MAX_FRAME_SECONDS));
    }

    /// Yaw takes the short way round and whole turns are no turn; pitch never wraps.
    #[test]
    fn yaw_wraps_to_the_shorter_turn() {
        let after = |from: [f32; 2], to: [f32; 2]| {
            let mut spring = HandSwaySpring::default();
            spring.advance(from, FRAME);
            spring.advance(to, FRAME);
            spring.angle
        };
        assert!(after([0.0, 359.0], [0.0, 1.0]).y > 0.0);
        assert!(after([0.0, 1.0], [0.0, 359.0]).y < 0.0);
        assert_eq!(after([0.0, 45.0], [0.0, 405.0]), Vec2::ZERO);
        assert!(after([-100.0, 0.0], [100.0, 0.0]).x > 0.0);
    }

    /// Frames without time keep their turn, and a rebased spring ignores the jump but keeps moving.
    #[test]
    fn timeless_frames_and_relocations_keep_the_motion() {
        let mut spring = HandSwaySpring::default();
        spring.advance([0.0; 2], FRAME);
        let mut paused = spring;
        for seconds in [0.0, -1.0, f32::NAN] {
            paused.advance([0.0, 10.0], seconds);
        }
        assert_eq!(paused, spring);
        spring.advance([0.0, 20.0], FRAME);
        paused.advance([0.0, 20.0], FRAME);
        assert_eq!(paused, spring);
        spring.rebase();
        spring.advance([0.0, 110.0], FRAME);
        assert_eq!(spring.angle, paused.angle);
        paused.advance([0.0, 20.0], FRAME);
        spring.advance([0.0, 110.0], FRAME);
        assert_eq!(spring.angle, paused.angle);
        spring.advance([f32::NAN, 0.0], FRAME);
        assert_eq!(spring.angle, paused.angle);
    }
}
