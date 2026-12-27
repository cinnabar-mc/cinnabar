use client_presentation::camera::{
    CameraSettingsAuthority, PITCH_LIMIT, ServerCameraView, motion_blur,
};
use developer_control::camera::{Easing, Keyframe};
use render_scene::CameraMotionBlur;
use std::time::Duration;
use {super::*, client_presentation::camera::FlyCamera};

/// Creates a simple pose for camera interpolation tests.
fn frame(t: f32, x: f32) -> Keyframe {
    Keyframe {
        t,
        position: [x, 64.0, 0.0],
        yaw: x * 10.0,
        pitch: 0.0,
        fov: None,
        easing: None,
    }
}

#[test]
fn realtime_routes_follow_real_time_across_a_clamped_game_frame() {
    let path = CameraPath {
        keyframes: vec![frame(0., 0.), frame(10., 160.)],
        easing: Easing::Linear,
        looping: false,
        hide_hand: false,
    };
    let (mut app, camera) = app(path.clone());
    app.init_resource::<Time<Real>>();
    start_realtime(app.world_mut(), path).unwrap();
    app.update();
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_secs(2));
    advance(&mut app, 0.25);
    assert_eq!(
        app.world().get::<Transform>(camera).unwrap().translation.x,
        32.
    );
    assert_eq!(app.world().resource::<ScriptedCamera>().elapsed, 2.);
}

/// Keyframes film at any pitch; only the player's own view is limited.
#[test]
fn scripted_camera_films_past_the_player_pitch_limit() {
    let pitch = PITCH_LIMIT.to_degrees() + 30.0;
    let path = CameraPath {
        keyframes: vec![Keyframe {
            pitch,
            ..frame(0., 0.)
        }],
        easing: Easing::Linear,
        looping: false,
        hide_hand: false,
    };
    let (app, camera) = app(path);
    let filmed = app.world().get::<Transform>(camera).unwrap().rotation;
    let expected = Quat::from_euler(
        EulerRot::YXZ,
        std::f32::consts::PI,
        -pitch.to_radians(),
        0.0,
    );
    assert!(filmed.abs_diff_eq(expected, 1e-5));
}

/// The body is drawn while the path runs, but `perspective`, which feeds server-observable state such
/// as aim-assist activation, never changes.
#[test]
fn scripted_camera_draws_the_local_body_until_released() {
    use semantic_input::PerspectiveMode::{FirstPerson, ThirdPersonBack};
    let path = CameraPath {
        keyframes: vec![frame(0., 0.), frame(1., 8.)],
        easing: Easing::Linear,
        looping: false,
        hide_hand: false,
    };
    let (mut app, _) = app(path);
    let perspectives = |app: &App| {
        let settings = app.world().resource::<CameraSettingsAuthority>();
        (settings.perspective(), settings.rendered_perspective())
    };
    assert_eq!(perspectives(&app), (FirstPerson, ThirdPersonBack));
    release(app.world_mut()).unwrap();
    assert_eq!(perspectives(&app), (FirstPerson, FirstPerson));
}

fn app(path: CameraPath) -> (App, Entity) {
    let mut app = App::new();
    app.init_resource::<Time>()
        .init_resource::<client_presentation::local_player::LocalViewPose>()
        .init_resource::<ServerCameraView>()
        .init_resource::<CameraSettingsAuthority>()
        .add_systems(
            Update,
            motion_blur::apply_camera_motion_blur
                .after(ClientFrameSet::Camera)
                .before(ClientFrameSet::Interaction),
        );
    configure(&mut app);
    let mut settings = ui::UserSettings::default();
    settings.video.motion_blur = ui::MotionBlurQuality::High;
    app.world_mut()
        .resource_mut::<CameraSettingsAuthority>()
        .replace(1, &settings)
        .unwrap();
    let camera = app
        .world_mut()
        .spawn((FlyCamera::default(), Camera3d::default()))
        .id();
    start(app.world_mut(), path).unwrap();
    app.update();
    (app, camera)
}

fn advance(app: &mut App, seconds: f32) {
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(Duration::from_secs_f32(seconds));
    app.update();
}

fn blur(app: &App, camera: Entity) -> CameraMotionBlur {
    *app.world().get::<CameraMotionBlur>(camera).unwrap()
}

