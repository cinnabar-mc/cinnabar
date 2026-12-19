use actor_animation::ActorLifetimeId;
use bevy::prelude::{Resource, Transform, Vec3};
use client_world::ActorSnapshot;

use super::server_view::bedrock_rotation;
use crate::presentation::actors::lerp_degrees;

/// The remote player whose viewpoint is presented this frame.
#[derive(Resource, Default, PartialEq, Eq)]
pub struct SpectatorCamera(pub Option<ActorLifetimeId>);

/// Follows the rendered player position and head angles at the shared actor frame fraction.
pub fn spectated_player_pose(
    actor: &ActorSnapshot,
    partial_tick: f32,
    eye_drop: f32,
) -> Option<Transform> {
    let alpha = if actor.teleported {
        1.0
    } else {
        partial_tick.clamp(0.0, 1.0)
    };
    let feet = Vec3::from_array(actor.interpolated_position(alpha)?);
    let yaw = lerp_degrees(actor.previous_pose.head_yaw, actor.head_yaw, alpha);
    let pitch = lerp_degrees(actor.previous_pose.pitch, actor.pitch, alpha);
    let translation =
        feet + Vec3::Y * ((actor.network_position_offset() - eye_drop) * actor.render_scale());
    let rotation = bedrock_rotation(yaw, pitch);
    (translation.is_finite() && rotation.is_finite())
        .then(|| Transform::from_translation(translation).with_rotation(rotation))
}
