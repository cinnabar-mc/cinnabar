//! Java Edition 1.7 view bob, hand sway and hurt roll, advanced on physics ticks. The airborne
//! hand tilt also serves both Bedrock profiles.
//! Rules: docs/reference/java-1-7-animations.md.

use bevy::math::DVec3;
use bevy::prelude::{Mat4, Resource, Vec3};
use render_model::java_animation::{JAVA_HAND_SWAY, java_cos, java_sin};

use super::bob::ViewEffect;
use super::hurt::{HURT_TILT_DEGREES, death_roll_degrees};

#[cfg(test)]
mod reference_tests;

/// Previous and current tick values of Java's camera bob and hand sway inputs.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq)]
pub struct JavaCameraState {
    last: Option<(u64, DVec3)>,
    walked: [f32; 2],
    bob: [f32; 2],
    tilt: [f32; 2],
    arm_pitch: [f32; 2],
    arm_yaw: [f32; 2],
    death_ticks: u8,
    dead: bool,
}

/// One completed physics tick as Java's bob and sway read it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JavaCameraTick {
    pub tick: u64,
    pub position: DVec3,
    pub velocity: DVec3,
    pub on_ground: bool,
    pub alive: bool,
    pub riding: bool,
    /// Java stops the walk phase while flying, riding or sneaking on the ground.
    pub walks: bool,
    /// Look pitch and continuous yaw in Minecraft degrees (down and right positive).
    pub look: [f32; 2],
    /// Share of the way to its target the airborne tilt eases this tick.
    pub tilt_follow: f32,
}

const BOB_CAP: f32 = 0.1;
const BOB_FOLLOW: f32 = 0.4;
/// Airborne tilt easing of Java 1.7 and Bedrock 1.12.
pub const TILT_FOLLOW: f32 = 0.8;
/// Airborne tilt easing of Latest Bedrock.
pub const MODERN_TILT_FOLLOW: f32 = 0.4;
const TELEPORT_BLOCKS: f64 = 8.0;
const MAX_CATCH_UP_TICKS: u64 = 20;

impl JavaCameraState {
    /// Steps once per newly completed tick; a missed run of ticks shares the movement.
    pub fn advance(&mut self, tick: JavaCameraTick) {
        self.dead = !tick.alive;
        if tick.alive {
            self.death_ticks = 0;
        }
        let Some((last_tick, last_position)) = self.last else {
            self.last = Some((tick.tick, tick.position));
            self.arm_pitch = [tick.look[0]; 2];
            self.arm_yaw = [tick.look[1]; 2];
            return;
        };
        if tick.tick == last_tick {
            return;
        }
        if self.dead {
            self.death_ticks = if tick.tick < last_tick {
                0
            } else {
                let elapsed =
                    (tick.tick - last_tick).min(u64::from(client_world::DEATH_DURATION_TICKS));
                self.death_ticks
                    .saturating_add(elapsed as u8)
                    .min(client_world::DEATH_DURATION_TICKS)
            };
        }
        self.last = Some((tick.tick, tick.position));
        let delta = tick.position - last_position;
        if tick.tick < last_tick || delta.length() > TELEPORT_BLOCKS {
            *self = Self {
                last: self.last,
                dead: self.dead,
                death_ticks: self.death_ticks,
                ..Self::default()
            };
            self.arm_pitch = [tick.look[0]; 2];
            self.arm_yaw = [tick.look[1]; 2];
            return;
        }
        let steps = (tick.tick - last_tick).min(MAX_CATCH_UP_TICKS);
        let step = delta / steps as f64;
        for _ in 0..steps {
            self.step(&tick, step);
        }
    }

    /// Updates the tick endpoints before the frame interpolates them.
    fn step(&mut self, tick: &JavaCameraTick, delta: DVec3) {
        for pair in [
            &mut self.walked,
            &mut self.bob,
            &mut self.tilt,
            &mut self.arm_pitch,
            &mut self.arm_yaw,
        ] {
            pair[0] = pair[1];
        }
        if tick.walks {
            let walked = actor_animation::java_walked_distance(self.walked[1], [delta.x, delta.z]);
            if walked.is_finite() {
                self.walked[1] = walked;
            }
        }
        let speed =
            (tick.velocity.x * tick.velocity.x + tick.velocity.z * tick.velocity.z).sqrt() as f32;
        let speed = if tick.on_ground && tick.alive && !tick.riding && speed.is_finite() {
            speed.min(BOB_CAP)
        } else {
            0.0
        };
        let tilt = if tick.on_ground || !tick.alive || tick.riding || !tick.velocity.y.is_finite() {
            0.0
        } else {
            (-tick.velocity.y * f64::from(0.2_f32)).atan() as f32 * 15.0
        };
        self.bob[1] = if tick.riding {
            0.0
        } else {
            self.bob[1] + (speed - self.bob[1]) * BOB_FOLLOW
        };
        self.tilt[1] += (tilt - self.tilt[1]) * tick.tilt_follow;
        self.arm_pitch[1] = (f64::from(self.arm_pitch[1])
            + f64::from(tick.look[0] - self.arm_pitch[1]) * JAVA_HAND_SWAY.tick_follow)
            as f32;
        self.arm_yaw[1] = (f64::from(self.arm_yaw[1])
            + f64::from(tick.look[1] - self.arm_yaw[1]) * JAVA_HAND_SWAY.tick_follow)
            as f32;
    }

