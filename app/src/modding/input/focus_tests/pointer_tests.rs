//! Presses act where they landed, not where the cursor ended the frame.

use super::*;
use bevy::window::{CursorLeft, RawCursorMoved};

/// Presses with the cursor at `from`, then moves it to `to` before the same frame runs. Returns
/// the owner of the fresh press and the ids of the control events the panel's mod receives.
fn press_then_move(from: Vec2, to: Vec2) -> (Option<PanelUiOwner>, Vec<String>) {
    let (mut app, window) = button_app();
    drag(&mut app, window, from, to, None);
    let runtime = app.world().resource::<ModRuntime>();
    let events = &runtime.controls.events;
    (
        app.world().resource::<FreshPress>().0,
        events.iter().map(|event| event.id.clone()).collect(),
    )
}

/// An open panel with one button.
fn button_app() -> (App, Entity) {
    let (mut app, window) = personal_panel_app_with_fixture(&fixture_with_panel(
        r#"{"controls":[{"kind":"button","id":"copy","label":"Copy"}]}"#,
    ));
    app.add_message::<WindowEvent>()
        .init_resource::<FreshPress>();
    (app, window)
}

/// A press beside the button that slides onto it must not count as pressing it, and a press on
/// the button counts even when the cursor has already left.
#[test]
fn a_press_counts_where_it_landed_when_the_cursor_moves_in_the_same_frame() {
    let (app, _) = button_app();
    let presentation = app.world().resource::<UiPresentationResource>();
    let frame = presentation
        .mod_ui()
        .mod_panel_state()
        .and_then(|state| state.frame)
        .expect("panel rendered");
    let hit = frame
        .hits
        .iter()
        .find(|hit| hit.pressed.as_deref() == Some("mod.control:0"))
        .expect("the button has a rendered action");
    let button = Vec2::new(
        (hit.rect.x + hit.rect.w * 0.5) as f32 * frame.scale + frame.origin[0],
        (hit.rect.y + hit.rect.h * 0.5) as f32 * frame.scale + frame.origin[1],
    );
    let beside = Vec2::new(1., 1.);

    assert_eq!(press_then_move(beside, button), (None, vec![]));
    let pressed = (Some(PanelUiOwner::Environment(0)), vec!["copy".to_owned()]);
    assert_eq!(press_then_move(button, beside), pressed);
    assert_eq!(press_then_move(button, button), pressed);
}

/// Delivers all pointer events in one update, optionally including the release.
fn drag(app: &mut App, window: Entity, from: Vec2, to: Vec2, release: Option<Vec2>) {
    let place = |app: &mut App, at| {
        let mut state = app.world_mut().get_mut::<Window>(window).unwrap();
        state.set_cursor_position(Some(at));
    };
    place(app, from);
    app.update();
    let click = MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        window,
    };
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.world_mut().write_message(click);
    app.world_mut()
        .write_message(WindowEvent::MouseButtonInput(click));
    let movement = |app: &mut App, at: Vec2| {
        app.world_mut()
            .write_message(WindowEvent::CursorMoved(RawCursorMoved {
                window,
                physical_position: at.as_dvec2(),
            }));
    };
    if let Some(at) = release {
        if at != from {
            movement(app, at);
        }
        let up = MouseButtonInput {
            state: ButtonState::Released,
            ..click
        };
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        app.world_mut().write_message(up);
        app.world_mut()
            .write_message(WindowEvent::MouseButtonInput(up));
    }
    if release != Some(to) {
        movement(app, to);
    }
    place(app, to);
    app.update();
}

#[test]
fn a_slider_receives_the_final_drag_position_before_a_same_frame_release() {
    check_slider(0.75, 75.);
}

#[test]
fn movement_after_release_only_updates_hover() {
    check_slider(0.25, 25.);
    check_slider(0.50, 50.);
}

fn check_slider(release: f64, expected: f32) {
    let (mut app, window, [from, end, to]) = slider(release);
    drag(&mut app, window, from, to, Some(end));
    assert_slider_released(&mut app, from, expected);
}

#[test]
fn a_release_outside_ends_the_drag_before_same_frame_reentry() {
    release_outside(false);
}

#[test]
fn a_release_after_an_earlier_exit_uses_the_last_point_inside() {
    release_outside(true);
}

fn release_outside(leave_earlier: bool) {
    let (mut app, window, [from, last_inside, to]) = slider(0.5);
    drag(&mut app, window, from, from, None);
    let movement = |at: Vec2| {
        WindowEvent::CursorMoved(RawCursorMoved {
            window,
            physical_position: at.as_dvec2(),
        })
    };
    app.world_mut().write_message(movement(last_inside));
    app.world_mut()
        .write_message(WindowEvent::CursorLeft(CursorLeft { window }));
    if leave_earlier {
        app.world_mut()
            .get_mut::<Window>(window)
            .unwrap()
            .set_cursor_position(None);
        app.update();
    }
    let up = MouseButtonInput {
        button: MouseButton::Left,
        window,
        state: ButtonState::Released,
    };
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .release(MouseButton::Left);
    app.world_mut().write_message(up);
    app.world_mut()
        .write_message(WindowEvent::MouseButtonInput(up));
    app.world_mut().write_message(movement(to));
    app.world_mut()
        .get_mut::<Window>(window)
        .unwrap()
        .set_cursor_position(Some(to));
    app.update();
    assert_slider_released(&mut app, from, 50.);
}

fn slider(release: f64) -> (App, Entity, [Vec2; 3]) {
    let (mut app, window) = personal_panel_app(false);
    app.add_message::<WindowEvent>()
        .init_resource::<FreshPress>();
    let frame = app
        .world()
        .resource::<UiPresentationResource>()
        .mod_ui()
        .mod_panel_state()
        .unwrap()
        .frame
        .unwrap();
    let hit = frame
        .hits
        .iter()
        .find(|hit| hit.pressed.as_deref() == Some("mod.control:0"))
        .unwrap();
    let at = |fraction: f64| {
        Vec2::new(
            (hit.rect.x + hit.rect.w * fraction) as f32 * frame.scale + frame.origin[0],
            (hit.rect.y + hit.rect.h * 0.5) as f32 * frame.scale + frame.origin[1],
        )
    };
    let points = [at(0.25), at(release), at(0.75)];
    (app, window, points)
}

fn assert_slider_released(app: &mut App, from: Vec2, expected: f32) {
    let events = &app.world().resource::<ModRuntime>().controls.events;
    assert_eq!(
        events.last().map(|event| (event.id.as_str(), event.value)),
        Some(("strength", expected))
    );
    let mut presentation = app.world_mut().resource_mut::<UiPresentationResource>();
    let events = presentation
        .mod_ui_mut()
        .update_mod_panel_pointer(from.to_array(), false, false);
    assert!(events.unwrap_or_default().is_empty());
}
