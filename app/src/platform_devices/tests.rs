use bevy::{
    ecs::system::RunSystemOnce,
    input::{
        ButtonInput,
        gamepad::{RawGamepadAxisChangedEvent, RawGamepadButtonChangedEvent, RawGamepadEvent},
        keyboard::{Key, KeyCode, KeyboardInput},
        mouse::{AccumulatedMouseMotion, MouseButton},
        touch::{TouchInput, TouchPhase},
    },
    math::Vec2,
    prelude::{App, Messages, Update, WindowPlugin},
    window::{CursorGrabMode, CursorMoved, CursorOptions, WindowEventSystems},
};
use client_shell::menu::MenuRuntime;
use client_state::{
    ConnectedPhysicalDevices, DetectedGameplayInputMode, EffectiveGameplayInputMode, ScreenFocus,
    SemanticInputSnapshot,
};
use semantic_input::{Action, InputMode};

use super::*;
use crate::semantic_controls::{
    PendingDeviceFrame, SemanticInputRuntime, SemanticRouteState, SemanticTouchTargets,
    collect_raw_input, finalize_semantic_input_after_ui_authority, route_semantic_input,
};
use crate::ui_runtime::touch_pointer::UiTouchStarts;

fn setup_test_app() -> App {
    let mut app = App::new();
    app.add_plugins(bevy::time::TimePlugin);
    app.init_resource::<ConnectedPhysicalDevices>();
    app.init_resource::<DetectedGameplayInputMode>();
    app.init_resource::<EffectiveGameplayInputMode>();
    app.init_resource::<AccumulatedMouseMotion>();
    app.init_resource::<ButtonInput<KeyCode>>();
    app.init_resource::<ButtonInput<MouseButton>>();
    app.init_resource::<UiTouchStarts>();
    app.init_resource::<ScreenFocus>();
    app.add_message::<TouchInput>();
    app.add_message::<GamepadEvent>();
    app
}

#[test]
fn gameplay_touch_wins_over_same_frame_mouse_arrival() {
    let mut app = scheduled_arbitration_app(0, 0);
    app.world_mut()
        .resource_mut::<ConnectedPhysicalDevices>()
        .mice = 1;
    app.world_mut().write_message(gameplay_touch_start(1));
    app.update();
    assert_eq!(
        app.world().resource::<EffectiveGameplayInputMode>().0,
        InputMode::Touch
    );
}

#[test]
fn gameplay_touch_wins_over_same_frame_mouse_motion() {
    let mut app = scheduled_arbitration_app(1, 0);
    app.insert_resource(PlatformMouseActivity(true));
    app.world_mut().write_message(gameplay_touch_start(3));
    app.update();
    assert_eq!(
        app.world().resource::<EffectiveGameplayInputMode>().0,
        InputMode::Touch
    );
}

#[test]
fn touch_on_menu_does_not_switch_mode_even_if_screen_focus_is_stale() {
    let mut app = setup_test_app();
    app.world_mut()
        .resource_mut::<ConnectedPhysicalDevices>()
        .mice = 1;
    app.world_mut()
        .resource_mut::<DetectedGameplayInputMode>()
        .0 = InputMode::KeyboardMouse;
    app.world_mut()
        .resource_mut::<EffectiveGameplayInputMode>()
        .0 = InputMode::KeyboardMouse;

    // Set up live MenuRuntime with a visible menu (visible: true)
    let menu = MenuRuntime::new(true, 1, "Test".into());
    assert!(menu.is_visible());
    app.insert_resource(menu);

    // Stale ScreenFocus says gameplay is active (menu_visible: false, absorbs_input: false)
    app.world_mut().resource_mut::<ScreenFocus>().menu_visible = false;
    app.world_mut().resource_mut::<ScreenFocus>().absorbs_input = false;

    // Touch start arrives
    app.world_mut().write_message(TouchInput {
        phase: TouchPhase::Started,
        position: Vec2::new(200.0, 200.0),
        force: None,
        id: 4,
        window: bevy::ecs::entity::Entity::PLACEHOLDER,
    });

    app.world_mut()
        .run_system_once(arbitrate_gameplay_input_mode)
        .unwrap();

    let effective = app.world().resource::<EffectiveGameplayInputMode>().0;
    assert_eq!(
        effective,
        InputMode::KeyboardMouse,
        "Touch on live visible menu must NOT switch mode to Touch even if ScreenFocus resource is stale"
    );
}

