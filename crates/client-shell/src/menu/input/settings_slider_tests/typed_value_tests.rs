//! Pointer and key input around a value typed into a slider's readout.

use super::*;
use launcher::menu::settings_options::layout::VideoTab;

const FRAME_RATE: SettingId = SettingId::MaxFramerate;

/// Video's Performance tab with a cap of 100, which sits two thirds of the way from the stop at 60
/// to the one at 120.
fn performance_fixture() -> (App, Entity) {
    let (mut app, window, ..) = accessibility_fixture();
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.activate(MenuAction::SettingsSection(
            launcher::menu::settings_sections::SettingSection::Video
                .definition()
                .index,
        ));
        menu.activate(MenuAction::SettingsTab(VideoTab::Performance));
        menu.set_named_option(FRAME_RATE, 100);
    }
    build(&mut app);
    app.update();
    (app, window)
}

fn value(app: &App, id: SettingId) -> i32 {
    app.world()
        .resource::<MenuRuntime>()
        .preferences
        .settings_options
        .value(id)
}

fn frame_rate(app: &App) -> i32 {
    value(app, FRAME_RATE)
}

/// The middle of the frame-rate rail's stop at `cap`.
fn stop(app: &App, cap: i32) -> Vec2 {
    stop_on(app, FRAME_RATE, cap)
}

/// The middle of the stop at `value` on the rail of `id`.
fn stop_on(app: &App, id: SettingId, value: i32) -> Vec2 {
    let bounds = app
        .world()
        .resource::<UiPresentationResource>()
        .menu_action_bounds(MenuAction::SettingsOption(id.index() as u16, value))
        .expect("the slider is on screen");
    Vec2::new(
        (bounds.min().x() + bounds.max().x()) * 0.5,
        (bounds.min().y() + bounds.max().y()) * 0.5,
    )
}

/// The thumb at 100, over the part of the rail that selects 120.
fn thumb(app: &App) -> Vec2 {
    let at = stop(app, 60).lerp(stop(app, 120), 2.0 / 3.0);
    let point = UiPoint::new(at.x, at.y).unwrap();
    let presentation = app.world().resource::<UiPresentationResource>();
    let row = FRAME_RATE.index() as u16;
    assert_eq!(
        presentation.settings_slider_thumb_hit_test(point),
        Some(row)
    );
    assert_eq!(
        presentation.settings_slider_drag_action(row, point),
        Some(MenuAction::SettingsOption(row, 120))
    );
    at
}

/// Opens the readout and types 75 into it.
fn type_a_cap(app: &mut App) {
    let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
    menu.activate(MenuAction::SettingsValue(FRAME_RATE));
    menu.edit_text("75");
}

/// A point of the row's help text, which takes no presses.
fn empty(app: &App) -> Vec2 {
    let mut at = stop(app, 144);
    let presentation = app.world().resource::<UiPresentationResource>();
    while presentation
        .hit_test_menu(UiPoint::new(at.x, at.y).unwrap())
        .is_some()
    {
        at.y -= 2.0;
        assert!(at.y > 0.0, "the row has empty space above its rail");
    }
    at.y -= 2.0;
    at
}

/// Holding the thumb of a typed value once moved it to the nearest stop.
#[test]
fn pressing_a_typed_values_thumb_keeps_it_until_it_moves_to_another_stop() {
    let (mut app, window) = performance_fixture();
    let at = thumb(&app);
    mouse(&mut app, window, at, Some(ButtonState::Pressed));
    assert!(app.world().resource::<MenuRuntime>().settings_slider_held());
    for nudge in [0.0, 1.0, -1.0] {
        mouse(&mut app, window, at + Vec2::X * nudge, None);
        assert_eq!(frame_rate(&app), 100);
    }
    mouse(&mut app, window, at, Some(ButtonState::Released));
    assert_eq!(frame_rate(&app), 100, "a click leaves it");

    mouse(&mut app, window, at, Some(ButtonState::Pressed));
    let far = stop(&app, 240);
    mouse(&mut app, window, far, None);
    assert_eq!(frame_rate(&app), 240);
    mouse(&mut app, window, at, None);
    assert_eq!(frame_rate(&app), 120, "a drag back selects the stop");
    mouse(&mut app, window, at, Some(ButtonState::Released));
    assert_eq!(frame_rate(&app), 120);
}

