use super::*;
use semantic_input::{
    Action, ActionSnapshot, DeviceFrame, KeyboardMouseFrame, PerspectiveMode, SemanticInputRouter,
};

#[derive(Resource)]
struct Routed(ActionSnapshot);

#[derive(Resource)]
struct WindowWidth(u32);

#[allow(clippy::too_many_arguments)]
fn drive(
    routed: Res<Routed>,
    width: Option<Res<WindowWidth>>,
    auto: Res<AutoFly>,
    settings: ResMut<CameraSettingsAuthority>,
    time: Res<Time>,
    smoother: ResMut<look::LookSmoother>,
    view: ResMut<LocalViewPose>,
    server: Option<ResMut<ServerCameraView>>,
) {
    update_look(
        Vec2::ZERO,
        0.,
        (0.0, None),
        width.map_or(1280, |width| width.0),
        crate::observations::InputObservation(Some(&routed.0)),
        Default::default(),
        auto,
        settings,
        time,
        smoother,
        view,
        server,
    );
}

#[test]
fn death_view_discards_pending_cinematic_look_and_ignores_new_input() {
    let mut configured = ui::UserSettings::default();
    configured.video.cinematic_camera = true;
    let mut settings = CameraSettingsAuthority::default();
    settings.replace(1, &configured).unwrap();
    settings.set_death_view(Some(Quat::IDENTITY));
    let initial = Quat::from_euler(EulerRot::YXZ, 0.4, 0.2, 0.0);
    let mut smoother = look::LookSmoother::default();
    let delta = std::time::Duration::from_secs_f32(1.0 / 60.0);
    assert_ne!(
        smoother.filter(Vec2::new(80.0, 20.0), delta.as_secs_f32()),
        Vec2::ZERO
    );
    let mut time = Time::<()>::default();
    time.advance_by(delta);
    let mut app = App::new();
    app.insert_resource(settings)
        .insert_resource(LocalViewPose::new(Vec3::Y * 70.0, initial))
        .insert_resource(AutoFly::new(false))
        .insert_resource(time)
        .insert_resource(smoother)
        .add_systems(Update, drive);
    let mut router = SemanticInputRouter::default();
    router.route(DeviceFrame::default()).unwrap();
    app.insert_resource(Routed(router.finalize().unwrap()));
    app.update();
    assert_eq!(app.world().resource::<LocalViewPose>().rotation(), initial);

    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 1,
                mouse_motion: [80.0, 20.0],
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    app.insert_resource(Routed(router.finalize().unwrap()));
    app.update();
    assert_eq!(app.world().resource::<LocalViewPose>().rotation(), initial);

    app.world_mut()
        .resource_mut::<CameraSettingsAuthority>()
        .set_death_view(None);
    router.route(DeviceFrame::default()).unwrap();
    app.insert_resource(Routed(router.finalize().unwrap()));
    app.update();
    assert_eq!(app.world().resource::<LocalViewPose>().rotation(), initial);
}