#[test]
fn touch_claimed_by_ui_touch_starts_never_switches_mode() {
    let mut app = setup_test_app();
    app.world_mut()
        .resource_mut::<ConnectedPhysicalDevices>()
        .mice = 1;
    app.world_mut()
        .resource_mut::<DetectedGameplayInputMode>()
        .0 = InputMode::KeyboardMouse;
    app.world_mut()
        .resource_mut::<EffectiveGameplayInputMode>()
        .0 = InputMode::KeyboardMouse;

    // UI touch starts claims contact id 5
    app.world_mut().resource_mut::<UiTouchStarts>().0.push(5);

    app.world_mut().write_message(TouchInput {
        phase: TouchPhase::Started,
        position: Vec2::new(50.0, 50.0),
        force: None,
        id: 5,
        window: bevy::ecs::entity::Entity::PLACEHOLDER,
    });

    app.world_mut()
        .run_system_once(arbitrate_gameplay_input_mode)
        .unwrap();

    let effective = app.world().resource::<EffectiveGameplayInputMode>().0;
    assert_eq!(
        effective,
        InputMode::KeyboardMouse,
        "Touch claimed by UiTouchStarts must never switch mode to Touch"
    );
}

#[test]
fn gameplay_touch_switches_to_touch_with_a_mouse_connected() {
    let mut app = setup_test_app();
    let sys_id = app.register_system(arbitrate_gameplay_input_mode);

    app.world_mut()
        .resource_mut::<ConnectedPhysicalDevices>()
        .mice = 1;
    // Settle device count in KeyboardMouse
    app.world_mut().run_system(sys_id).unwrap();
    assert_eq!(
        app.world().resource::<EffectiveGameplayInputMode>().0,
        InputMode::KeyboardMouse
    );
    app.update();

    // Unclaimed touch start in active gameplay with no simultaneous physical input
    app.world_mut().write_message(TouchInput {
        phase: TouchPhase::Started,
        position: Vec2::new(300.0, 300.0),
        force: None,
        id: 10,
        window: bevy::ecs::entity::Entity::PLACEHOLDER,
    });

    app.world_mut().run_system(sys_id).unwrap();

    assert_eq!(
        app.world().resource::<EffectiveGameplayInputMode>().0,
        InputMode::Touch
    );
}

/// Platform mouse input reaches the Bevy input state that gameplay reads after `InputSystems`
/// rebuild it for the frame.
#[test]
fn platform_mouse_input_survives_bevy_input_systems() {
    let mut app = App::new();
    app.add_plugins((
        bevy::prelude::MinimalPlugins,
        bevy::input::InputPlugin,
        WindowPlugin {
            primary_window: None,
            exit_condition: bevy::window::ExitCondition::DontExit,
            ..Default::default()
        },
    ))
    .add_systems(
        bevy::prelude::PreUpdate,
        (
            drain_platform_mouse_events.before(WindowEventSystems),
            detect_physical_mouse_activity.after(bevy::input::InputSystems),
        ),
    )
    .init_resource::<PlatformMouseActivity>();
    let _globals = ingress::lock_test_globals();
    let _ = ingress::take_platform_mouse_motion();
    let _ = ingress::take_platform_mouse_events();
    ingress::accumulate_platform_mouse_motion(3.0, -2.0);
    ingress::push_platform_mouse_button(ingress::mouse_buttons::BUTTON_PRIMARY, true, 0);

    app.update();

    assert_eq!(
        app.world().resource::<AccumulatedMouseMotion>().delta,
        Vec2::new(3.0, -2.0)
    );
    assert!(
        app.world()
            .resource::<ButtonInput<MouseButton>>()
            .pressed(MouseButton::Left)
    );
    assert!(app.world().resource::<PlatformMouseActivity>().0);
}

/// Starts a finger at a fixed point in the window.
fn gameplay_touch_start(id: u64) -> TouchInput {
    TouchInput {
        phase: TouchPhase::Started,
        position: Vec2::new(100.0, 100.0),
        force: None,
        id,
        window: bevy::ecs::entity::Entity::PLACEHOLDER,
    }
}

/// Lifts the finger at its starting point.
fn gameplay_touch_end(id: u64) -> TouchInput {
    TouchInput {
        phase: TouchPhase::Ended,
        ..gameplay_touch_start(id)
    }
}

/// An app that runs arbitration once per `update`, keeping its device counts and message cursor
/// across frames like production, starting in Touch with devices already settled.
fn scheduled_arbitration_app(mice: u32, keyboards: u32) -> App {
    let mut app = setup_test_app();
    app.add_systems(bevy::prelude::Update, arbitrate_gameplay_input_mode);
    *app.world_mut().resource_mut::<ConnectedPhysicalDevices>() =
        ConnectedPhysicalDevices { mice, keyboards };
    app.update();
    app.world_mut()
        .resource_mut::<EffectiveGameplayInputMode>()
        .0 = InputMode::Touch;
    app
}

