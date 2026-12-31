use super::*;
use crate::semantic_controls::SemanticInputRuntime;
use bevy::{
    input::{
        ButtonState,
        keyboard::{Key, KeyboardInput},
        mouse::{MouseButtonInput, MouseMotion},
    },
    window::{CursorGrabMode, WindowEvent},
};
use semantic_input::{DeviceFrame, KeyboardMouseFrame};

/// A captured desktop frame with held movement and attack, after their initial press.
fn desktop(delta: Vec2) -> DeviceFrame {
    DeviceFrame {
        keyboard_mouse: Some(KeyboardMouseFrame {
            keys: vec![client_shell::physical_input::keyboard_usage(KeyCode::KeyW).unwrap()],
            mouse_buttons: vec![
                client_shell::physical_input::mouse_button_code(MouseButton::Left).unwrap(),
            ],
            mouse_motion: delta.to_array(),
            ..default()
        }),
        ..default()
    }
}

/// Exercise the production gate and camera with only the GPU and retained HUD substituted.
fn fixture(now: Instant) -> App {
    let mut app = super::super::non_tick::tests::gameplay();
    let mut runtime = SemanticInputRuntime::default();
    runtime.route_and_finalize(desktop(Vec2::ZERO)).unwrap();
    let held = runtime.route_and_finalize(desktop(Vec2::ZERO)).unwrap();
    assert!(held.phases[semantic_input::Action::MoveForward as usize].held);
    assert!(held.phases[semantic_input::Action::Attack as usize].held);
    app.add_message::<MouseButtonInput>()
        .add_message::<MouseMotion>()
        .init_resource::<Replay>()
        .init_resource::<Time>()
        .init_resource::<TimeUpdateStrategy>()
        .init_resource::<FrameInputOwner>()
        .init_resource::<CameraSettingsAuthority>()
        .init_resource::<client_presentation::camera::look::LookSmoother>()
        .init_resource::<LocalViewPose>()
        .init_resource::<RuntimeStageProfiler>()
        .insert_resource(runtime)
        .insert_resource(AutoFly::new(false))
        .insert_resource(PlayerRuntime(player_state::PlayerState::new(1)))
        .insert_resource(UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1)))
        .insert_resource(NetworkHandle::<PackApplication>::stub().0);
    let world = app.world_mut();
    world.resource_mut::<SemanticInputSnapshot>().replace(held);
    world.resource_mut::<Time<Real>>().update_with_instant(now);
    world.spawn((
        PrimaryWindow,
        Window {
            focused: true,
            visible: true,
            ..default()
        },
        CursorOptions {
            grab_mode: CursorGrabMode::Locked,
            visible: false,
            ..default()
        },
    ));
    world.spawn((Camera3d::default(), FlyCamera::default()));
    remember_full_frame(world);
    app
}

/// Submit to a headless sink with a controlled HUD deadline.
fn replay(world: &mut World, now: Instant, ready: bool) -> bool {
    drive(
        world,
        now,
        |_, _| ready,
        |world, patch, _| {
            world.insert_resource(patch);
            true
        },
    )
}

#[test]
fn gameplay_capture_admits_locked_cursor_positions_but_release_blocks_replay() {
    let start = Instant::now();
    let mut app = fixture(start);
    let world = app.world_mut();
    world.resource_mut::<ScreenFocus>().steals_mouse = Some(true);
    remember_full_frame(world);
    let window = world.resource::<Replay>().source.unwrap().window;
    let rotation = world.resource::<LocalViewPose>().rotation();
    world.write_message(WindowEvent::CursorMoved(bevy::window::RawCursorMoved {
        window,
        physical_position: Vec2::splat(80.0).as_dvec2(),
    }));
    assert!(replay(world, start + Duration::from_millis(1), true));
    assert_eq!(rotation, world.resource::<LocalViewPose>().rotation());
    assert_eq!(
        world.resource::<Replay>().input.sample(world, window),
        Some(Vec2::ZERO)
    );
    world.resource_mut::<ScreenFocus>().steals_mouse = Some(false);
    assert!(!replay(world, start + Duration::from_millis(2), true));
    assert!(
        source(
            world,
            window,
            world.resource::<Replay>().source.unwrap().camera
        )
        .is_none()
    );
}

