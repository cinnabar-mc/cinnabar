//! Touches on a data-driven form, which reach it through the emulated pointer.

use super::*;
use bevy::input::touch::{TouchInput, TouchPhase};
use oreui::data_driven_screen::FormHit;

/// Delivers one finger's gesture as a single batch through the emulated pointer.
fn touch_form(app: &mut App, window: Entity, path: &[(TouchPhase, Vec2)]) {
    for &(phase, position) in path {
        app.world_mut().write_message(TouchInput {
            phase,
            position,
            window,
            force: None,
            id: 1,
        });
    }
    for _ in path {
        app.update();
    }
}

/// [`data_driven_app`] with touches driving the pointer, painted `height` px tall.
fn touch_form_app(height: u32) -> (App, Entity) {
    use crate::ui_runtime::touch_pointer::{UiTouchStarts, UiTouchStep, emulate_ui_pointer};
    let (mut app, window) = data_driven_app();
    app.add_message::<TouchInput>()
        .add_message::<bevy::input::mouse::MouseButtonInput>()
        .init_resource::<UiTouchStarts>()
        .init_resource::<UiTouchStep>()
        .add_systems(bevy::prelude::PreUpdate, emulate_ui_pointer);
    app.update();
    paint_form(&mut app, height);
    (app, window)
}

fn paint_form(app: &mut App, height: u32) {
    app.world_mut()
        .resource_scope(|world, mut presentation: Mut<UiPresentationResource>| {
            presentation
                .build(
                    &player_state::PlayerState::new(1),
                    world.resource::<UiRuntimeResource>(),
                    0,
                    [1280, height],
                    ui::DpiScale::new(1.0).unwrap(),
                )
                .unwrap();
        });
}

/// Where each of the form's first items drew.
fn form_targets(app: &App) -> Vec<Option<ui::UiRect>> {
    let presentation = app.world().resource::<UiPresentationResource>();
    (0..10)
        .map(|key| presentation.data_driven_target(FormHit::Item(key)))
        .collect()
}

#[test]
fn only_a_completed_tap_edits_a_data_driven_text_field() {
    use TouchPhase::{Canceled, Ended, Moved, Started};
    let editing = |app: &App| {
        app.world()
            .resource::<UiRuntimeResource>()
            .data_driven_focus_items()
            .editing
    };
    let (mut app, window) = touch_form_app(720);
    // Layout entry 6 is the fixture's text field.
    let field = form_targets(&app)[6].unwrap();
    let inside = Vec2::new(
        (field.min().x() + field.max().x()) * 0.5,
        (field.min().y() + field.max().y()) * 0.5,
    );
    let away = inside + Vec2::X * (ui::TOUCH_DRAG_DISTANCE + 1.0);
    touch_form(&mut app, window, &[(Started, inside)]);
    // A mouse moving over the form does not turn the resting finger's tap into a drag.
    app.world_mut()
        .get_mut::<Window>(window)
        .unwrap()
        .set_cursor_position(Some(away));
    app.update();
    touch_form(&mut app, window, &[(Ended, inside)]);
    assert_eq!(editing(&app), Some(6));
    touch_form(
        &mut app,
        window,
        &[(Started, Vec2::ONE), (Ended, Vec2::ONE)],
    );
    for (path, expected) in [
        (vec![(Started, inside)], None),
        (vec![(Canceled, inside)], None),
        (
            vec![
                (Started, inside),
                (Moved, away),
                (Moved, inside),
                (Ended, inside),
            ],
            None,
        ),
        (vec![(Started, inside), (Ended, inside)], Some(6)),
        (vec![(Started, Vec2::ONE), (Ended, Vec2::ONE)], None),
    ] {
        touch_form(&mut app, window, &path);
        assert_eq!(editing(&app), expected, "{path:?}");
    }
}

#[test]
fn dragging_a_finger_scrolls_a_clipped_data_driven_form() {
    use TouchPhase::{Ended, Moved, Started};
    const HEIGHT: u32 = 300;
    let (mut app, window) = touch_form_app(HEIGHT);
    let before = form_targets(&app);
    let from = Vec2::new(640.0, 200.0);
    let to = from - Vec2::Y * 60.0;
    touch_form(
        &mut app,
        window,
        &[(Started, from), (Moved, to), (Ended, to)],
    );
    paint_form(&mut app, HEIGHT);
    assert_ne!(form_targets(&app), before);
}

#[test]
fn a_key_types_into_the_field_a_finger_tapped_before_it() {
    use oreui::data_driven_screen::FormItem;
    for tap_first in [false, true] {
        let (mut app, window) = touch_form_app(720);
        let field = form_targets(&app)[6].unwrap();
        let inside = Vec2::new(
            (field.min().x() + field.max().x()) * 0.5,
            (field.min().y() + field.max().y()) * 0.5,
        );
        touch_form(&mut app, window, &[(TouchPhase::Started, inside)]);
        let lift = TouchInput {
            phase: TouchPhase::Ended,
            position: inside,
            window,
            force: None,
            id: 1,
        };
        let mut events = [
            window_key(window, KeyCode::KeyX, Some("x")),
            WindowEvent::TouchInput(lift),
        ];
        if tap_first {
            events.reverse();
        }
        app.world_mut().write_message(lift);
        for event in events {
            app.world_mut().write_message(event);
        }
        app.update();
        let form = app
            .world()
            .resource::<UiRuntimeResource>()
            .data_driven_form()
            .unwrap();
        let typed = form.items.iter().any(
            |entry| matches!(&entry.item, FormItem::TextField { text, .. } if text.ends_with('x')),
        );
        assert_eq!(typed, tap_first);
    }
}