#[test]
fn gameplay_tap_wins_over_a_same_frame_key_press_but_not_a_later_one() {
    let mut app = scheduled_arbitration_app(0, 1);

    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyW);
    app.world_mut().write_message(gameplay_touch_start(4));
    app.world_mut().write_message(gameplay_touch_end(4));
    app.update();
    assert_eq!(
        app.world().resource::<EffectiveGameplayInputMode>().0,
        InputMode::Touch
    );

    let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
    keys.clear();
    keys.press(KeyCode::KeyD);
    app.update();
    assert_eq!(
        app.world().resource::<EffectiveGameplayInputMode>().0,
        InputMode::KeyboardMouse
    );
}

/// A touch-emulated UI pointer press is not physical mouse activity, even with a mouse connected.
#[test]
fn touch_emulated_mouse_press_keeps_touch_mode() {
    let mut app = scheduled_arbitration_app(1, 0);

    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();

    assert_eq!(
        app.world().resource::<EffectiveGameplayInputMode>().0,
        InputMode::Touch
    );
}

/// Gameplay touch still selects Touch after physical input, with devices still connected.
#[test]
fn gameplay_touch_after_physical_input_selects_touch() {
    let mut app = scheduled_arbitration_app(1, 1);
    app.insert_resource(PlatformMouseActivity(true));
    app.update();
    assert_eq!(
        app.world().resource::<EffectiveGameplayInputMode>().0,
        InputMode::KeyboardMouse
    );

    app.insert_resource(PlatformMouseActivity(false));
    app.world_mut().write_message(gameplay_touch_start(5));
    app.update();
    assert_eq!(
        app.world().resource::<EffectiveGameplayInputMode>().0,
        InputMode::Touch
    );
}

/// Provides the mobile HUD without a renderer.
fn install_touch_controls(app: &mut App, enabled: bool) {
    let mut menu = MenuRuntime::new(false, 1, "Test".into());
    menu.set_touch_available(true);
    let mut presentation = client_ui::ui_runtime::presentation::UiPresentationRuntime::new(
        ui_engine::test_support::fixture_font(),
    )
    .unwrap();
    presentation.enable_touch_controls(enabled);
    app.insert_resource(menu)
        .insert_resource(UiPresentationResource(Box::new(presentation)));
}

/// The switching touch finds the controls before gameplay samples it.
#[test]
fn switching_to_touch_shows_touch_controls_before_gameplay_sampling() {
    let mut app = scheduled_arbitration_app(1, 0);
    app.world_mut()
        .resource_mut::<EffectiveGameplayInputMode>()
        .0 = InputMode::KeyboardMouse;
    install_touch_controls(&mut app, false);
    app.world_mut().write_message(gameplay_touch_start(6));
    app.update();

    assert_eq!(
        app.world().resource::<EffectiveGameplayInputMode>().0,
        InputMode::Touch
    );
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .touch_controls_enabled()
    );
}

/// Platform cursor positions, buttons and wheel steps reach the ordered window events in arrival
/// order, so UI clicks hit where the cursor is and wheel actions such as hotbar scrolling see
/// them; uncaptured movement also counts as mouse activity.
#[test]
fn platform_mouse_events_reach_ordered_window_events_in_order() {
    let _globals = ingress::lock_test_globals();
    let _ = ingress::take_platform_mouse_motion();
    let _ = ingress::take_platform_mouse_events();
    let mut app = App::new();
    app.add_message::<bevy::input::mouse::MouseMotion>()
        .add_message::<MouseButtonInput>()
        .add_message::<MouseWheel>()
        .add_message::<CursorMoved>()
        .add_message::<WindowEvent>()
        .init_resource::<PlatformMouseActivity>()
        .init_resource::<PlatformButtonModifiers>();
    let mut window = Window::default();
    window.resolution.set_scale_factor(2.0);
    app.world_mut().spawn((window, PrimaryWindow));

    ingress::push_platform_mouse_cursor(80.0, 60.0);
    ingress::push_platform_mouse_button(
        ingress::mouse_buttons::BUTTON_PRIMARY,
        true,
        ingress::android_meta::META_SHIFT_ON,
    );
    ingress::push_platform_mouse_scroll(-1.0, 0.0);
    app.world_mut()
        .run_system_once(drain_platform_mouse_events)
        .unwrap();
    app.world_mut()
        .run_system_once(bevy::window::send_typed_window_events)
        .unwrap();
    app.world_mut()
        .run_system_once(detect_physical_mouse_activity)
        .unwrap();

    let events = app.world().resource::<Messages<WindowEvent>>();
    let kinds = events
        .iter_current_update_messages()
        .map(|event| match event {
            WindowEvent::CursorMoved(moved)
                if moved.physical_position == Vec2::new(80.0, 60.0).as_dvec2() =>
            {
                "cursor"
            }
            WindowEvent::MouseButtonInput(_) => "button",
            WindowEvent::MouseWheel(wheel) if wheel.y == -1.0 => "wheel",
            _ => "other",
        })
        .collect::<Vec<_>>();
    assert_eq!(kinds, ["cursor", "button", "wheel"]);
    let mut windows = app
        .world_mut()
        .query_filtered::<&Window, With<PrimaryWindow>>();
    assert_eq!(
        windows.single(app.world()).unwrap().cursor_position(),
        Some(Vec2::new(40.0, 30.0))
    );
    assert!(app.world().resource::<PlatformMouseActivity>().0);
    let recorded = &app.world().resource::<PlatformButtonModifiers>().0;
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].1.shift);
}

