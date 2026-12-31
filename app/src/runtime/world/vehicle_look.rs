//! Turns the rider's view with its vehicle when its seat locks rotation.

use bevy::prelude::{Res, ResMut};
use client_interaction::movement::LocalPhysicsController;
use client_presentation::{
    actor_publication::{ActorFramePartialTick, ActorFrameState},
    camera::{VehicleLookFollow, predicted_heading},
    local_player::LocalViewPose,
};

use session_world::ClientWorld;

/// Carries the look heading with the vehicle's turn this frame and holds it within the
/// seat's range. A boat the player steers turns at its predicted heading for this frame;
/// any other vehicle at the streamed heading this frame's actor step reaches.
pub(crate) fn follow_vehicle_look(
    client_world: Res<ClientWorld>,
    physics: Res<LocalPhysicsController>,
    actor_frame: Res<ActorFrameState>,
    partial_tick: Res<ActorFramePartialTick>,
    mut follow: ResMut<VehicleLookFollow>,
    mut view: ResMut<LocalViewPose>,
) {
    let alpha = actor_frame
        .motion_step()
        .map_or(partial_tick.0, |step| step.partial_tick);
    let lock = client_world.stream().and_then(|stream| {
        let authority = stream.authority();
        let lock = authority.local_seat_view_lock(alpha)?;
        Some(predicted_heading(
            lock,
            physics.predicted_vehicle_feed(),
            authority.local_vehicle_revision(),
        ))
    });
    if lock.is_none() {
        // Forget a previous mount without decomposing or dirtying the free camera.
        let _ = follow.turn(0.0, None);
        return;
    }
    follow.follow(&mut view, lock);
}

#[cfg(test)]
mod tests {
    use bevy::prelude::{EulerRot, Vec3};
    use gameplay::test_support::lake;

    use super::*;

    /// The rider's sent yaw turns with the boat it sends in the same tick after a yaw correction.
    /// A look lagging behind the boat would leave the seat's range on the wire.
    #[test]
    fn a_boat_yaw_correction_reaches_the_sent_look_at_once() {
        let (mut movement, mut physics) = lake::boarded();
        let mut follow = VehicleLookFollow::default();
        // The rider looks along the edge of a seat that faces the bow.
        let mut view = LocalViewPose::new(
            Vec3::ZERO,
            session_world::bedrock_camera_rotation(90.0, 0.0),
        );
        let lock = client_world::SeatViewLock {
            vehicle_runtime_id: lake::boat().runtime_id,
            vehicle_yaw: 0.0,
            offset: 0.0,
            limit: 90.0,
        };
        let mut sent = Vec::new();
        for tick in 0..8 {
            if tick == 3 {
                // The newest tick's own correction would wait for the tick after it.
                let mut correction = lake::least_correction(&sent[sent.len() - 2]);
                correction.yaw += 40.0;
                lake::correct(&mut movement, &mut physics, correction);
            }
            let (yaw, _, _) = view.look_rotation().to_euler(EulerRot::YXZ);
            let resting = sim::MovementInput {
                yaw_degrees: f64::from(180.0 - yaw.to_degrees()),
                ..sim::MovementInput::default()
            };
            let elapsed = simulation_clock::TICK_DURATION;
            sent.extend(lake::row(&mut movement, &mut physics, elapsed, resting));
            let revision = lake::boat().revision;
            let predicted = predicted_heading(lock, physics.predicted_vehicle_feed(), revision);
            follow.follow(&mut view, Some(predicted));
        }
        // The tick right after the correction samples the look before this frame turns it.
        for (tick, sample) in sent.iter().enumerate() {
            let turned = if tick > 3 { 40.0 } else { 0.0 };
            assert!(
                (sample.yaw - 90.0 - turned).abs() < 0.01,
                "tick {tick} sent {}",
                sample.yaw
            );
        }
        let boat = sent.last().unwrap().processed.vehicle.unwrap();
        assert!((boat.rotation[1] - 40.0).abs() < 0.01, "{boat:?}");
    }
}
