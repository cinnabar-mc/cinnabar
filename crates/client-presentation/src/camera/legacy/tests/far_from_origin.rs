//! The drawn camera far from the origin, through every stage that moves it.
use super::sleep_tests::{TestCollisions, resolve};
use super::*;
use crate::local_player::CameraPose;
use crate::local_player_camera_receipt::CameraPublicationAttempt;
use bevy::math::DVec3;
use render_scene::CameraPositionRemainder;
use semantic_input::PerspectiveMode;

const FRAMES_PER_TICK: u32 = 8;

/// Where each frame of a bobbing walk from `origin` draws the camera, relative to `origin`:
/// once from the exact position and once from the transform alone.
fn walk(origin: DVec3, perspective: PerspectiveMode) -> Vec<[DVec3; 2]> {
    let mut app = camera_app();
    let mut user = ui::UserSettings::default();
    user.gameplay.default_perspective = perspective;
    app.world_mut()
        .resource_mut::<CameraSettingsAuthority>()
        .replace(1, &user)
        .unwrap();
    app.init_resource::<TestCollisions>()
        .init_resource::<CameraPose>()
        .init_resource::<CameraPublicationAttempt>();
    let camera = app
        .world_mut()
        .spawn((
            FlyCamera::default(),
            Camera3d::default(),
            Transform::IDENTITY,
        ))
        .id();
    let mut drawn = Vec::new();
    for index in 1..8 {
        tick(&mut app, index);
        for frame in 0..FRAMES_PER_TICK {
            let alpha = frame as f32 / FRAMES_PER_TICK as f32;
            app.world_mut().resource_mut::<TestPhysics>().alpha = alpha;
            let walked = (index as f64 + f64::from(alpha)) * f64::from(WALK_BLOCKS_PER_TICK);
            let feet = origin + DVec3::new(walked * 0.6, 0.0, walked * 0.8);
            let eye = feet + DVec3::Y * f64::from(protocol::PLAYER_NETWORK_OFFSET);
            {
                let mut view = app.world_mut().resource_mut::<LocalViewPose>();
                view.set_subject_position(eye.as_vec3(), feet.as_vec3());
                view.set_exact_subject_position(eye, feet);
                view.set_rotation(Quat::from_euler(EulerRot::YXZ, 0.7, -0.4, 0.0));
            }
            let world = app.world_mut();
            world.run_system_cached(resolve).unwrap();
            world.run_system_cached(sample).unwrap();
            world.run_system_cached(present).unwrap();
            world.run_system_cached(apply).unwrap();
            let camera = world.entity(camera);
            let translation = camera.get::<Transform>().unwrap().translation;
            let remainder = camera.get::<CameraPositionRemainder>().unwrap();
            drawn
                .push([remainder.exact(translation), translation.as_dvec3()].map(|at| at - origin));
        }
    }
    drawn
}

#[test]
fn a_bobbing_camera_far_from_the_origin_moves_as_it_does_beside_it() {
    for perspective in [
        PerspectiveMode::FirstPerson,
        PerspectiveMode::ThirdPersonBack,
        PerspectiveMode::ThirdPersonFront,
    ] {
        let near = walk(DVec3::new(0.0, 64.0, 0.0), perspective);
        let far = walk(DVec3::new(150_000.0, 64.0, -150_000.0), perspective);
        let mut rounded_error: f64 = 0.0;
        for ([near, _], [far, rounded]) in near.into_iter().zip(far) {
            assert!(near.distance(far) < 1.0e-4, "{perspective:?}: {near} {far}");
            rounded_error = rounded_error.max(near.distance(rounded));
        }
        assert!(
            rounded_error > 0.005,
            "the transform alone must be visibly off, {rounded_error}"
        );
    }
}