/// An app with the production hybrid-input schedule, one connected mouse and gameplay already
/// switched to Touch by a gameplay touch.
fn hybrid_input_app_in_touch_mode() -> App {
    let mut app = App::new();
    app.add_plugins((
        bevy::prelude::MinimalPlugins,
        bevy::input::InputPlugin,
        WindowPlugin {
            primary_window: None,
            exit_condition: bevy::window::ExitCondition::DontExit,
            ..Default::default()
        },
    ));
    configure_hybrid_input(&mut app);
    configure_android_devices(&mut app);
    ingress::set_platform_physical_devices(1, 0);
    app.world_mut()
        .write_message(WindowEvent::CursorMoved(RawCursorMoved {
            window: Entity::PLACEHOLDER,
            physical_position: Vec2::new(40.0, 30.0).as_dvec2(),
        }));
    app.update();
    assert_eq!(
        app.world().resource::<EffectiveGameplayInputMode>().0,
        InputMode::KeyboardMouse
    );
    app.world_mut().write_message(gameplay_touch_start(20));
    app.update();
    app.world_mut().write_message(gameplay_touch_end(20));
    app.update();
    assert_eq!(
        app.world().resource::<EffectiveGameplayInputMode>().0,
        InputMode::Touch
    );
    app
}

/// Clears the process-wide platform queues and device counts a test leaves behind.
fn reset_platform_globals() {
    let _ = ingress::take_platform_mouse_motion();
    let _ = ingress::take_platform_mouse_events();
    ingress::set_platform_physical_devices(0, 0);
}

/// Mouse input that winit delivers straight to the window event stream, which the activity's
/// own mouse forwarding never sees, returns gameplay from Touch to Keyboard & Mouse.
#[test]
fn window_mouse_input_returns_touch_mode_to_keyboard_mouse() {
    let _globals = ingress::lock_test_globals();
    let window = Entity::PLACEHOLDER;
    let inputs = [
        WindowEvent::MouseMotion(MouseMotion {
            delta: Vec2::new(3.0, -2.0),
        }),
        WindowEvent::CursorMoved(RawCursorMoved {
            window,
            physical_position: Vec2::new(44.0, 30.0).as_dvec2(),
        }),
        WindowEvent::MouseButtonInput(MouseButtonInput {
            button: MouseButton::Right,
            state: ButtonState::Pressed,
            window,
        }),
        WindowEvent::MouseWheel(MouseWheel {
            unit: MouseScrollUnit::Line,
            x: 0.0,
            y: -1.0,
            window,
            phase: TouchPhase::Moved,
        }),
    ];
    for input in inputs {
        reset_platform_globals();
        let mut app = hybrid_input_app_in_touch_mode();
        app.world_mut().write_message(input.clone());
        app.update();
        assert_eq!(
            app.world().resource::<EffectiveGameplayInputMode>().0,
            InputMode::KeyboardMouse,
            "{input:?}"
        );
    }
    reset_platform_globals();
}

/// A mouse release with winit's accompanying unchanged cursor position, and a touch-emulated UI
/// press, which never reaches the window event stream, leave Touch selected.
#[test]
fn mouse_release_and_touch_emulated_press_keep_touch_mode() {
    let _globals = ingress::lock_test_globals();
    reset_platform_globals();
    let mut app = hybrid_input_app_in_touch_mode();
    let window = Entity::PLACEHOLDER;
    app.world_mut()
        .write_message(WindowEvent::CursorMoved(RawCursorMoved {
            window,
            physical_position: Vec2::new(40.0, 30.0).as_dvec2(),
        }));
    app.world_mut()
        .write_message(WindowEvent::MouseButtonInput(MouseButtonInput {
            button: MouseButton::Left,
            state: ButtonState::Released,
            window,
        }));
    app.world_mut().write_message(MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        window,
    });
    app.update();
    assert_eq!(
        app.world().resource::<EffectiveGameplayInputMode>().0,
        InputMode::Touch
    );
    reset_platform_globals();
}