#[test]
fn freelook_orbits_without_turning_gameplay_and_restores_on_release_or_focus_loss() {
    for focus_loss in [false, true] {
        let mut router = SemanticInputRouter::default();
        let mut app = App::new();
        let mut settings = CameraSettingsAuthority::default();
        settings.cycle_perspective();
        settings.cycle_perspective();
        let initial = Quat::from_rotation_y(0.4);
        app.insert_resource(settings)
            .insert_resource(LocalViewPose::new(Vec3::Y * 70.0, initial))
            .insert_resource(AutoFly::new(false))
            .init_resource::<Time>()
            .init_resource::<look::LookSmoother>()
            .add_systems(Update, drive);
        router
            .route(DeviceFrame {
                keyboard_mouse: Some(KeyboardMouseFrame {
                    activity_sequence: 1,
                    keys: vec![0x19, 0x1a],
                    mouse_motion: [80.0, 20.0],
                    ..Default::default()
                }),
                ..Default::default()
            })
            .unwrap();
        let snapshot = router.finalize().unwrap();
        assert!(snapshot.phases[Action::Freelook as usize].held);
        assert!(snapshot.movement[1].abs() > 0.0);
        app.insert_resource(Routed(snapshot));
        app.update();
        let view = *app.world().resource::<LocalViewPose>();
        assert_eq!(view.rotation(), initial);
        assert!(view.player_camera_rotation().angle_between(initial) > 0.1);
        assert_eq!(
            app.world()
                .resource::<CameraSettingsAuthority>()
                .perspective(),
            PerspectiveMode::ThirdPersonBack
        );
        router
            .route(DeviceFrame {
                window_focus_lost: focus_loss,
                ..Default::default()
            })
            .unwrap();
        app.insert_resource(Routed(router.finalize().unwrap()));
        app.update();
        let view = *app.world().resource::<LocalViewPose>();
        assert_eq!(view.rotation(), initial);
        assert_eq!(view.player_camera_rotation(), initial);
        assert_eq!(
            app.world()
                .resource::<CameraSettingsAuthority>()
                .perspective(),
            PerspectiveMode::ThirdPersonFront
        );
    }
}

#[test]
fn session_reset_clears_camera_orbit_without_turning_the_actor() {
    let mut view = LocalViewPose::default();
    view.set_freelook(true);
    view.set_look_rotation(Quat::from_rotation_y(1.0));
    let mut settings = CameraSettingsAuthority::default();
    settings.freelook = true;
    crate::local_player::reset_local_player_session(
        simulation_clock::identity::SessionGeneration::new(1),
        2,
        [0.0, 70.0, 0.0],
        &mut settings,
        &mut view,
        &mut LocalAvatarPresentation::default(),
    );
    assert_eq!(view.player_camera_rotation(), view.rotation());
    assert_eq!(settings.perspective(), PerspectiveMode::FirstPerson);
}

/// Quaternion publications cross the signed boundary without losing the camera's yaw history.
#[test]
fn view_heading_keeps_wrap_crossings_and_freelook_turns() {
    let mut view = LocalViewPose::default();
    for yaw in [120.0_f32, 240.0, 360.0, 480.0] {
        view.set_rotation(Quat::from_rotation_y(-yaw.to_radians()));
        assert!((view.camera_look()[1] - yaw).abs() < 1e-4);
    }
    view.set_freelook(true);
    view.turn_look_rotation(
        Quat::from_rotation_y(-1080.0_f32.to_radians()),
        -600.0_f32.to_radians(),
    );
    assert!((view.camera_look()[1] - 1080.0).abs() < 1e-4);
    view.set_freelook(false);
    assert!((view.camera_look()[1] - 1200.0).abs() < 1e-4);
    let before = view;
    view.set_look_rotation(Quat::from_xyzw(0.0, 0.0, 0.0, 0.0));
    view.turn_look_rotation(Quat::IDENTITY, f32::NAN);
    assert_eq!(view, before);
}

/// Complete turn history does not round the orientation used for small camera input.
#[test]
fn hand_yaw_history_does_not_reduce_camera_orientation_precision() {
    let mut view = LocalViewPose::default();
    view.turn_look_rotation(Quat::IDENTITY, 10_000.0 * std::f32::consts::TAU);
    let rotation = Quat::from_rotation_y(0.0001);
    view.turn_look_rotation(rotation, 0.0001);
    assert!((view.look_rotation() * Vec3::NEG_Z).abs_diff_eq(rotation * Vec3::NEG_Z, 1e-7));
}

