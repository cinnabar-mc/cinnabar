use super::*;
use bevy::{
    input::{
        gamepad::{GamepadAxis, GamepadButton},
        keyboard::Key,
        mouse::MouseButtonInput,
        touch::TouchInput,
    },
    math::Vec2,
    prelude::{App, Entity, IntoScheduleConfigs, ResMut, Resource, Update},
};

#[derive(Resource, Default)]
struct Runs(u32);

fn count(mut runs: ResMut<Runs>) {
    runs.0 += 1;
}

/// An app with every raw input resource and one counting reader in [`RawInputReaders`].
fn app() -> App {
    let mut app = App::new();
    app.init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<Touches>()
        .init_resource::<Runs>()
        .add_message::<KeyboardInput>()
        .add_message::<KeyboardFocusLost>()
        .configure_sets(Update, RawInputReaders.run_if(raw_input_activity))
        .add_systems(Update, count.in_set(RawInputReaders));
    app
}

fn runs(app: &App) -> u32 {
    app.world().resource::<Runs>().0
}

/// A hidden menu settles, but an input edge or a newly opened screen may never wait for a tick.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_quiet_menu_wakes_immediately_for_keys_clicks_and_screens() {
    if launcher::TOUCH_PRIMARY {
        return;
    }
    use crate::{menu::MenuRuntime, ui_resources::UiRuntimeResource};
    let mut app = App::new();
    app.init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<Touches>()
        .init_resource::<Runs>()
        .add_message::<KeyboardInput>()
        .add_message::<KeyboardFocusLost>()
        .insert_resource(MenuRuntime::new(false, 2, "Test".into()))
        .insert_resource(UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1)))
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .add_systems(Update, count.run_if(menu_input_due));
    app.world_mut().spawn((
        Window {
            focused: true,
            ..Default::default()
        },
        PrimaryWindow,
    ));
    for _ in 0..4 {
        app.update();
    }
    let before = runs(&app);
    app.update();
    assert_eq!(runs(&app), before);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyE);
    app.update();
    assert_eq!(runs(&app), before + 1);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear();
    app.update();
    app.update();
    let before = runs(&app);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    assert_eq!(runs(&app), before + 1);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear();
    app.update();
    app.update();
    let before = runs(&app);
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .set_visible(true);
    app.update();
    assert_eq!(runs(&app), before + 1);
}

/// Several redraws can run between rotations of Bevy's message buffers.
#[test]
fn retained_messages_wake_once_per_batch() {
    let mut app = app();
    app.update();
    for repeat in [false, true] {
        app.world_mut().write_message(KeyboardInput {
            key_code: KeyCode::KeyE,
            logical_key: Key::Character("e".into()),
            state: ButtonState::Pressed,
            text: None,
            repeat,
            window: Entity::PLACEHOLDER,
        });
        app.world_mut().write_message(KeyboardFocusLost);
        let before = runs(&app);
        for _ in 0..3 {
            app.world_mut().run_schedule(Update);
        }
        assert_eq!(runs(&app), before + 1);
    }
}

/// Readers skip a frame without input and run on every frame that carries some.
#[test]
fn readers_run_only_on_frames_with_raw_input() {
    let mut app = app();
    app.update();
    assert_eq!(runs(&app), 0, "a frame without input skips the readers");

    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyQ);
    app.update();
    assert_eq!(runs(&app), 1, "a just-pressed key runs them");

    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear();
    app.update();
    assert_eq!(runs(&app), 1, "a key held without change does not");

    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(KeyCode::KeyQ);
    app.update();
    assert_eq!(runs(&app), 2, "its release does");
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear();

    app.world_mut().write_message(KeyboardInput {
        key_code: KeyCode::KeyE,
        logical_key: Key::Character("e".into()),
        state: ButtonState::Pressed,
        text: None,
        repeat: false,
        window: Entity::PLACEHOLDER,
    });
    app.update();
    assert_eq!(runs(&app), 3, "a keyboard message runs them");
    let settled = settle(&mut app);

    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    assert_eq!(runs(&app), settled + 1, "a mouse press runs them");
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear();

    let before = runs(&app);
    app.world_mut().write_message(KeyboardFocusLost);
    app.update();
    assert_eq!(runs(&app), before + 1, "losing keyboard focus runs them");
    let settled = settle(&mut app);

    let pad = app.world_mut().spawn(Gamepad::default()).id();
    app.update();
    app.update();
    assert_eq!(
        runs(&app),
        settled + 2,
        "a connected gamepad runs them every frame"
    );
    app.world_mut().despawn(pad);
    app.update();
    assert_eq!(runs(&app), settled + 2);
}