#[test]
fn scripted_camera_step_resets_motion_blur_on_the_rendered_cut_frame() {
    let mut path = CameraPath {
        keyframes: vec![frame(0.0, 0.0), frame(1.0, 1.0), frame(2.0, 2.0)],
        easing: Easing::Linear,
        looping: false,
        hide_hand: false,
    };
    path.keyframes[1].easing = Some(Easing::Step);
    let (mut app, camera) = app(path);
    advance(&mut app, 0.75);
    let before = blur(&app, camera);
    assert!(before.exposure_seconds > 0.0);
    assert_eq!(
        app.world().get::<Transform>(camera).unwrap().translation.x,
        0.0
    );
    let player = *app
        .world()
        .resource::<client_presentation::local_player::LocalViewPose>();
    advance(&mut app, 0.5);
    let cut = blur(&app, camera);
    assert_eq!(
        app.world().get::<Transform>(camera).unwrap().translation.x,
        1.25
    );
    assert_eq!(cut.exposure_seconds, 0.0);
    assert_ne!(cut.reset_epoch, before.reset_epoch);
    let mut expected_player = player;
    expected_player.reanchor_camera();
    assert_eq!(
        *app.world()
            .resource::<client_presentation::local_player::LocalViewPose>(),
        expected_player
    );
    advance(&mut app, 0.125);
    assert!(blur(&app, camera).exposure_seconds > 0.0);
    assert_eq!(blur(&app, camera).reset_epoch, cut.reset_epoch);
}

#[test]
fn scripted_camera_loop_resets_motion_blur_only_for_discontinuous_wraps() {
    for continuous in [false, true] {
        let path = CameraPath {
            keyframes: vec![
                frame(0.0, 0.0),
                frame(1.0, 1.0),
                frame(2.0, if continuous { 0.0 } else { 2.0 }),
            ],
            easing: Easing::Linear,
            looping: true,
            hide_hand: false,
        };
        let (mut app, camera) = app(path);
        advance(&mut app, 1.875);
        let before = blur(&app, camera);
        assert!(before.exposure_seconds > 0.0);
        advance(&mut app, 0.25);
        let wrapped = blur(&app, camera);
        assert_eq!(
            app.world().get::<Transform>(camera).unwrap().translation.x,
            0.125
        );
        assert_eq!(wrapped.exposure_seconds == 0.0, !continuous);
        assert_eq!(wrapped.reset_epoch == before.reset_epoch, continuous);
        advance(&mut app, 0.125);
        assert!(blur(&app, camera).exposure_seconds > 0.0);
        assert_eq!(blur(&app, camera).reset_epoch, wrapped.reset_epoch);
    }
}

#[test]
fn scripted_fov_survives_gameplay_updates_and_release_restores_the_player_fov() {
    use bevy::window::{CursorOptions, PrimaryWindow, WindowResolution};
    let mut app = App::new();
    crate::game_frame::configure_client_frame_schedule(&mut app);
    app.insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
        1,
    )));
    app.init_resource::<Time>()
        .add_plugins(crate::camera::FlyCameraPlugin::default());
    configure(&mut app);
    app.world_mut().spawn((
        Window {
            resolution: WindowResolution::new(1280, 720),
            ..default()
        },
        CursorOptions::default(),
        PrimaryWindow,
    ));
    app.update();
    let mut path = CameraPath {
        keyframes: vec![frame(0.0, 0.0), frame(2.0, 2.0)],
        easing: Easing::Linear,
        looping: false,
        hide_hand: false,
    };
    path.keyframes[0].fov = Some(40.0);
    path.keyframes[1].fov = Some(80.0);
    start(app.world_mut(), path).unwrap();
    app.update();
    let read_fov = |app: &mut App| {
        let projection = app
            .world_mut()
            .query_filtered::<&Projection, With<FlyCamera>>()
            .single(app.world())
            .unwrap();
        let Projection::Perspective(perspective) = projection else {
            panic!("expected a perspective camera");
        };
        perspective.fov.to_degrees()
    };
    assert!((read_fov(&mut app) - 40.0).abs() < 0.001);
    advance(&mut app, 1.0);
    assert!((read_fov(&mut app) - 60.0).abs() < 0.001);
    release(app.world_mut()).unwrap();
    app.update();
    let expected = app
        .world()
        .resource::<CameraSettingsAuthority>()
        .horizontal_fov_degrees()
        * app
            .world()
            .resource::<client_presentation::camera::CameraFovState>()
            .modifier();
    assert!((read_fov(&mut app) - expected).abs() < 0.001);
}

