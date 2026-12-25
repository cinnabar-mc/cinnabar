//! Frames without input under a menu or an open server form leave the UI runtime unchanged.

use super::*;
use crate::ui_runtime::{drive_command_block, drive_sign_editor};
use bevy::input::mouse::MouseButtonInput;
use client_ui::test_support::{mini_engine_presentation, pack_harness};

/// The screen drivers a menu or form keeps running, in production order. An open form is drawn
/// once, with the pointer over its first button.
fn idle_app(
    player: client_state::PlayerRuntime,
    runtime: UiRuntime,
    menu_visible: bool,
) -> (App, Entity) {
    let mut presentation = mini_engine_presentation();
    let cursor = runtime.server_forms().active().map(|form| {
        presentation
            .build(
                &player,
                &runtime,
                0,
                [1280, 720],
                ui::DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
        let frame = presentation.form_engine_frame(form.identity).unwrap();
        let hit = frame
            .hits
            .iter()
            .find(|hit| hit.collection_index == Some(0))
            .unwrap();
        Vec2::new(
            frame.origin[0] + (hit.rect.x + hit.rect.w / 2.0) as f32 * frame.scale,
            frame.origin[1] + (hit.rect.y + hit.rect.h / 2.0) as f32 * frame.scale,
        )
    });
    let mut menu = MenuRuntime::new(true, 2, "Test".into());
    menu.set_visible(menu_visible);
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseWheel>()
        .add_message::<MouseButtonInput>()
        .init_resource::<Time<Real>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<session_world::ClientWorld>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player)
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .insert_resource(menu)
        .add_systems(
            Update,
            (
                drive_sign_editor,
                drive_command_block,
                drive_server_form_input,
            )
                .chain(),
        );
    let mut window = Window {
        focused: true,
        ..Default::default()
    };
    window.resolution.set_physical_resolution(1280, 720);
    window.set_cursor_position(cursor);
    let entity = app
        .world_mut()
        .spawn((window, CursorOptions::default(), PrimaryWindow))
        .id();
    (app, entity)
}

/// Runs one frame at an advancing time: whether it marked the UI runtime changed.
fn changes(app: &mut App) -> bool {
    let changed = |app: &App| {
        let runtime = app.world().resource_ref::<UiRuntimeResource>();
        runtime.last_changed()
    };
    let before = changed(app);
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(std::time::Duration::from_millis(16));
    app.update();
    changed(app) != before
}

/// Checks that several frames in a row leave the UI runtime unchanged.
fn assert_idle(app: &mut App, state: &str) {
    for frame in 0..4 {
        assert!(!changes(app), "{state}, frame {frame}");
    }
}

/// An open menu marks the runtime only on the frame it answers a form busy.
#[test]
fn a_visible_menu_marks_the_runtime_only_to_refuse_a_form() {
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let (mut app, _) = idle_app(player.clone(), UiRuntime::new(1), true);
    assert_idle(&mut app, "a menu over no form");

    let runtime = pack_harness::action_form(&mut player, "Menu", &["A"]);
    let (mut app, _) = idle_app(player, runtime, true);
    assert!(changes(&mut app), "the form is answered busy");
    let forms = app.world().resource::<UiRuntimeResource>().server_forms();
    assert!(forms.active().is_none());
    assert_eq!(forms.queued_busy_count(), 1);
    assert_idle(&mut app, "a menu after refusing a form");
}

/// An open form marks the runtime when input reaches it, never while the pointer rests or the
/// window is unfocused.
#[test]
fn an_open_form_marks_the_runtime_only_for_input() {
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let runtime = pack_harness::action_form(&mut player, "Menu", &["A", "B"]);
    let (mut app, window) = idle_app(player, runtime, false);
    assert!(changes(&mut app), "the pointer reaches a button");
    assert_idle(&mut app, "a resting pointer");

    let focus = |app: &mut App, focused| {
        app.world_mut().get_mut::<Window>(window).unwrap().focused = focused;
    };
    focus(&mut app, false);
    assert!(changes(&mut app), "losing focus drops the hover");
    assert_idle(&mut app, "an unfocused window");
    focus(&mut app, true);
    assert!(changes(&mut app), "the pointer hovers again");
    assert_idle(&mut app, "a refocused window");

    app.world_mut().write_message(MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        window,
    });
    assert!(changes(&mut app), "a press");
    let runtime = app.world().resource::<UiRuntimeResource>();
    assert!(runtime.server_forms().engine().view.pressed.is_some());
}