/// Updates until buffered messages expire, then checks that a quiet frame skips the readers
/// again, returning the run count.
fn settle(app: &mut App) -> u32 {
    for _ in 0..3 {
        app.update();
    }
    let settled = runs(app);
    app.update();
    assert_eq!(runs(app), settled, "a quiet frame skips the readers again");
    settled
}

/// A harness without the input resources runs every reader, as it did before the condition.
#[test]
fn missing_input_resources_count_as_input() {
    let mut app = App::new();
    app.init_resource::<Runs>()
        .configure_sets(Update, RawInputReaders.run_if(raw_input_activity))
        .add_systems(Update, count.in_set(RawInputReaders));
    app.update();
    assert_eq!(runs(&app), 1);
}

/// What the gameplay router reports, and the mode screens end up with.
#[derive(Resource)]
struct Mode {
    os: &'static str,
    routed: Option<InputMode>,
    used: InputMode,
}

/// Keeps the mode over idle frames, as the UI runtime does.
fn track(mut device: UsedDevice, mut mode: ResMut<Mode>) {
    if let Some(used) = device.mode_on(mode.os, mode.routed) {
        mode.used = used;
    }
}

/// A mouse player under a screen with an idle gamepad connected, which the router reports.
fn screen_app() -> (App, Entity) {
    let mut app = App::new();
    app.add_message::<WindowEvent>()
        .insert_resource(ScreenFocus {
            ui_focused: true,
            ..Default::default()
        })
        .insert_resource(Mode {
            os: "macos",
            routed: Some(InputMode::GamePad),
            used: InputMode::KeyboardMouse,
        })
        .add_systems(Update, track);
    let pad = app.world_mut().spawn(Gamepad::default()).id();
    app.update();
    (app, pad)
}

/// Runs a frame carrying `event` and returns the mode after it.
fn after(app: &mut App, event: Option<WindowEvent>) -> InputMode {
    if let Some(event) = event {
        app.world_mut().write_message(event);
    }
    app.update();
    app.world().resource::<Mode>().used
}

fn click() -> WindowEvent {
    WindowEvent::MouseButtonInput(MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        window: Entity::PLACEHOLDER,
    })
}

fn touch(phase: TouchPhase) -> WindowEvent {
    WindowEvent::TouchInput(TouchInput {
        phase,
        position: Vec2::ZERO,
        window: Entity::PLACEHOLDER,
        force: None,
        id: 1,
    })
}

fn key(key_code: KeyCode) -> WindowEvent {
    WindowEvent::KeyboardInput(KeyboardInput {
        key_code,
        logical_key: Key::Character("e".into()),
        state: ButtonState::Pressed,
        text: None,
        repeat: false,
        window: Entity::PLACEHOLDER,
    })
}

fn moved(position: Vec2) -> WindowEvent {
    WindowEvent::CursorMoved(RawCursorMoved {
        window: Entity::PLACEHOLDER,
        physical_position: position.as_dvec2(),
    })
}

