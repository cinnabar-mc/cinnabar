//! Backend wheel events reach hotbar selection with Bedrock's step policy and the player's setting.

use std::time::Duration;

use bevy::input::mouse::{AccumulatedMouseScroll, MouseScrollUnit, MouseWheel};
use client_interaction::{
    hotbar::{PRECISE_WHEEL_INTERVAL, queue_hotbar_selection},
    item_use::ItemUseRuntime,
};
use client_state::{PlayerRuntime, RuntimeSettings, ScreenFocus, SemanticInputSnapshot};
use semantic_input::{
    Action, ActionBinding, ControlSettings, InputChord, InputContext, InputMode,
    SemanticInputRouter,
};

use super::*;

#[derive(Resource)]
struct TestRouter(SemanticInputRouter);

/// Returns default settings with the wheel turned on or off.
fn wheel_settings(wheel_enabled: bool) -> RuntimeSettings {
    let mut user_settings = ui::UserSettings::default();
    user_settings.gameplay.mouse_wheel_hotbar_scrolling = wheel_enabled;
    let mut settings = RuntimeSettings::default();
    settings.replace_user_settings(user_settings);
    settings
}

/// Builds an app at slot 0 that collects real window events, without a renderer or server.
fn wheel_app(wheel_enabled: bool) -> App {
    let mut player = PlayerRuntime(player_state::PlayerState::new(1));
    player.inventory.set_local_selected_slot(0);

    let mut app = App::new();
    app.add_message::<WindowEvent>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<Touches>()
        .init_resource::<SemanticTouchTargets>()
        .init_resource::<PendingDeviceFrame>()
        .init_resource::<ItemUseRuntime>()
        .init_resource::<Time<Real>>()
        .insert_resource(wheel_settings(wheel_enabled))
        .insert_resource(player)
        .insert_resource(TestRouter(SemanticInputRouter::default()))
        .add_systems(Update, collect_raw_input);
    app.world_mut().spawn((
        Window {
            focused: true,
            ..Default::default()
        },
        CursorOptions {
            grab_mode: bevy::window::CursorGrabMode::Locked,
            visible: false,
            ..Default::default()
        },
        PrimaryWindow,
    ));
    app
}

/// Returns the entity every backend event in these tests targets.
fn primary_window(app: &mut App) -> Entity {
    app.world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .unwrap()
}

/// Queues one backend wheel event for the next frame.
fn turn_wheel(app: &mut App, unit: MouseScrollUnit, y: f32) {
    let window = primary_window(app);
    app.world_mut()
        .write_message(WindowEvent::MouseWheel(MouseWheel {
            phase: bevy::input::touch::TouchPhase::Moved,
            unit,
            x: 0.0,
            y,
            window,
        }));
}

/// Queues a press and release of one key for the next frame.
fn tap_key(app: &mut App, key_code: KeyCode) {
    let window = primary_window(app);
    for state in [ButtonState::Pressed, ButtonState::Released] {
        app.world_mut().write_message(WindowEvent::KeyboardInput(
            bevy::input::keyboard::KeyboardInput {
                key_code,
                logical_key: bevy::input::keyboard::Key::Character("x".into()),
                state,
                text: None,
                repeat: false,
                window,
            },
        ));
    }
}

/// Collects, routes and applies one frame, then returns the selected slot.
fn frame(app: &mut App) -> Option<u8> {
    app.update();
    let mut frame = app
        .world_mut()
        .resource_mut::<PendingDeviceFrame>()
        .frame
        .take()
        .expect("collected device frame");
    frame
        .keyboard_mouse
        .as_mut()
        .expect("captured desktop frame")
        .activity_sequence = 1;
    let snapshot = {
        let router = &mut app.world_mut().resource_mut::<TestRouter>().0;
        router.route(frame).unwrap();
        router.finalize().unwrap()
    };
    let ordered = snapshot.ordered.expect("ordered actions");
    for edge in ordered.events().iter().filter(|edge| edge.pressed) {
        app.world_mut()
            .run_system_cached_with(crate::hotbar::ordered::select, edge.action)
            .unwrap();
    }
    selected_slot(app)
}

/// Returns the locally selected slot.
fn selected_slot(app: &App) -> Option<u8> {
    app.world()
        .resource::<PlayerRuntime>()
        .selected_hotbar_slot()
}

/// Moves the frame clock on by `elapsed`.
fn advance(app: &mut App, elapsed: Duration) {
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(elapsed);
}