/// Runs mobile arbitration, physical sampling and HUD publication in frame order.
fn mobile_app(android: bool) -> (App, Entity) {
    let mut app = App::new();
    app.add_plugins((
        bevy::prelude::MinimalPlugins,
        bevy::input::InputPlugin,
        WindowPlugin {
            primary_window: None,
            exit_condition: bevy::window::ExitCondition::DontExit,
            ..Default::default()
        },
    ))
    .init_resource::<UiTouchStarts>()
    .init_resource::<ScreenFocus>()
    .init_resource::<SemanticTouchTargets>()
    .init_resource::<PendingDeviceFrame>()
    .init_resource::<SemanticInputRuntime>()
    .init_resource::<SemanticRouteState>()
    .init_resource::<SemanticInputSnapshot>()
    .init_resource::<client_state::GameplayScreenControls>()
    .add_systems(
        Update,
        (
            collect_raw_input,
            route_semantic_input,
            finalize_semantic_input_after_ui_authority,
            client_shell::menu::screen_focus::publish_gameplay_screen_controls,
        )
            .chain(),
    );
    configure_hybrid_input(&mut app);
    if android {
        configure_android_devices(&mut app);
    }
    install_touch_controls(&mut app, true);
    let window = app
        .world_mut()
        .spawn((
            Window {
                focused: true,
                ..Default::default()
            },
            CursorOptions {
                grab_mode: CursorGrabMode::Locked,
                visible: false,
                ..Default::default()
            },
            PrimaryWindow,
        ))
        .id();
    (app, window)
}

/// The HUD and the gameplay sample must switch together, including idle frames.
fn expect_mode(app: &mut App, mode: InputMode) {
    app.update();
    let world = app.world();
    assert_eq!(world.resource::<DetectedGameplayInputMode>().0, mode);
    assert_eq!(world.resource::<EffectiveGameplayInputMode>().0, mode);
    assert_eq!(
        world
            .resource::<SemanticInputSnapshot>()
            .snapshot()
            .unwrap()
            .input_mode,
        mode
    );
    assert_eq!(
        world
            .resource::<UiPresentationResource>()
            .touch_controls_enabled(),
        mode == InputMode::Touch
    );
}

/// The release frame still belongs to touch.
fn lift_gameplay_finger(app: &mut App, id: u64) {
    app.world_mut().write_message(gameplay_touch_end(id));
    expect_mode(app, InputMode::Touch);
}

#[test]
fn held_gameplay_finger_keeps_its_control_through_gamepad_and_mouse_input() {
    let (mut app, _) = mobile_app(false);
    let pad = app.world_mut().spawn(Gamepad::default()).id();
    expect_mode(&mut app, InputMode::GamePad);
    let stick = |value| {
        RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftStickX,
            value,
        ))
    };
    app.world_mut().write_message(gameplay_touch_start(1));
    app.world_mut()
        .resource_mut::<SemanticTouchTargets>()
        .set(1, semantic_input::touch::JUMP);
    expect_mode(&mut app, InputMode::Touch);

    app.world_mut()
        .write_message(RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
            pad,
            GamepadButton::South,
            1.0,
        )));
    expect_mode(&mut app, InputMode::Touch);
    app.world_mut().write_message(stick(0.9));
    expect_mode(&mut app, InputMode::Touch);
    app.world_mut()
        .write_message(MouseMotion { delta: Vec2::X });
    expect_mode(&mut app, InputMode::Touch);
    assert_eq!(
        app.world().resource::<SemanticTouchTargets>().target(1),
        Some(semantic_input::touch::JUMP)
    );

    app.world_mut().write_message(stick(0.5));
    lift_gameplay_finger(&mut app, 1);
    assert_eq!(
        app.world().resource::<SemanticTouchTargets>().target(1),
        None
    );
    expect_mode(&mut app, InputMode::Touch);
    app.world_mut().write_message(stick(0.8));
    expect_mode(&mut app, InputMode::GamePad);
}

#[test]
fn mouse_can_take_over_only_after_the_last_gameplay_finger_lifts() {
    let (mut app, _) = mobile_app(false);
    let motion = MouseMotion { delta: Vec2::X };
    app.world_mut().write_message(motion);
    expect_mode(&mut app, InputMode::KeyboardMouse);
    app.world_mut().write_message(gameplay_touch_start(1));
    app.world_mut().write_message(gameplay_touch_start(2));
    app.world_mut().write_message(motion);
    expect_mode(&mut app, InputMode::Touch);
    lift_gameplay_finger(&mut app, 1);
    app.world_mut().write_message(motion);
    expect_mode(&mut app, InputMode::Touch);
    app.world_mut().write_message(motion);
    lift_gameplay_finger(&mut app, 2);
    app.world_mut().write_message(motion);
    expect_mode(&mut app, InputMode::KeyboardMouse);
}