    /// The bob at `alpha`, without the airborne tilt; Java runs the walk phase one tick ahead of
    /// the frame.
    #[must_use]
    pub fn bob(&self, alpha: f32) -> ViewEffect {
        let [previous, current] = self.walked;
        let phase = -(current + (current - previous) * alpha) * std::f32::consts::PI;
        let bob = lerp(self.bob, alpha);
        ViewEffect {
            translation: Vec3::new(
                java_sin(phase) * bob * 0.5,
                -(java_cos(phase) * bob).abs(),
                0.0,
            ),
            roll_radians: (java_sin(phase) * bob * 3.0).to_radians(),
            pitch_radians: ((java_cos(phase - 0.2) * bob).abs() * 5.0).to_radians(),
        }
    }

    /// The hand's airborne pitch in radians, applied between the bob and the sway.
    #[must_use]
    pub fn fall_pitch(&self, alpha: f32) -> f32 {
        lerp(self.tilt, alpha).to_radians()
    }

    /// Hand `(pitch, yaw)` sway in radians: the live look ahead of the lagging arm angles.
    #[must_use]
    pub fn sway(&self, alpha: f32, look: [f32; 2]) -> (f32, f32) {
        let pitch = (look[0] - lerp(self.arm_pitch, alpha)) * JAVA_HAND_SWAY.rotation_gain;
        let yaw = (look[1] - lerp(self.arm_yaw, alpha)) * JAVA_HAND_SWAY.rotation_gain;
        (pitch.to_radians(), yaw.to_radians())
    }

    /// Death adds its roll before the hurt shake, including the partial tick.
    #[must_use]
    pub fn death_roll(&self, alpha: f32) -> Mat4 {
        if !self.dead {
            return Mat4::IDENTITY;
        }
        let ticks = f32::from(self.death_ticks) + alpha;
        Mat4::from_rotation_z(death_roll_degrees(ticks).to_radians())
    }
}

/// Java's hurt roll for `progress` (hurt time left over its duration); the client never
/// learns a direction, so it only rolls.
#[must_use]
pub fn java_hurt_roll(progress: f32) -> Mat4 {
    if progress <= 0.0 {
        return Mat4::IDENTITY;
    }
    let shake = java_sin(progress.powi(4) * std::f32::consts::PI);
    Mat4::from_rotation_z((-shake * HURT_TILT_DEGREES).to_radians())
}