/// The clock never moves here, so a cooldown on notches would hold the later frames back.
#[test]
fn notches_select_one_slot_per_frame_without_a_cooldown() {
    let mut app = wheel_app(true);
    turn_wheel(&mut app, MouseScrollUnit::Line, -3.0);
    assert_eq!(frame(&mut app), Some(1), "one large notch");
    turn_wheel(&mut app, MouseScrollUnit::Line, -1.0);
    assert_eq!(frame(&mut app), Some(2), "the next frame");
    turn_wheel(&mut app, MouseScrollUnit::Line, -1.0);
    turn_wheel(&mut app, MouseScrollUnit::Line, 1.0);
    turn_wheel(&mut app, MouseScrollUnit::Line, 1.0);
    assert_eq!(frame(&mut app), Some(3), "only the frame's first notch");
}

#[test]
fn a_trackpad_gesture_selects_one_slot_per_interval() {
    let mut app = wheel_app(true);
    for _ in 0..5 {
        turn_wheel(&mut app, MouseScrollUnit::Pixel, -4.0);
    }
    assert_eq!(frame(&mut app), Some(1));
    let almost = PRECISE_WHEEL_INTERVAL - Duration::from_millis(1);
    advance(&mut app, almost);
    turn_wheel(&mut app, MouseScrollUnit::Pixel, -40.0);
    assert_eq!(frame(&mut app), Some(1), "inside the interval");
    advance(&mut app, PRECISE_WHEEL_INTERVAL - almost);
    turn_wheel(&mut app, MouseScrollUnit::Pixel, -0.5);
    assert_eq!(frame(&mut app), Some(2), "after the interval");
}

/// The clock never moves here, so an interval started by the ignored motion would hold the next
/// frame back.
#[test]
fn motion_ignored_while_the_wheel_is_off_does_not_start_the_interval() {
    let mut app = wheel_app(false);
    turn_wheel(&mut app, MouseScrollUnit::Pixel, -4.0);
    assert_eq!(frame(&mut app), Some(0), "the wheel is off");
    app.insert_resource(wheel_settings(true));
    turn_wheel(&mut app, MouseScrollUnit::Pixel, -4.0);
    assert_eq!(frame(&mut app), Some(1), "the wheel is on");
}

/// Precise motion dropped behind a notch in the same frame must not hold the next frame back.
#[test]
fn precise_motion_dropped_after_a_notch_does_not_start_the_interval() {
    let mut app = wheel_app(true);
    turn_wheel(&mut app, MouseScrollUnit::Line, -1.0);
    turn_wheel(&mut app, MouseScrollUnit::Pixel, -4.0);
    assert_eq!(frame(&mut app), Some(1), "only the notch");
    turn_wheel(&mut app, MouseScrollUnit::Pixel, -4.0);
    assert_eq!(frame(&mut app), Some(2), "the next frame");
}

/// Touch frames publish no ordered events, so the wheel reaches selection only through the
/// unordered path; collecting the same motion first must not use up its step.
#[test]
fn collected_but_unpublished_motion_still_steps_once() {
    let mut app = wheel_app(true);
    app.insert_resource(client_state::EffectiveGameplayInputMode(InputMode::Touch))
        .init_resource::<SemanticInputSnapshot>()
        .init_resource::<ScreenFocus>()
        .insert_resource(AccumulatedMouseScroll {
            delta: Vec2::new(0.0, -4.0),
            unit: MouseScrollUnit::Pixel,
        })
        .add_systems(Update, queue_hotbar_selection.after(collect_raw_input));
    turn_wheel(&mut app, MouseScrollUnit::Pixel, -4.0);
    app.update();
    assert_eq!(selected_slot(&app), Some(1));
}

/// The opt-out covers the wheel only: digits and a key bound to the next slot still select.
#[test]
fn opting_out_silences_only_the_wheel() {
    let mut app = wheel_app(false);
    let defaults = ControlSettings::default();
    let mut bindings = defaults.bindings().to_vec();
    bindings.push(ActionBinding {
        action: Action::HotbarNext,
        context: InputContext::Gameplay,
        chord: InputChord {
            control: PhysicalControl::KeyboardUsage(keyboard_usage(KeyCode::Equal).unwrap()),
            modifiers: ModifierChord::default(),
        },
    });
    let settings = ControlSettings::new(
        bindings,
        semantic_input::DEFAULT_LOOK_SENSITIVITY,
        1.0,
        1.0,
        false,
        false,
        0.15,
        0.15,
    )
    .unwrap();
    app.world_mut()
        .resource_mut::<TestRouter>()
        .0
        .replace_bindings(settings)
        .unwrap();
    // Replacing bindings releases held input for one frame.
    frame(&mut app);

    turn_wheel(&mut app, MouseScrollUnit::Line, -1.0);
    turn_wheel(&mut app, MouseScrollUnit::Pixel, -16.0);
    assert_eq!(frame(&mut app), Some(0), "the wheel is off");
    tap_key(&mut app, KeyCode::Digit2);
    assert_eq!(frame(&mut app), Some(1), "digit");
    tap_key(&mut app, KeyCode::Equal);
    assert_eq!(frame(&mut app), Some(2), "bound next slot");
}