#[test]
fn ui_finger_never_blocks_gamepad_or_mouse_after_the_start_claim_expires() {
    let (mut app, _) = mobile_app(false);
    app.world_mut().resource_mut::<UiTouchStarts>().0.push(1);
    app.world_mut().write_message(gameplay_touch_start(1));
    expect_mode(&mut app, InputMode::Touch);
    app.world_mut().resource_mut::<UiTouchStarts>().0.clear();

    app.world_mut().spawn(Gamepad::default());
    expect_mode(&mut app, InputMode::GamePad);
    app.world_mut()
        .write_message(MouseMotion { delta: Vec2::X });
    expect_mode(&mut app, InputMode::KeyboardMouse);
    app.world_mut().write_message(gameplay_touch_end(1));
    expect_mode(&mut app, InputMode::KeyboardMouse);
}

#[test]
fn cancelled_gameplay_finger_does_not_block_mouse_motion() {
    let (mut app, _) = mobile_app(false);
    app.world_mut().write_message(gameplay_touch_start(1));
    expect_mode(&mut app, InputMode::Touch);
    app.world_mut().write_message(TouchInput {
        phase: TouchPhase::Canceled,
        ..gameplay_touch_start(1)
    });
    app.world_mut()
        .write_message(MouseMotion { delta: Vec2::X });
    expect_mode(&mut app, InputMode::KeyboardMouse);
}

#[test]
fn closing_a_menu_does_not_reclaim_a_previous_gameplay_finger() {
    let (mut app, _) = mobile_app(false);
    app.world_mut().write_message(gameplay_touch_start(1));
    expect_mode(&mut app, InputMode::Touch);
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .set_visible(true);
    app.world_mut().spawn(Gamepad::default());
    expect_mode(&mut app, InputMode::GamePad);
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .set_visible(false);
    app.world_mut().write_message(gameplay_touch_end(1));
    expect_mode(&mut app, InputMode::GamePad);
}

#[test]
fn a_physical_resume_click_keeps_the_held_movement_stick_on_mobile() {
    let _globals = ingress::lock_test_globals();
    reset_platform_globals();
    for android in [false, true] {
        let (mut app, window) = mobile_app(android);
        if android {
            ingress::set_platform_physical_devices(1, 0);
        }
        let pad = app.world_mut().spawn(Gamepad::default()).id();
        expect_mode(&mut app, InputMode::GamePad);
        app.world_mut()
            .write_message(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                pad,
                GamepadAxis::LeftStickY,
                -1.0,
            )));
        expect_mode(&mut app, InputMode::GamePad);
        let movement = |app: &App| {
            app.world()
                .resource::<SemanticInputSnapshot>()
                .snapshot()
                .unwrap()
                .movement
        };
        assert_eq!(movement(&app), [0.0, -1.0]);

        let menu = |app: &mut App, visible, context| {
            app.world_mut()
                .resource_mut::<MenuRuntime>()
                .set_visible(visible);
            app.world_mut()
                .resource_mut::<SemanticInputRuntime>()
                .set_context(context);
        };
        let click = |state| {
            WindowEvent::MouseButtonInput(MouseButtonInput {
                window,
                button: MouseButton::Left,
                state,
            })
        };
        menu(&mut app, true, semantic_input::InputContext::UiFocused);
        app.update();
        app.world_mut().write_message(click(ButtonState::Pressed));
        app.update();
        assert_eq!(movement(&app), [0.0; 2]);

        menu(&mut app, false, semantic_input::InputContext::Gameplay);
        app.world_mut().write_message(click(ButtonState::Released));
        app.update();
        app.update();
        assert_eq!(movement(&app), [0.0, -1.0]);
        expect_mode(&mut app, InputMode::GamePad);
        app.world_mut().write_message(click(ButtonState::Pressed));
        expect_mode(&mut app, InputMode::KeyboardMouse);
        assert!(
            app.world()
                .resource::<SemanticInputSnapshot>()
                .phase(Action::Attack)
                .pressed
        );
        reset_platform_globals();
    }
}

