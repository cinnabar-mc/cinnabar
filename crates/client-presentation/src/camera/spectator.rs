use actor_animation::ActorLifetimeId;
use bevy::prelude::{Resource, Transform, Vec3};
use client_world::ActorSnapshot;

use super::server_view::bedrock_rotation;
use crate::{
    local_player::{sleeping_subject_position, sleeping_view_rotation},
    presentation::actors::lerp_degrees,
};

/// The remote player whose viewpoint is presented this frame.
#[derive(Resource, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpectatorCamera {
    pub target: Option<ActorLifetimeId>,
    /// Teleports the target has made, each one a cut in the presented view.
    pub teleports: u64,
}

/// The frame fraction a watched player is sampled at: a teleport shows its destination at once.
fn watched_fraction(actor: &ActorSnapshot, partial_tick: f32) -> f32 {
    if actor.teleported {
        1.0
    } else {
        partial_tick.clamp(0.0, 1.0)
    }
}

/// What 32-bit rounding took from the position of [`spectated_player_pose`], for drawing only.
#[must_use]
pub fn spectated_player_remainder(actor: &ActorSnapshot, partial_tick: f32) -> Vec3 {
    if actor.sleeping_bed().is_some() {
        return Vec3::ZERO;
    }
    let alpha = watched_fraction(actor, partial_tick);
    Vec3::from_array(actor.interpolated_position_remainder(alpha))
}

/// Follows the rendered player position and head angles at the shared actor frame fraction, or
/// the bed-aligned view the player has of their own sleep.
pub fn spectated_player_pose(
    actor: &ActorSnapshot,
    partial_tick: f32,
    eye_drop: f32,
) -> Option<Transform> {
    if let Some((bed, rotation)) = actor.sleeping_bed() {
        let (eye, _) = sleeping_subject_position(bed);
        return Some(
            Transform::from_translation(eye).with_rotation(sleeping_view_rotation(rotation)),
        );
    }
    let alpha = watched_fraction(actor, partial_tick);
    let feet = Vec3::from_array(actor.interpolated_position(alpha)?.into_inner());
    let yaw = lerp_degrees(actor.previous_pose.head_yaw, actor.head_yaw, alpha);
    let pitch = lerp_degrees(actor.previous_pose.pitch, actor.pitch, alpha);
    let translation =
        feet + Vec3::Y * ((actor.network_position_offset() - eye_drop) * actor.render_scale());
    let rotation = bedrock_rotation(yaw, pitch);
    (translation.is_finite() && rotation.is_finite())
        .then(|| Transform::from_translation(translation).with_rotation(rotation))
}
