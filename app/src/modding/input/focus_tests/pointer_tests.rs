//! Presses act where they landed, not where the cursor ended the frame.

use super::*;
use bevy::window::RawCursorMoved;

/// Presses with the cursor at `from`, then moves it to `to` before the same frame runs. Returns
/// the owner of the fresh press and the ids of the control events the panel's mod receives.
fn press_then_move(from: Vec2, to: Vec2) -> (Option<PanelUiOwner>, Vec<String>) {
    let (mut app, window) = button_app();
    let place = |app: &mut App, at| {
        let mut state = app.world_mut().get_mut::<Window>(window).unwrap();
        state.set_cursor_position(Some(at));
    };
    place(&mut app, from);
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
    app.world_mut()
        .write_message(WindowEvent::CursorMoved(RawCursorMoved {
            window,
            physical_position: to.as_dvec2(),
        }));
    place(&mut app, to);
    app.update();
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
