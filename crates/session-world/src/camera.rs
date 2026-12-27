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

/// The player's view for a yaw and pitch a server sent, in Bedrock degrees. As in vanilla, a pitch
/// past straight up or down keeps its look direction with the view upright.
pub fn server_view_rotation(yaw_degrees: f32, pitch_degrees: f32) -> Quat {
    let [yaw, pitch] = sim::upright_aim([yaw_degrees, pitch_degrees]);
    bedrock_camera_rotation(yaw, pitch)
}

pub fn bedrock_camera_rotation(yaw_degrees: f32, pitch_degrees: f32) -> Quat {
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
    fn a_server_pitch_past_vertical_keeps_its_look_direction_with_the_view_upright() {
        for pitch in [
            0.0_f32, -45.0, 90.0, -90.0, 90.1, 150.37, -150.37, 180.0, -180.0, 270.0, 350.0, -286.0,
        ] {
            for yaw in [0.0_f32, 30.0, -170.0, 725.0] {
                let sent = Quat::from_rotation_y((180.0 - yaw).to_radians())
                    * Quat::from_rotation_x(-pitch.to_radians());
                let view = server_view_rotation(yaw, pitch);
                let (looked, asked) = (view * Vec3::NEG_Z, sent * Vec3::NEG_Z);
                assert!(looked.abs_diff_eq(asked, 1.0e-5), "{yaw} {pitch}: {looked}");
                assert!((view * Vec3::Y).y > -1.0e-6, "{yaw} {pitch} turns over");
                assert!((view * Vec3::X).y.abs() < 1.0e-6, "{yaw} {pitch} rolls");
            }
        }
        for pitch in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!server_view_rotation(30.0, pitch).is_finite(), "{pitch}");
        }
    }
}