fn lerp([previous, current]: [f32; 2], alpha: f32) -> f32 {
    previous + (current - previous) * alpha
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walking(tick: u64, x: f32) -> JavaCameraTick {
        JavaCameraTick {
            tick,
            position: DVec3::new(f64::from(x), 64.0, 0.0),
            velocity: DVec3::new(0.2, -0.0784, 0.0),
            on_ground: true,
            alive: true,
            riding: false,
            walks: true,
            look: [0.0, 0.0],
            tilt_follow: TILT_FOLLOW,
        }
    }

    /// Walk phase gains 0.6 per block and the bob eases 40% toward the capped speed.
    #[test]
    fn bob_follows_java_tick_rules() {
        let mut state = JavaCameraState::default();
        state.advance(walking(1, 0.0));
        state.advance(walking(2, 0.2));
        assert!((state.walked[1] - 0.12).abs() < 1e-6);
        assert!((state.bob[1] - 0.04).abs() < 1e-6);
        state.advance(walking(3, 0.4));
        assert!((state.bob[1] - (0.04 + 0.06 * 0.4)).abs() < 1e-6);
        let effect = state.bob(0.5);
        let phase = -(0.24 + 0.12 * 0.5) * std::f32::consts::PI;
        let bob = 0.04 + 0.024 * 0.5;
        assert!((effect.translation.x - phase.sin() * bob * 0.5).abs() < 1e-4);
        assert!((effect.translation.y + (phase.cos() * bob).abs()).abs() < 1e-4);
    }

    /// Airborne the bob decays and the fall tilt eases in at 80% a tick.
    #[test]
    fn falling_tilts_and_freezes_the_bob() {
        let mut state = JavaCameraState::default();
        state.advance(walking(1, 0.0));
        state.advance(JavaCameraTick {
            on_ground: false,
            velocity: DVec3::new(0.0, -0.5, 0.0),
            ..walking(2, 0.0)
        });
        let expected = (0.1_f64.atan() * 15.0 * 0.8) as f32;
        assert!((state.tilt[1] - expected).abs() < 1e-5);
        assert_eq!(state.bob[1], 0.0);
    }

    #[test]
    fn dead_camera_bob_and_fall_tilt_decay_to_zero() {
        let mut state = JavaCameraState {
            bob: [0.04; 2],
            tilt: [6.0; 2],
            ..Default::default()
        };
        state.step(
            &JavaCameraTick {
                alive: false,
                ..walking(2, 0.0)
            },
            DVec3::ZERO,
        );
        assert!((state.bob[1] - 0.024).abs() < 1e-8);
        assert!((state.tilt[1] - 1.2).abs() < 1e-6);
        state.step(
            &JavaCameraTick {
                alive: false,
                on_ground: false,
                velocity: DVec3::new(0.2, -0.5, 0.0),
                ..walking(3, 0.0)
            },
            DVec3::ZERO,
        );
        assert!((state.tilt[1] - 0.24).abs() < 1e-6);
    }

    #[test]
    fn mounted_camera_clears_bob_and_does_not_add_vehicle_fall_tilt() {
        let mut state = JavaCameraState {
            bob: [0.04; 2],
            tilt: [6.0; 2],
            walked: [0.5; 2],
            ..Default::default()
        };
        state.step(
            &JavaCameraTick {
                riding: true,
                walks: false,
                on_ground: false,
                velocity: DVec3::new(0.2, -0.5, 0.0),
                ..walking(2, 0.2)
            },
            DVec3::new(0.2, -0.5, 0.0),
        );
        assert_eq!(state.bob, [0.04, 0.0]);
        assert!((state.tilt[1] - 1.2).abs() < 1e-6);
        assert_eq!(state.walked, [0.5; 2]);
    }

    #[test]
    fn camera_walk_distance_rounds_after_the_double_precision_increment() {
        let mut state = JavaCameraState {
            walked: [0.1002; 2],
            ..Default::default()
        };
        state.step(
            &walking(2, 0.0),
            Vec3::new(-0.034_368_105, 0.0, 0.074_893_28).as_dvec3(),
        );
        assert_eq!(state.walked[1].to_bits(), 0x3e19_3b9e);
    }

    #[test]
    fn camera_fall_tilt_keeps_native_velocity_and_float_cast_order() {
        let mut state = JavaCameraState::default();
        state.step(
            &JavaCameraTick {
                on_ground: false,
                velocity: DVec3::new(0.0, -0.0007, 0.0),
                ..walking(2, 0.0)
            },
            DVec3::ZERO,
        );
        assert_eq!(state.tilt[1].to_bits(), 0x3adc_3373);
    }

    /// The arm angles move halfway to the look each tick; sway is a tenth of the gap.
    #[test]
    fn sway_trails_the_look_by_a_tenth() {
        let mut state = JavaCameraState::default();
        state.advance(walking(1, 0.0));
        state.advance(JavaCameraTick {
            look: [20.0, -10.0],
            ..walking(2, 0.0)
        });
        assert_eq!(state.arm_pitch[1], 10.0);
        assert!((state.arm_yaw[1] + 5.0).abs() < 1e-4);
        let (pitch, yaw) = state.sway(1.0, [20.0, -10.0]);
        assert!((pitch.to_degrees() - 1.0).abs() < 1e-4);
        assert!((yaw.to_degrees() + 0.5).abs() < 1e-4);
    }

    #[test]
    fn hand_sway_uses_tick_endpoints_and_partial_ticks_after_direction_changes() {
        let mut state = JavaCameraState::default();
        state.advance(walking(1, 0.0));
        for (tick, look, previous, current) in [
            (2, [40.0, -20.0], [0.0, 0.0], [20.0, -10.0]),
            (3, [40.0, -20.0], [20.0, -10.0], [30.0, -15.0]),
            (4, [-20.0, 40.0], [30.0, -15.0], [5.0, 12.5]),
        ] {
            state.advance(JavaCameraTick {
                look,
                ..walking(tick, 0.0)
            });
            assert_eq!(state.arm_pitch, [previous[0], current[0]]);
            assert_eq!(state.arm_yaw, [previous[1], current[1]]);
            for alpha in [0.0, 0.25, 0.5, 1.0] {
                let (pitch, yaw) = state.sway(alpha, look);
                let expected = |axis: usize| {
                    (look[axis] - (previous[axis] + (current[axis] - previous[axis]) * alpha)) * 0.1
                };
                assert!((pitch.to_degrees() - expected(0)).abs() < 1e-5);
                assert!((yaw.to_degrees() - expected(1)).abs() < 1e-5);
            }
            let endpoints = (state.arm_pitch, state.arm_yaw);
            state.advance(JavaCameraTick {
                look: [90.0, 90.0],
                ..walking(tick, 0.0)
            });
            assert_eq!(
                (state.arm_pitch, state.arm_yaw),
                endpoints,
                "frames do not advance tick smoothing"
            );
        }
    }

    /// Fast turns retain the full camera-to-arm gap through tick smoothing and interpolation.
    #[test]
    fn hand_sway_keeps_large_turns_and_reversals() {
        let mut state = JavaCameraState::default();
        state.advance(walking(1, 0.0));
        for (tick, look, previous, current) in [
            (2, [90.0, 540.0], [0.0, 0.0], [45.0, 270.0]),
            (3, [-90.0, -540.0], [45.0, 270.0], [-22.5, -135.0]),
            (4, [-90.0, -540.0], [-22.5, -135.0], [-56.25, -337.5]),
        ] {
            state.advance(JavaCameraTick {
                look,
                ..walking(tick, 0.0)
            });
            for alpha in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let expected = |axis: usize| {
                    ((look[axis] - (previous[axis] + (current[axis] - previous[axis]) * alpha))
                        * 0.1_f32)
                        .to_radians()
                };
                let (pitch, yaw) = state.sway(alpha, look);
                let actual = Mat4::from_rotation_x(pitch) * Mat4::from_rotation_y(yaw);
                let expected =
                    Mat4::from_rotation_x(expected(0)) * Mat4::from_rotation_y(expected(1));
                assert!(
                    actual.abs_diff_eq(expected, 2e-6),
                    "tick {tick}, alpha {alpha}"
                );
            }
        }
    }

    #[test]
    fn hurt_roll_peaks_mid_shake_and_rests_at_the_ends() {
        assert_eq!(java_hurt_roll(0.0), Mat4::IDENTITY);
        let peak = 0.5_f32.powf(0.25);
        let rolled = java_hurt_roll(peak).transform_vector3(Vec3::X);
        assert!((rolled.y + 14.0_f32.to_radians().sin()).abs() < 1e-3);
        assert!(java_hurt_roll(1.0).abs_diff_eq(Mat4::IDENTITY, 1e-3));
    }

    /// Death stops locomotion bob and tilts the view until a live tick resets it.
    #[test]
    fn death_camera_roll_follows_ticks_and_clears_on_respawn() {
        let mut state = JavaCameraState::default();
        state.advance(walking(1, 0.0));
        state.advance(walking(2, 0.2));
        state.advance(JavaCameraTick {
            alive: false,
            ..walking(3, 0.4)
        });
        assert!((state.bob[1] - 0.024).abs() < 1e-6);
        let angle = (40.0_f32 - 8000.0 / 201.5).to_radians();
        assert!(
            state
                .death_roll(0.5)
                .abs_diff_eq(Mat4::from_rotation_z(angle), 1e-6)
        );
        state.advance(JavaCameraTick {
            alive: false,
            on_ground: false,
            velocity: DVec3::new(0.0, -1.0, 0.0),
            ..walking(4, 0.4)
        });
        assert_eq!(state.tilt[1], 0.0);
        state.advance(walking(4, 0.4));
        assert_eq!(state.death_roll(0.5), Mat4::IDENTITY);
    }

    /// Camera motion resets on teleports, while an ongoing death keeps its clock.
    #[test]
    fn teleport_preserves_death_time_and_session_rewind_resets_it() {
        let mut state = JavaCameraState::default();
        state.advance(walking(1, 0.0));
        state.advance(JavaCameraTick {
            alive: false,
            ..walking(2, 0.0)
        });
        state.advance(JavaCameraTick {
            alive: false,
            ..walking(3, 100.0)
        });
        assert_eq!(state.death_ticks, 2);
        state.advance(JavaCameraTick {
            alive: false,
            ..walking(100, 100.0)
        });
        assert_eq!(state.death_ticks, client_world::DEATH_DURATION_TICKS);
        state.advance(JavaCameraTick {
            alive: false,
            ..walking(1, 100.0)
        });
        assert_eq!(state.death_ticks, 0);
    }
}