#[test]
fn held_movement_and_raw_mouse_match_full_look_and_keep_tick_debt() {
    let start = Instant::now();
    let mut fast = fixture(start);
    let mut normal = fixture(start);
    for (index, delta) in [
        Vec2::new(25.0, -7.0),
        Vec2::new(-400.0, 1800.0),
        Vec2::new(2.0, -31.0),
    ]
    .into_iter()
    .enumerate()
    {
        let now = start + Duration::from_millis((index as u64 + 1) * 10);
        let world = fast.world_mut();
        let window = world.resource::<Replay>().source.unwrap().window;
        world.write_message(WindowEvent::CursorMoved(bevy::window::RawCursorMoved {
            window,
            physical_position: Vec2::splat(100.0).as_dvec2(),
        }));
        world.write_message(WindowEvent::MouseMotion(MouseMotion { delta }));
        assert!(replay(world, now, true));
        let reference = normal.world_mut();
        let input = reference
            .resource_mut::<SemanticInputRuntime>()
            .route_and_finalize(desktop(delta))
            .unwrap();
        reference
            .resource_mut::<SemanticInputSnapshot>()
            .replace(input);
        reference
            .run_system_cached(client_interaction::camera::update_look)
            .unwrap();
        assert_eq!(
            world
                .resource::<LocalViewPose>()
                .rotation()
                .to_array()
                .map(f32::to_bits),
            reference
                .resource::<LocalViewPose>()
                .rotation()
                .to_array()
                .map(f32::to_bits)
        );
        assert_eq!(
            world.resource::<FastReplayPatch>().camera_rotation,
            world.resource::<LocalViewPose>().rotation()
        );
        let events = world.resource::<Messages<WindowEvent>>();
        assert!(events.get_cursor().read(events).all(|event| {
            matches!(event, WindowEvent::CursorMoved(moved) if moved.window == window)
                || matches!(event, WindowEvent::MouseMotion(motion) if motion.delta == Vec2::ZERO)
        }));
    }
    let world = fast.world_mut();
    assert!(!replay(world, start + Duration::from_millis(50), true));
    world.run_system_cached(restore_clock).unwrap();
    let mut clock = world.resource_mut::<Time<Real>>();
    clock.update_with_instant(start + Duration::from_millis(50));
    assert_eq!(clock.delta(), Duration::from_millis(50));
}

#[test]
fn discrete_batches_and_hud_deadlines_leave_motion_for_the_full_update() {
    let start = Instant::now();
    let now = start + Duration::from_millis(1);
    for state in [ButtonState::Pressed, ButtonState::Released] {
        let mut app = fixture(start);
        let world = app.world_mut();
        world.write_message(WindowEvent::MouseMotion(MouseMotion { delta: Vec2::X }));
        assert!(!replay(world, now, false));
        world.write_message(KeyboardInput {
            key_code: KeyCode::KeyW,
            logical_key: Key::Character("w".into()),
            state,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        });
        assert!(!replay(world, now, true));
        let events = world.resource::<Messages<WindowEvent>>();
        assert!(
            matches!(events.get_cursor().read(events).next(),Some(WindowEvent::MouseMotion(motion)) if motion.delta == Vec2::X)
        );
    }
    let mut app = fixture(start);
    app.world_mut()
        .write_message(WindowEvent::MouseButtonInput(MouseButtonInput {
            button: MouseButton::Left,
            state: ButtonState::Pressed,
            window: Entity::PLACEHOLDER,
        }));
    assert!(!replay(app.world_mut(), now, true));
}

#[test]
fn queued_network_control_wakes_main_without_consuming_it() {
    let start = Instant::now();
    let mut app = fixture(start);
    let (network, sender) = NetworkHandle::<PackApplication>::stub_with_control_sender();
    app.insert_resource(network);
    sender
        .try_send(client_session::NetworkControlEvent::Failed {
            message: "closed".into(),
            decode_error_count: 0,
            server_disconnect: None,
            origin: client_session::NetworkFailureOrigin::Receive,
        })
        .unwrap();
    assert!(!replay(
        app.world_mut(),
        start + Duration::from_millis(1),
        true
    ));
    assert_eq!(
        app.world()
            .resource::<NetworkHandle<PackApplication>>()
            .pending_event_count(),
        1
    );
}