/// The held stick returns with gameplay, but a key pressed on that same frame is newer input.
#[test]
fn a_key_pressed_as_a_menu_closes_wins_over_the_held_stick_on_mobile() {
    let _globals = ingress::lock_test_globals();
    reset_platform_globals();
    for key_pressed in [false, true] {
        let (mut app, window) = mobile_app(false);
        let pad = app.world_mut().spawn(Gamepad::default()).id();
        app.world_mut()
            .write_message(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                pad,
                GamepadAxis::LeftStickY,
                -1.0,
            )));
        expect_mode(&mut app, InputMode::GamePad);
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .set_visible(true);
        app.world_mut()
            .write_message(key_press(window, KeyCode::KeyA));
        expect_mode(&mut app, InputMode::KeyboardMouse);

        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .set_visible(false);
        if key_pressed {
            app.world_mut()
                .write_message(key_press(window, KeyCode::KeyW));
            expect_mode(&mut app, InputMode::KeyboardMouse);
        } else {
            expect_mode(&mut app, InputMode::GamePad);
        }
    }
}

/// A drifting or resting controller does not take over from touch without new input.
#[test]
fn touch_controls_stay_beside_a_held_stick_after_a_refocus_or_a_menu_on_mobile() {
    let _globals = ingress::lock_test_globals();
    reset_platform_globals();
    let (mut app, window) = mobile_app(false);
    let pad = app.world_mut().spawn(Gamepad::default()).id();
    app.world_mut()
        .write_message(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftStickY,
            -1.0,
        )));
    expect_mode(&mut app, InputMode::GamePad);
    app.world_mut().write_message(gameplay_touch_start(41));
    expect_mode(&mut app, InputMode::Touch);
    lift_gameplay_finger(&mut app, 41);
    for focused in [false, true] {
        app.world_mut().get_mut::<Window>(window).unwrap().focused = focused;
        expect_mode(&mut app, InputMode::Touch);
    }
    for visible in [true, false] {
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .set_visible(visible);
        expect_mode(&mut app, InputMode::Touch);
    }
}

/// A paired controller yields to touch and can be used again without reconnecting.
#[test]
fn android_and_ios_gamepads_switch_the_touch_overlay_and_gameplay_together() {
    let _globals = ingress::lock_test_globals();
    reset_platform_globals();
    for android in [true, false] {
        let (mut app, _) = mobile_app(android);
        expect_mode(&mut app, InputMode::Touch);
        let contact = semantic_input::TouchContact {
            contact_id: 29,
            activity_sequence: 0,
            position: [0.5, 0.5],
            delta: [0.0; 2],
            hit_id: Some(semantic_input::touch::JUMP),
        };
        app.world_mut()
            .resource_mut::<UiPresentationResource>()
            .set_touch_contacts(vec![contact]);
        let pad = app.world_mut().spawn(Gamepad::default()).id();
        expect_mode(&mut app, InputMode::GamePad);
        assert!(
            !app.world_mut()
                .resource_mut::<UiPresentationResource>()
                .set_touch_contacts(Vec::new())
        );
        expect_mode(&mut app, InputMode::GamePad);

        app.world_mut().resource_mut::<UiTouchStarts>().0.push(30);
        app.world_mut().write_message(gameplay_touch_start(30));
        expect_mode(&mut app, InputMode::GamePad);
        app.world_mut().resource_mut::<UiTouchStarts>().0.clear();
        app.world_mut().write_message(gameplay_touch_start(31));
        expect_mode(&mut app, InputMode::Touch);
        lift_gameplay_finger(&mut app, 31);

        let jump = |value| {
            RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                pad,
                GamepadButton::South,
                value,
            ))
        };
        app.world_mut().write_message(jump(1.0));
        expect_mode(&mut app, InputMode::GamePad);
        assert!(
            app.world()
                .resource::<SemanticInputSnapshot>()
                .phase(Action::Jump)
                .pressed
        );
        app.world_mut().write_message(gameplay_touch_start(32));
        expect_mode(&mut app, InputMode::Touch);
        assert!(
            app.world()
                .resource::<SemanticInputSnapshot>()
                .phase(Action::Jump)
                .released
        );
        app.world_mut().write_message(jump(0.0));
        expect_mode(&mut app, InputMode::Touch);
        lift_gameplay_finger(&mut app, 32);
        app.world_mut().write_message(jump(1.0));
        app.world_mut().write_message(gameplay_touch_start(36));
        expect_mode(&mut app, InputMode::Touch);
        app.world_mut().write_message(jump(0.0));
        expect_mode(&mut app, InputMode::Touch);
        lift_gameplay_finger(&mut app, 36);

        for (id, axis) in [
            (33, GamepadAxis::LeftStickX),
            (34, GamepadAxis::RightStickY),
        ] {
            let stick =
                |value| RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(pad, axis, value));
            app.world_mut().write_message(stick(0.1));
            expect_mode(&mut app, InputMode::Touch);
            app.world_mut().write_message(stick(0.9));
            expect_mode(&mut app, InputMode::GamePad);
            app.world_mut().write_message(gameplay_touch_start(id));
            expect_mode(&mut app, InputMode::Touch);
            lift_gameplay_finger(&mut app, id);
            app.world_mut().write_message(stick(0.0));
            expect_mode(&mut app, InputMode::Touch);
        }

        let trigger = |value| {
            RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                pad,
                GamepadButton::RightTrigger2,
                value,
            ))
        };
        app.world_mut().write_message(trigger(0.4));
        expect_mode(&mut app, InputMode::GamePad);
        app.world_mut().write_message(gameplay_touch_start(35));
        expect_mode(&mut app, InputMode::Touch);
        lift_gameplay_finger(&mut app, 35);
        app.world_mut().write_message(trigger(0.2));
        expect_mode(&mut app, InputMode::Touch);
        app.world_mut()
            .write_message(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                pad,
                GamepadAxis::LeftStickX,
                0.1,
            )));
        expect_mode(&mut app, InputMode::Touch);
        app.world_mut().write_message(jump(1.0));
        expect_mode(&mut app, InputMode::GamePad);
        app.world_mut().despawn(pad);
        expect_mode(&mut app, InputMode::Touch);
    }
}