#[test]
fn tapping_a_typed_values_thumb_keeps_it_and_dragging_changes_it() {
    let (mut app, window) = performance_fixture();
    let at = thumb(&app);
    touch(&mut app, window, at, TouchPhase::Started);
    app.update();
    assert_eq!(frame_rate(&app), 100);
    touch(&mut app, window, at, TouchPhase::Ended);
    assert_eq!(frame_rate(&app), 100);
    let far = stop(&app, 240);
    touch(&mut app, window, at, TouchPhase::Started);
    touch(&mut app, window, far, TouchPhase::Moved);
    touch(&mut app, window, far, TouchPhase::Ended);
    assert_eq!(frame_rate(&app), 240);
}

/// Grabbing a second slider once moved a typed value that another pointer still held.
#[test]
fn a_held_typed_value_stays_while_another_pointer_drags_a_second_slider() {
    const DISTANCE: SettingId = SettingId::RenderDistance;
    for finger_first in [false, true] {
        let (mut app, window) = performance_fixture();
        // The window's default scale leaves no room for both sliders.
        app.world_mut()
            .resource_mut::<UiPresentationResource>()
            .set_gui_scale_preference(Some(2));
        build(&mut app);
        let held = thumb(&app);
        let distance = value(&app, DISTANCE);
        let second = stop_on(&app, DISTANCE, distance);
        let far = stop_on(&app, DISTANCE, DISTANCE.definition().max);
        if finger_first {
            touch(&mut app, window, held, TouchPhase::Started);
            mouse(&mut app, window, second, Some(ButtonState::Pressed));
        } else {
            mouse(&mut app, window, held, Some(ButtonState::Pressed));
            touch(&mut app, window, second, TouchPhase::Started);
        }
        app.update();
        assert_eq!(frame_rate(&app), 100, "finger first: {finger_first}");
        assert_eq!(value(&app, DISTANCE), distance);
        if finger_first {
            mouse(&mut app, window, far, None);
        } else {
            touch(&mut app, window, far, TouchPhase::Moved);
        }
        assert_ne!(value(&app, DISTANCE), distance, "the second one moves");
        assert_eq!(frame_rate(&app), 100, "finger first: {finger_first}");
    }
}

#[test]
fn clicking_the_rail_elsewhere_still_selects_that_stop() {
    let (mut app, window) = performance_fixture();
    let far = stop(&app, 240);
    mouse(&mut app, window, far, Some(ButtonState::Pressed));
    mouse(&mut app, window, far, Some(ButtonState::Released));
    assert_eq!(frame_rate(&app), 240);
}

#[test]
fn clicking_or_tapping_empty_space_applies_the_typed_number() {
    for tap in [false, true] {
        let (mut app, window) = performance_fixture();
        let at = empty(&app);
        type_a_cap(&mut app);
        assert_eq!(frame_rate(&app), 100);
        if tap {
            touch(&mut app, window, at, TouchPhase::Started);
            touch(&mut app, window, at, TouchPhase::Ended);
        } else {
            mouse(&mut app, window, at, Some(ButtonState::Pressed));
            mouse(&mut app, window, at, Some(ButtonState::Released));
        }
        assert_eq!(app.world().resource::<MenuRuntime>().text.field, None);
        assert_eq!(frame_rate(&app), 75, "tap: {tap}");
    }
}

/// The popup takes the keyboard, and once dropped the number being typed.
#[test]
fn a_join_request_applies_the_typed_number() {
    let (mut app, _) = performance_fixture();
    type_a_cap(&mut app);
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.push_join_request(1, "Friend".into(), std::time::Duration::ZERO);
        assert!(menu.join_request_prompted());
    }
    app.update();
    assert_eq!(app.world().resource::<MenuRuntime>().text.field, None);
    assert_eq!(frame_rate(&app), 75);
}

/// A digit bound to Menu Cancel types into a focused slider instead of leaving Settings.
#[test]
fn a_digit_bound_to_menu_cancel_still_types_a_value() {
    use launcher::menu::settings_options::BindingId;
    let (mut app, window) = performance_fixture();
    let five = semantic_input::PhysicalControl::KeyboardUsage(0x22);
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        let row = BindingId::MenuCancel.row(false).unwrap();
        assert!(std::sync::Arc::make_mut(&mut menu.preferences.settings_options).remap(row, five));
        menu.focus_pointer(MenuAction::SettingsValue(FRAME_RATE));
        assert_eq!(
            menu.view().focused_action,
            Some(MenuAction::SettingsValue(FRAME_RATE))
        );
    }
    app.world_mut().write_message(KeyboardInput {
        key_code: KeyCode::Digit5,
        logical_key: Key::Character("5".into()),
        state: ButtonState::Pressed,
        text: Some("5".into()),
        repeat: false,
        window,
    });
    app.update();
    let menu = app.world().resource::<MenuRuntime>();
    assert_eq!(menu.screen(), MenuScreen::Settings);
    assert_eq!(menu.view().setting_value, "5");
}
