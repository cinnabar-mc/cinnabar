//! The drawn camera far from the origin, through every stage that moves it.
use super::sleep_tests::{TestCollisions, resolve};
use super::*;
use crate::camera::{CameraAim, server_view::ViewContext};
use crate::local_player::CameraPose;
use crate::local_player_camera_receipt::CameraPublicationAttempt;
use bevy::math::DVec3;
use render_scene::CameraPositionRemainder;
use semantic_input::PerspectiveMode;

const FRAMES_PER_TICK: u32 = 8;

/// A player camera in `perspective`, resolved from its view by the real systems.
fn viewing_app(perspective: PerspectiveMode) -> (App, Entity) {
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
    (app, camera)
}

/// Where each frame of a bobbing walk from `origin` draws the camera, relative to `origin`:
/// once from the exact position and once from the transform alone.
fn walk(origin: DVec3, perspective: PerspectiveMode) -> Vec<[DVec3; 2]> {
    let (mut app, camera) = viewing_app(perspective);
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

/// The server receives touch aim, so far out it follows the look back from the rounded camera
/// position bit for bit, also while the camera shakes. The camera is drawn along the exact look.
#[test]
fn the_front_view_aims_along_its_rounded_look_and_is_drawn_along_the_exact_one() {
    for shakes in [false, true] {
        let (mut app, camera) = viewing_app(PerspectiveMode::ThirdPersonFront);
        if shakes {
            let shake = protocol::CameraEvent::Shake(protocol::CameraShakeEvent {
                intensity: 1.0,
                duration_seconds: 1_000.0,
                shake_type: protocol::CameraShakeType::Rotational,
                action: protocol::CameraShakeAction::Add,
            });
            let context = ViewContext {
                base: Transform::IDENTITY,
                subject: Transform::IDENTITY,
                base_fov: 70.0,
                actors: &|_| None,
            };
            app.world_mut()
                .resource_mut::<ServerCameraView>()
                .apply(1, &shake, &context);
        }
        let eye = Vec3::new(150_000.3, 65.62, -150_000.7);
        let (mut bend, mut shaken): (f32, f32) = (0.0, 0.0);
        for step in 0..64 {
            let look = Quat::from_euler(EulerRot::YXZ, step as f32 * 0.1, -0.4, 0.0);
            let forward = look * Vec3::NEG_Z;
            let world = app.world_mut();
            world
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(16));
            let mut view = world.resource_mut::<LocalViewPose>();
            view.set_subject_position(eye, eye - Vec3::Y * protocol::PLAYER_NETWORK_OFFSET);
            view.set_rotation(look);
            world.run_system_cached(resolve).unwrap();
            world.run_system_cached(present).unwrap();

            let shake = world.resource::<ServerCameraView>().shake_offset();
            let settings = world.resource::<CameraSettingsAuthority>();
            let placed = eye + forward * crate::camera::THIRD_PERSON_RADIUS_BLOCKS;
            let mut rounded = Transform::from_translation(placed).looking_at(eye, Vec3::Y);
            rounded.rotation = settings.offset_view_rotation(rounded.rotation);
            let mut exact = Transform::IDENTITY.looking_to(-forward, Vec3::Y);
            bend = bend.max(rounded.rotation.angle_between(exact.rotation));
            shake.apply(&mut rounded);
            shake.apply(&mut exact);
            let drawn = world.get::<Transform>(camera).unwrap().rotation;
            let aimed = world.get::<CameraAim>(camera).unwrap().along(drawn);
            assert_eq!(
                aimed.to_array().map(f32::to_bits),
                rounded.rotation.to_array().map(f32::to_bits),
            );
            assert!(
                (drawn * Vec3::NEG_Z).distance(exact.rotation * Vec3::NEG_Z) < 5.0e-5,
                "step {step}, shakes: {shakes}"
            );
            shaken = shaken.max((drawn * Vec3::NEG_Z).distance(-forward));
        }
        assert!(bend > 1.0e-3, "rounding must bend the look, {bend}");
        assert_eq!(shaken > 1.0e-3, shakes, "{shaken}");
    }
}

#[test]
fn forced_first_person_tracks_the_exact_eye_and_releases_both_third_person_views() {
    use protocol::{CameraEvent, CameraInstructionEvent, CameraPreset, CameraSetInstruction};

    for perspective in [
        PerspectiveMode::ThirdPersonBack,
        PerspectiveMode::ThirdPersonFront,
    ] {
        let (mut app, camera) = viewing_app(perspective);
        let world = app.world_mut();
        let eye = DVec3::new(150_000.302, 65.62, -150_000.704);
        let feet = eye - DVec3::Y * f64::from(protocol::PLAYER_NETWORK_OFFSET);
        let mut view = world.resource_mut::<LocalViewPose>();
        view.set_subject_position(eye.as_vec3(), feet.as_vec3());
        view.set_exact_subject_position(eye, feet);
        world.run_system_cached(resolve).unwrap();
        let base = *world.get::<Transform>(camera).unwrap();
        let context = ViewContext {
            base,
            subject: Transform::from_translation(eye.as_vec3()),
            base_fov: 70.0,
            actors: &|_| None,
        };
        let mut server = world.resource_mut::<ServerCameraView>();
        server.apply(
            1,
            &CameraEvent::Presets(
                [CameraPreset {
                    name: "minecraft:first_person".into(),
                    ..Default::default()
                }]
                .into(),
            ),
            &context,
        );
        server.apply(
            2,
            &CameraEvent::Instruction(Box::new(CameraInstructionEvent {
                set: Some(CameraSetInstruction {
                    preset_id: 0,
                    ease: None,
                    position: None,
                    rotation_degrees: None,
                    facing_position: None,
                    view_offset: None,
                    entity_offset: None,
                    default_preset: None,
                    remove_ignore_starting_values: false,
                }),
                ..Default::default()
            })),
            &context,
        );
        world.run_system_cached(present).unwrap();
        let pose = world.get::<Transform>(camera).unwrap();
        assert_eq!(pose.translation, eye.as_vec3());
        let drawn = world
            .get::<CameraPositionRemainder>(camera)
            .unwrap()
            .exact(pose.translation);
        assert!(drawn.distance(eye) < 1e-7, "{drawn} vs {eye}");

        world.resource_mut::<ServerCameraView>().apply(
            3,
            &CameraEvent::Instruction(Box::new(CameraInstructionEvent {
                clear: Some(true),
                ..Default::default()
            })),
            &context,
        );
        world.run_system_cached(resolve).unwrap();
        world.run_system_cached(present).unwrap();
        assert_eq!(*world.get::<Transform>(camera).unwrap(), base);
        assert_eq!(
            world.resource::<CameraSettingsAuthority>().perspective(),
            perspective
        );
    }
}