#[test]
fn scripted_pose_survives_late_actor_camera_effects() {
    use client_presentation::camera::{FirstPersonHandMotion, ViewEffect, actor_effects};

    /// Exercises the production effect composer at the actor presentation boundary.
    fn actor_effect(
        settings: Res<CameraSettingsAuthority>,
        hand: ResMut<FirstPersonHandMotion>,
        shake: ResMut<actor_effects::PresentedDamageShake>,
        server: Res<ServerCameraView>,
        cameras: Query<
            (&mut Transform, &mut render_scene::CameraPositionRemainder),
            With<FlyCamera>,
        >,
    ) {
        actor_effects::apply_actor_damage_camera_rotation(
            settings, hand, shake, None, None, server, None, 0.0, 0.0, cameras,
        );
    }

    let path = CameraPath {
        keyframes: vec![frame(0.0, 0.0), frame(2.0, 2.0)],
        easing: Easing::Linear,
        looping: false,
        hide_hand: false,
    };
    let (mut app, camera) = app(path);
    app.init_resource::<actor_effects::PresentedDamageShake>();
    app.insert_resource(FirstPersonHandMotion {
        bob: ViewEffect {
            translation: Vec3::new(0.1, -0.05, 0.0),
            roll_radians: 0.1,
            pitch_radians: 0.05,
        },
        ..Default::default()
    });
    crate::game_frame::configure_client_frame_schedule(&mut app);
    app.add_systems(
        Update,
        actor_effect
            .in_set(actor_effects::ActorCameraEffects)
            .after(ClientFrameSet::ActorPreparation)
            .before(ClientFrameSet::UiPreparation),
    );
    advance(&mut app, 1.0);
    let pose = app.world().get::<Transform>(camera).unwrap();
    assert!(
        pose.translation
            .abs_diff_eq(Vec3::new(1.0, 64.0, 0.0), 1e-6)
    );
    assert!(
        pose.rotation
            .abs_diff_eq(bedrock_camera_rotation(10.0, 0.0), 1e-6)
    );
}

/// The camera a player stands behind keeps what rounding took from its position. A script that asks
/// for that very rounded position films from there, not from the player's exact eye.
#[test]
fn a_scripted_pose_keeps_nothing_of_the_player_camera_it_replaces() {
    use bevy::math::DVec3;
    use client_presentation::camera::CameraAim;
    use render_scene::CameraPositionRemainder;

    #[derive(Resource, Default)]
    struct Read(Vec<(DVec3, Quat)>);

    fn read(
        cameras: Query<(&Transform, &CameraPositionRemainder, &CameraAim), With<FlyCamera>>,
        mut seen: ResMut<Read>,
    ) {
        let (transform, remainder, aim) = cameras.single().unwrap();
        let exact = remainder.exact(transform.translation);
        seen.0.push((exact, aim.along(transform.rotation)));
    }

    let path = CameraPath {
        keyframes: vec![frame(0., 150_000.), frame(10., 150_000.)],
        easing: Easing::Linear,
        looping: false,
        hide_hand: false,
    };
    let (mut app, _) = app(path);
    crate::game_frame::configure_client_frame_schedule(&mut app);
    let player_camera = |mut camera: Single<PlacedCamera, With<FlyCamera>>| {
        let exact = DVec3::new(150_000.004, 64.0, 0.0);
        let pose = Transform::from_translation(exact.as_vec3());
        camera.place(pose, exact, Quat::from_rotation_y(0.002));
    };
    app.init_resource::<Read>().add_systems(
        Update,
        (
            player_camera.in_set(ClientFrameSet::Camera),
            read.in_set(ClientFrameSet::Interaction),
            player_camera
                .in_set(client_presentation::camera::actor_effects::ActorCameraEffects)
                .after(ClientFrameSet::ActorPreparation)
                .before(ClientFrameSet::UiPreparation),
            read.in_set(ClientFrameSet::ActorPublication),
        ),
    );
    advance(&mut app, 0.5);
    let look = bedrock_camera_rotation(frame(0., 150_000.).yaw, 0.0);
    let scripted = (DVec3::new(150_000.0, 64.0, 0.0), look);
    assert_eq!(app.world().resource::<Read>().0, [scripted; 2]);
}