/// A connected gamepad nobody touches never takes a screen from the mouse.
#[test]
fn a_screen_keeps_the_mode_until_another_device_is_used() {
    let (mut app, pad) = screen_app();
    assert_eq!(
        after(&mut app, Some(moved(Vec2::ZERO))),
        InputMode::KeyboardMouse
    );

    let press = |app: &mut App, down: bool| {
        let mut pad = app.world_mut().get_mut::<Gamepad>(pad).unwrap();
        pad.digital_mut().reset_all();
        if down {
            pad.digital_mut().press(GamepadButton::South);
        }
    };
    press(&mut app, true);
    assert_eq!(after(&mut app, None), InputMode::GamePad);
    press(&mut app, false);
    assert_eq!(after(&mut app, None), InputMode::GamePad, "idle frames");
    assert_eq!(after(&mut app, Some(moved(Vec2::ZERO))), InputMode::GamePad);
    assert_eq!(after(&mut app, Some(click())), InputMode::KeyboardMouse);
    assert_eq!(
        after(&mut app, Some(touch(TouchPhase::Started))),
        InputMode::Touch
    );
    assert_eq!(
        after(&mut app, Some(moved(Vec2::X))),
        InputMode::KeyboardMouse
    );
    assert_eq!(
        after(&mut app, Some(touch(TouchPhase::Ended))),
        InputMode::KeyboardMouse,
        "only a landing finger counts"
    );
}

/// A stick held over counts once, so it cannot trade modes with a moving mouse every frame.
#[test]
fn a_held_stick_is_used_once() {
    let (mut app, pad) = screen_app();
    app.world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .analog_mut()
        .set(GamepadAxis::LeftStickX, 0.9);
    assert_eq!(after(&mut app, None), InputMode::GamePad);
    assert_eq!(
        after(&mut app, Some(moved(Vec2::X))),
        InputMode::KeyboardMouse
    );
    assert_eq!(after(&mut app, None), InputMode::KeyboardMouse);
}

/// Touch keyboards send key events too, so a platform that counts none stays on touch.
#[test]
fn a_touch_keyboard_is_not_a_keyboard() {
    let (mut app, _) = screen_app();
    after(&mut app, Some(touch(TouchPhase::Started)));
    app.insert_resource(ConnectedPhysicalDevices::default());
    assert_eq!(
        after(&mut app, Some(key(KeyCode::Backspace))),
        InputMode::Touch
    );
    app.insert_resource(ConnectedPhysicalDevices {
        keyboards: 1,
        ..Default::default()
    });
    assert_eq!(
        after(&mut app, Some(key(KeyCode::Backspace))),
        InputMode::KeyboardMouse
    );
}

/// iOS counts no keyboards, so its touch keyboard's Backspace must not end touch mode mid-edit.
#[test]
fn an_ios_touch_keyboard_backspace_is_not_a_keyboard() {
    let (mut app, _) = screen_app();
    app.world_mut().resource_mut::<Mode>().os = "ios";
    let window = app
        .world_mut()
        .spawn((Window::default(), PrimaryWindow))
        .id();
    let editing = |app: &mut App, enabled: bool| {
        app.world_mut()
            .get_mut::<Window>(window)
            .unwrap()
            .ime_enabled = enabled;
        after(app, Some(touch(TouchPhase::Started)));
    };
    editing(&mut app, true);
    assert_eq!(
        after(&mut app, Some(key(KeyCode::Backspace))),
        InputMode::Touch
    );
    assert_eq!(
        after(&mut app, Some(key(KeyCode::KeyE))),
        InputMode::KeyboardMouse,
        "only a hardware keyboard sends identified letters"
    );
    editing(&mut app, false);
    assert_eq!(
        after(&mut app, Some(key(KeyCode::Backspace))),
        InputMode::KeyboardMouse,
        "without text input Backspace comes from a hardware keyboard"
    );
}

/// A desktop Backspace is a physical key, even while an input method is active.
#[test]
fn a_desktop_backspace_is_a_keyboard_under_an_input_method() {
    for os in ["macos", "windows", "linux"] {
        for ime_enabled in [false, true] {
            let (mut app, pad) = screen_app();
            app.world_mut().resource_mut::<Mode>().os = os;
            app.world_mut().spawn((
                Window {
                    ime_enabled,
                    ..Default::default()
                },
                PrimaryWindow,
            ));
            app.world_mut()
                .get_mut::<Gamepad>(pad)
                .unwrap()
                .digital_mut()
                .press(GamepadButton::South);
            assert_eq!(after(&mut app, None), InputMode::GamePad);
            app.world_mut()
                .get_mut::<Gamepad>(pad)
                .unwrap()
                .digital_mut()
                .reset_all();
            assert_eq!(
                after(&mut app, Some(key(KeyCode::Backspace))),
                InputMode::KeyboardMouse,
                "{os}, input method {ime_enabled}"
            );
        }
    }
}