#[test]
fn routed_look_uses_follow_orbit_angles_before_clamping_the_actor() {
    use protocol::{CameraEvent, CameraInstructionEvent, CameraPreset, CameraSetInstruction};
    let context = server_view::ViewContext {
        base: Transform::IDENTITY,
        subject: Transform::IDENTITY,
        base_fov: 90.0,
        actors: &|_| None,
    };
    let mut server = ServerCameraView::default();
    server.apply(
        1,
        &CameraEvent::Presets(
            [CameraPreset {
                name: "minecraft:follow_orbit".into(),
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
    let initial = server.pose_override(&context).unwrap().rotation;
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 1,
                mouse_motion: [10.0, 10.0],
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    let mut app = App::new();
    app.insert_resource(server)
        .insert_resource(CameraSettingsAuthority::default())
        .insert_resource(LocalViewPose::new(
            Vec3::ZERO,
            Quat::from_rotation_x(-PITCH_LIMIT),
        ))
        .insert_resource(AutoFly::new(false))
        .insert_resource(Routed(router.finalize().unwrap()))
        .init_resource::<Time>()
        .init_resource::<look::LookSmoother>()
        .add_systems(Update, drive);
    app.update();
    let rotation = app
        .world()
        .resource::<ServerCameraView>()
        .pose_override(&context)
        .unwrap()
        .rotation;
    assert!(rotation.angle_between(initial) > 0.01);
    assert!(
        app.world()
            .resource::<LocalViewPose>()
            .rotation()
            .dot(rotation)
            .abs()
            > 0.99999
    );
    let (_, pitch, _) = rotation.to_euler(EulerRot::YXZ);
    assert!(pitch < -45.0_f32.to_radians());
}

/// Mouse look turns vanilla's per-count degrees for the window's pixel width and sensitivity.
#[test]
fn mouse_look_turns_vanilla_degrees_for_window_width_and_sensitivity() {
    let turned = |width: u32, sensitivity: Option<f32>, counts: f32| {
        let mut router = SemanticInputRouter::default();
        router
            .route(DeviceFrame {
                keyboard_mouse: Some(KeyboardMouseFrame {
                    activity_sequence: 1,
                    mouse_motion: [-counts, 0.0],
                    ..Default::default()
                }),
                ..Default::default()
            })
            .unwrap();
        let mut settings = CameraSettingsAuthority::default();
        if let Some(sensitivity) = sensitivity {
            let mut user = ui::UserSettings::default();
            user.controls.mouse_sensitivity = sensitivity;
            settings.replace(1, &user).unwrap();
        }
        let mut app = App::new();
        app.insert_resource(settings)
            .insert_resource(LocalViewPose::new(Vec3::ZERO, Quat::IDENTITY))
            .insert_resource(AutoFly::new(false))
            .insert_resource(Routed(router.finalize().unwrap()))
            .insert_resource(WindowWidth(width))
            .init_resource::<Time>()
            .init_resource::<look::LookSmoother>()
            .add_systems(Update, drive);
        app.update();
        -app.world().resource::<LocalViewPose>().camera_look()[1]
    };
    let expected = |width, game| look::mouse_turn_degrees(Vec2::new(30.0, 0.0), width, game).x;
    assert!((turned(1920, None, 30.0) - expected(1920, 0.628)).abs() < 1e-4);
    assert!((turned(2560, None, 30.0) - expected(2560, 0.628)).abs() < 1e-4);
    assert!(turned(2560, None, 30.0) < turned(1920, None, 30.0));
    let mut game = look::GameSensitivity::default();
    game.set_sensitivity(0.8);
    assert!((turned(1920, Some(0.8), 30.0) - expected(1920, game.value())).abs() < 1e-4);
    assert_eq!(turned(1920, Some(0.5), 30.0), turned(1920, None, 30.0));
    for counts in [
        -semantic_input::MAX_LOOK_DELTA_PER_FRAME,
        semantic_input::MAX_LOOK_DELTA_PER_FRAME,
    ] {
        let expected = look::mouse_turn_degrees(Vec2::new(counts, 0.0), 1920, 0.628).x;
        assert!(expected.abs() > 180.0);
        let actual = turned(1920, None, counts);
        assert!(
            (actual - expected).abs() < 1e-4,
            "{counts} routed counts turn {actual} degrees, expected {expected}"
        );
    }
}

#[test]
fn view_scale_reduces_calibrated_mouse_look_and_restores_without_changing_sensitivity() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 1,
                mouse_motion: [-30.0, 0.0],
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    let mut app = App::new();
    app.insert_resource(CameraSettingsAuthority::default())
        .insert_resource(LocalViewPose::new(Vec3::ZERO, Quat::IDENTITY))
        .insert_resource(AutoFly::new(false))
        .insert_resource(Routed(router.finalize().unwrap()))
        .insert_resource(WindowWidth(1920))
        .init_resource::<Time>()
        .init_resource::<look::LookSmoother>()
        .add_systems(Update, drive);
    let sensitivity = app
        .world()
        .resource::<CameraSettingsAuthority>()
        .game_sensitivity();
    let ordinary = look::mouse_turn_degrees(Vec2::new(30.0, 0.0), 1920, sensitivity).x;
    for scale in [0.25, 1.0] {
        app.world_mut()
            .resource_mut::<CameraSettingsAuthority>()
            .set_view_scale(scale, scale);
        *app.world_mut().resource_mut::<LocalViewPose>() =
            LocalViewPose::new(Vec3::ZERO, Quat::IDENTITY);
        app.update();
        let (yaw, _, _) = app
            .world()
            .resource::<LocalViewPose>()
            .rotation()
            .to_euler(EulerRot::YXZ);
        assert!((yaw.to_degrees() - ordinary * scale).abs() < 1e-4);
        assert_eq!(
            app.world()
                .resource::<CameraSettingsAuthority>()
                .game_sensitivity(),
            sensitivity
        );
    }
}

/// A native view ending cannot discard a still-admitted user freelook heading.
#[test]
fn presented_view_release_preserves_only_admitted_held_user_freelook() {
    let presented = super::PresentedView {
        position: bevy::prelude::Vec3::new(1.0, 70.0, 2.0),
        rotation: bevy::prelude::Quat::from_rotation_y(0.3),
        capture_look: true,
        capture_movement: false,
    };
    for (user_held, admitted) in [(true, true), (false, true), (true, false)] {
        let mut settings = super::CameraSettingsAuthority::default();
        let mut view = crate::local_player::LocalViewPose::default();
        let body = view.player_camera_rotation();
        settings.apply_presented_view(&mut view, Some(presented), false);
        assert!(settings.captures_look());
        settings.freelook = admitted;
        let heading = bevy::prelude::Quat::from_rotation_y(0.8);
        view.set_look_rotation(heading);
        assert_eq!(view.rotation(), body, "captured look never turns the body");
        settings.apply_presented_view(&mut view, None, user_held);
        assert_eq!(
            view.player_camera_rotation(),
            if user_held && admitted { heading } else { body }
        );
        assert!(settings.presented_view().is_none());
    }
}

/// A server's denial ends a held freelook at once; the binding stays held and works again once
/// allowed.
#[test]
fn a_denied_freelook_stops_while_held_and_resumes_when_allowed() {
    let initial = Quat::from_rotation_y(0.4);
    let mut app = App::new();
    app.insert_resource(CameraSettingsAuthority::default())
        .insert_resource(LocalViewPose::new(Vec3::Y * 70.0, initial))
        .insert_resource(AutoFly::new(false))
        .init_resource::<Time>()
        .init_resource::<look::LookSmoother>()
        .add_systems(Update, drive);
    let freelook_key = semantic_input::ControlSettings::builtin()
        .bindings()
        .iter()
        .find_map(|binding| match binding.chord.control {
            semantic_input::PhysicalControl::KeyboardUsage(key)
                if binding.action == Action::Freelook =>
            {
                Some(key)
            }
            _ => None,
        })
        .expect("Freelook has a default key");
    let mut router = SemanticInputRouter::default();
    for (sequence, denied) in [(1, false), (2, true), (3, false)] {
        router
            .route(DeviceFrame {
                keyboard_mouse: Some(KeyboardMouseFrame {
                    activity_sequence: sequence,
                    keys: vec![freelook_key],
                    ..Default::default()
                }),
                ..Default::default()
            })
            .unwrap();
        let snapshot = router.finalize().unwrap();
        assert!(snapshot.phases[Action::Freelook as usize].held);
        app.insert_resource(Routed(snapshot));
        app.world_mut()
            .resource_mut::<CameraSettingsAuthority>()
            .set_freelook_denied(denied);
        app.update();
        let view = app.world().resource::<LocalViewPose>();
        assert_eq!(view.freelook_held(), !denied);
        assert_eq!(view.rotation(), initial);
        let settings = app.world().resource::<CameraSettingsAuthority>();
        assert_eq!(
            settings.perspective(),
            if denied {
                PerspectiveMode::FirstPerson
            } else {
                PerspectiveMode::ThirdPersonBack
            }
        );
        if denied {
            assert_eq!(view.player_camera_rotation(), initial);
        }
    }
}

/// Denied freelook no longer claims the perspective key, and outlives a perspective reset.
#[test]
fn a_denied_freelook_leaves_the_perspective_cycle_free() {
    use semantic_input::ActionPhase;
    for (denied, expected) in [
        (false, PerspectiveMode::FirstPerson),
        (true, PerspectiveMode::ThirdPersonBack),
    ] {
        let mut settings = CameraSettingsAuthority::default();
        settings.set_freelook_denied(denied);
        settings.reset_perspective();
        assert_eq!(settings.freelook_denied(), denied);
        let mut router = SemanticInputRouter::default();
        router.route(DeviceFrame::default()).unwrap();
        let mut snapshot = router.finalize().unwrap();
        snapshot.phases[Action::Freelook as usize] = ActionPhase {
            held: true,
            ..Default::default()
        };
        snapshot.phases[Action::CyclePerspective as usize] = ActionPhase {
            pressed: true,
            held: true,
            ..Default::default()
        };
        let mut app = App::new();
        app.insert_resource(settings)
            .insert_resource(Routed(snapshot))
            .add_systems(
                Update,
                |routed: Res<Routed>, settings: ResMut<CameraSettingsAuthority>| {
                    update_perspective(
                        crate::observations::InputObservation(Some(&routed.0)),
                        false,
                        Quat::IDENTITY,
                        settings,
                    );
                },
            );
        app.update();
        assert_eq!(
            app.world()
                .resource::<CameraSettingsAuthority>()
                .player_perspective(),
            expected
        );
    }
}

/// Yaw and pitch degrees the view turns in a tenth of a second of `frames` equal frames that all
/// route `input`.
fn degrees_in_a_tenth_second(
    controls: &semantic_input::ControlSettings,
    frames: u32,
    input: impl Fn(u64) -> DeviceFrame,
) -> Vec2 {
    let mut settings = CameraSettingsAuthority::default();
    let configured = ui::UserSettings {
        controls: controls.clone(),
        ..Default::default()
    };
    settings.replace(1, &configured).unwrap();
    let mut router = SemanticInputRouter::default();
    router.replace_bindings(controls.clone()).unwrap();
    let mut app = App::new();
    app.insert_resource(settings)
        .insert_resource(LocalViewPose::new(Vec3::Y * 70.0, Quat::IDENTITY))
        .insert_resource(AutoFly::new(false))
        .init_resource::<Time>()
        .init_resource::<look::LookSmoother>()
        .add_systems(Update, drive);
    for frame in 1..=frames {
        router.route(input(u64::from(frame))).unwrap();
        app.insert_resource(Routed(router.finalize().unwrap()));
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f64(0.1 / f64::from(frames)));
        app.update();
    }
    let (yaw, pitch, _) = app
        .world()
        .resource::<LocalViewPose>()
        .look_rotation()
        .to_euler(EulerRot::YXZ);
    Vec2::new(yaw, pitch).abs() * 180.0 / std::f32::consts::PI
}

/// A stick held over turns at vanilla's rate for the sensitivity option at any frame rate.
#[test]
fn full_stick_turns_at_the_vanilla_rate_whatever_the_frame_rate() {
    let mut fastest = semantic_input::ControlSettings::default();
    fastest.gamepad_look_sensitivity = 1.0;
    for (controls, yaw, pitch) in [
        (semantic_input::ControlSettings::default(), 13.263, 18.947),
        (fastest, 26.705, 38.150),
    ] {
        for frames in [3, 6, 24] {
            for (axes, expected) in [
                ([1.0, 0.0], Vec2::new(yaw, 0.0)),
                ([0.0, 1.0], Vec2::new(0.0, pitch)),
            ] {
                let turned = degrees_in_a_tenth_second(&controls, frames, |sequence| DeviceFrame {
                    controllers: vec![semantic_input::ControllerFrame {
                        activity_sequence: sequence,
                        axes: [0.0, 0.0, axes[0], axes[1], 0.0, 0.0, 0.0, 0.0],
                        ..Default::default()
                    }],
                    ..Default::default()
                });
                assert!(
                    (turned - expected).length() < 0.02,
                    "{axes:?} over {frames} frames turned {turned}, expected {expected}"
                );
            }
        }
    }
}

/// The saved Controller Sensitivity slider sets how fast a held stick turns.
#[test]
fn controller_sensitivity_slider_sets_the_stick_turn_rate() {
    use launcher::menu::settings_options::{SettingId, SettingsOptions};
    for (percent, yaw, pitch) in [
        (0, 0.306, 0.437),
        (50, 13.263, 18.947),
        (100, 26.705, 38.150),
    ] {
        let mut options = SettingsOptions::default();
        options.set(SettingId::ControllerSensitivity.index(), percent);
        let controls = options.user_settings().controls;
        for (axes, expected) in [
            ([1.0, 0.0], Vec2::new(yaw, 0.0)),
            ([0.0, 1.0], Vec2::new(0.0, pitch)),
        ] {
            let turned = degrees_in_a_tenth_second(&controls, 6, |sequence| DeviceFrame {
                controllers: vec![semantic_input::ControllerFrame {
                    activity_sequence: sequence,
                    axes: [0.0, 0.0, axes[0], axes[1], 0.0, 0.0, 0.0, 0.0],
                    ..Default::default()
                }],
                ..Default::default()
            });
            assert!(
                (turned - expected).length() < 0.02,
                "{axes:?} at {percent}% turned {turned}, expected {expected}"
            );
        }
    }
}

/// Touch look follows the drag distance alone, apart from the controller's timed turn.
#[test]
fn touch_drag_turns_by_distance_whatever_the_frame_rate() {
    for frames in [3, 6, 24] {
        let turned = degrees_in_a_tenth_second(
            &semantic_input::ControlSettings::default(),
            frames,
            |sequence| DeviceFrame {
                touches: vec![semantic_input::TouchContact {
                    contact_id: 1,
                    activity_sequence: sequence,
                    position: [0.0; 2],
                    delta: [0.01, 0.005],
                    hit_id: Some(semantic_input::touch::LOOK_SURFACE),
                }],
                ..Default::default()
            },
        );
        let routed = Vec2::new(0.01, 0.005) * semantic_input::MAX_LOOK_DELTA_PER_FRAME;
        let expected = routed * 0.15 * frames as f32;
        assert!(
            (turned - expected).length() < 0.02,
            "{frames} drags turned {turned}, expected {expected}"
        );
    }
}
