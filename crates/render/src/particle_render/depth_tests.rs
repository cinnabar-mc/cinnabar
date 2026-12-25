//! Particles blend in the order of their exact depths, however far they are from the origin.

use super::*;
use bevy::{
    math::{DVec3, EulerRot, Quat},
    prelude::Transform,
};

#[test]
fn far_particles_are_ordered_by_their_exact_depth() {
    const COUNT: usize = 64;
    // 32-bit positions are 1/64 block apart here, and every axis contributes to the depth.
    let eye = Vec3::new(150_000.5, 64.25, -150_000.5);
    let turn = Quat::from_euler(EulerRot::YXZ, 0.7, -0.3, 0.0);
    let (mut app, view) = crate::queue_review_support::app();
    let mut views = app.world_mut().query::<&mut ExtractedView>();
    views.single_mut(app.world_mut()).unwrap().world_from_view =
        Transform::from_translation(eye).with_rotation(turn).into();

    // The particles are listed out of order, each nearer than the previous rank by 1/500 block.
    let ranks: Vec<usize> = (0..COUNT).map(|index| index * 37 % COUNT).collect();
    let blend = ranks
        .iter()
        .map(|&rank| {
            let [across, up] = [11, 13].map(|spread| (rank * 7 % spread) as f64 * 0.1 - 0.5);
            let offset = DVec3::new(across, up, rank as f64 * 0.002 - 8.0);
            let exact = eye.as_dvec3() + turn.as_dquat() * offset;
            let center = exact.as_vec3();
            let remainder = (exact - center.as_dvec3()).as_vec3();
            ParticleInstance {
                center_light: center.extend(0.0).to_array(),
                axis_x: [0.0, 0.0, 0.0, remainder.x],
                axis_y: [0.0, 0.0, 0.0, remainder.z],
                ..default()
            }
        })
        .collect();
    queue_lists(&mut app, frame(DrawLists { blend, ..default() }));
    let queued = &app.world().resource::<ParticlePhase>().0[&view].streams[0].instances;
    let drawn: Vec<usize> = queued
        .iter()
        .map(|&(_, index)| ranks[index as usize])
        .collect();
    assert_eq!(drawn, (0..COUNT).collect::<Vec<_>>());
}