/// The router sampled the closing frame under the screen, so its idle gamepad is stale there.
#[test]
fn a_closing_screen_ignores_the_stale_router() {
    let (mut app, _) = screen_app();
    app.insert_resource(ScreenFocus::default());
    assert_eq!(after(&mut app, None), InputMode::KeyboardMouse);
    assert_eq!(
        after(&mut app, None),
        InputMode::GamePad,
        "gameplay follows the router again from the next frame"
    );
}

/// Gameplay keeps the router's mode, and input from before a screen opened stays behind.
#[test]
fn gameplay_follows_the_router() {
    let (mut app, _) = screen_app();
    app.insert_resource(ScreenFocus::default());
    app.update();
    assert_eq!(after(&mut app, Some(click())), InputMode::GamePad);
    app.insert_resource(ScreenFocus {
        ui_focused: true,
        ..Default::default()
    });
    assert_eq!(after(&mut app, None), InputMode::GamePad);
}

/// An iOS player with a keyboard and mouse fallback from the router.
fn ios_gameplay_app() -> (App, Entity) {
    let (mut app, pad) = screen_app();
    app.insert_resource(ScreenFocus::default());
    let mut mode = app.world_mut().resource_mut::<Mode>();
    mode.os = "ios";
    mode.routed = Some(InputMode::KeyboardMouse);
    (app, pad)
}

fn open_screen(app: &mut App) {
    app.insert_resource(ScreenFocus {
        ui_focused: true,
        ..Default::default()
    });
}

/// A form opened after the finger lifts must not take the router's keyboard and mouse fallback.
#[test]
fn ios_gameplay_keeps_the_last_used_device() {
    let (mut app, pad) = ios_gameplay_app();
    assert_eq!(
        after(&mut app, Some(key(KeyCode::KeyW))),
        InputMode::KeyboardMouse,
        "a hardware key"
    );
    for event in [
        Some(touch(TouchPhase::Started)),
        Some(touch(TouchPhase::Ended)),
        None,
        None,
    ] {
        assert_eq!(after(&mut app, event), InputMode::Touch);
    }
    open_screen(&mut app);
    assert_eq!(after(&mut app, None), InputMode::Touch, "the form opens");
    app.insert_resource(ScreenFocus::default());
    for _ in 0..2 {
        assert_eq!(after(&mut app, None), InputMode::Touch, "the form closed");
    }

    app.world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .press(GamepadButton::South);
    assert_eq!(after(&mut app, None), InputMode::GamePad);
    app.world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .reset_all();
    assert_eq!(after(&mut app, None), InputMode::GamePad, "idle gameplay");
    assert_eq!(
        after(&mut app, Some(key(KeyCode::KeyW))),
        InputMode::KeyboardMouse
    );
    open_screen(&mut app);
    assert_eq!(after(&mut app, None), InputMode::KeyboardMouse);
}

/// The UI runtime starts on keyboard and mouse, so iOS must replace that before any input.
#[test]
fn an_unprompted_ios_form_before_any_input_is_touch() {
    let (mut app, _) = ios_gameplay_app();
    open_screen(&mut app);
    assert_eq!(after(&mut app, None), InputMode::Touch);
}

/// A screen opened after mobile gameplay inherits its mode until it gets its own input.
#[test]
fn mobile_forms_inherit_the_gameplay_device() {
    for os in ["android", "ios"] {
        let (mut app, _) = ios_gameplay_app();
        app.world_mut().resource_mut::<Mode>().os = os;
        app.insert_resource(EffectiveGameplayInputMode(InputMode::GamePad));
        app.update();
        assert_eq!(after(&mut app, None), InputMode::GamePad);
        open_screen(&mut app);
        assert_eq!(after(&mut app, None), InputMode::GamePad);
        assert_eq!(
            after(&mut app, Some(touch(TouchPhase::Started))),
            InputMode::Touch
        );
    }
}