/// A hardware key forwarded by the window backend.
fn key_press(window: Entity, key_code: KeyCode) -> KeyboardInput {
    KeyboardInput {
        key_code,
        logical_key: Key::Character("w".into()),
        state: ButtonState::Pressed,
        text: None,
        repeat: false,
        window,
    }
}

/// Only Android requires a matching count from the activity.
#[test]
fn physical_keys_and_relative_motion_hide_android_and_ios_touch_controls() {
    let _globals = ingress::lock_test_globals();
    reset_platform_globals();
    for android in [true, false] {
        let (mut app, window) = mobile_app(android);
        expect_mode(&mut app, InputMode::Touch);
        if android {
            ingress::set_platform_physical_devices(1, 1);
            expect_mode(&mut app, InputMode::KeyboardMouse);
            app.world_mut().write_message(gameplay_touch_start(40));
            expect_mode(&mut app, InputMode::Touch);
            lift_gameplay_finger(&mut app, 40);
        }
        let key = key_press(window, KeyCode::KeyW);
        app.world_mut()
            .write_message(WindowEvent::KeyboardInput(key));
        expect_mode(&mut app, InputMode::KeyboardMouse);
        expect_mode(&mut app, InputMode::KeyboardMouse);
        app.world_mut().write_message(gameplay_touch_start(41));
        expect_mode(&mut app, InputMode::Touch);
        lift_gameplay_finger(&mut app, 41);
        app.world_mut()
            .write_message(MouseMotion { delta: Vec2::X });
        expect_mode(&mut app, InputMode::KeyboardMouse);
        app.world_mut().write_message(gameplay_touch_start(42));
        expect_mode(&mut app, InputMode::Touch);
        reset_platform_globals();
    }
}

/// Text editing and pointer emulation on iOS do not imply a hardware keyboard or mouse.
#[test]
fn ios_soft_keyboard_and_emulated_mouse_keep_touch_controls() {
    let (mut app, window) = mobile_app(false);
    app.world_mut()
        .get_mut::<Window>(window)
        .unwrap()
        .ime_enabled = true;
    app.world_mut()
        .write_message(key_press(window, KeyCode::Backspace));
    app.world_mut().write_message(MouseButtonInput {
        window,
        state: ButtonState::Pressed,
        button: MouseButton::Left,
    });
    expect_mode(&mut app, InputMode::Touch);
}

/// Disconnecting an unrelated device must not revive the touch controls.
#[test]
fn android_keeps_the_active_physical_device_until_it_leaves() {
    let _globals = ingress::lock_test_globals();
    reset_platform_globals();
    let (mut app, _) = mobile_app(true);
    ingress::set_platform_physical_devices(1, 0);
    expect_mode(&mut app, InputMode::KeyboardMouse);
    let pad = app.world_mut().spawn(Gamepad::default()).id();
    expect_mode(&mut app, InputMode::GamePad);
    ingress::set_platform_physical_devices(0, 0);
    expect_mode(&mut app, InputMode::GamePad);
    ingress::set_platform_physical_devices(1, 0);
    expect_mode(&mut app, InputMode::KeyboardMouse);
    app.world_mut()
        .write_message(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::RightStickX,
            1.0,
        )));
    expect_mode(&mut app, InputMode::GamePad);
    app.world_mut().despawn(pad);
    expect_mode(&mut app, InputMode::KeyboardMouse);
    reset_platform_globals();
    expect_mode(&mut app, InputMode::Touch);
}
