//! Camera position and rotation in the world's own terms.

use bevy::prelude::{EulerRot, Quat, Vec3};
use world::SubChunkKey;

pub fn camera_sub_chunk_key(dimension: i32, position: Vec3) -> SubChunkKey {
    SubChunkKey::new(
        dimension,
        (position.x.floor() as i32).div_euclid(16),
        (position.y.floor() as i32).div_euclid(16),
        (position.z.floor() as i32).div_euclid(16),
    )
}

/// The camera facing a yaw and pitch in Bedrock degrees. A pitch counts within half a turn of
/// level, so 350 is slightly up. One beyond straight up or down stops there, as past it the view
/// would turn over and stay that way.
pub fn bedrock_camera_rotation(yaw_degrees: f32, pitch_degrees: f32) -> Quat {
    // Wrapping rounds, which an ordinary pitch must not see.
    let pitch_degrees = if pitch_degrees.abs() > 90.0 {
        sim::wrap_degrees(pitch_degrees).clamp(-90.0, 90.0)
    } else {
        pitch_degrees
    };
    Quat::from_euler(
        EulerRot::YXZ,
        (180.0 - yaw_degrees).to_radians(),
        -pitch_degrees.to_radians(),
        0.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pitch_past_straight_up_or_down_leaves_the_view_upright() {
        for (sent, shown) in [
            (150.4, 90.0),
            (-150.4, -90.0),
            (90.0, 90.0),
            (-45.0, -45.0),
            (350.0, -10.0),
            (-286.0, 74.0),
        ] {
            for yaw in [0.0_f32, 11.2, -170.0] {
                let view = bedrock_camera_rotation(yaw, sent);
                let expected = Quat::from_euler(
                    EulerRot::YXZ,
                    (180.0 - yaw).to_radians(),
                    -(shown as f32).to_radians(),
                    0.0,
                );
                assert!((view * Vec3::Y).y > -1.0e-6, "{sent} turns the view over");
                assert!(view.angle_between(expected) < 1.0e-3, "{sent}");
            }
        }
    }
}
