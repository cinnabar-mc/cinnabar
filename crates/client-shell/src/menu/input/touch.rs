//! Single-finger menu gestures defer control activation until a completed tap.

use super::mode::MenuInputMode;
use super::*;
use bevy::input::touch::TouchInput;

/// How long a finger rests on an OreUI control before its press sounds.
const OREUI_TOUCH_SOUND_DELAY_SECONDS: f64 = 0.15;

/// When a captured finger's press sounds: once it has rested for vanilla's delay on an OreUI
/// control, or else as a tap completes. Swiping off the control beforehand keeps it silent.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TouchPressSound {
    started: f64,
    played: bool,
}

impl TouchPressSound {
    fn begin(now: f64) -> Self {
        Self {
            started: now,
            played: false,
        }
    }

    /// Whether the resting finger's sound is due at `now`; reports that only once.
    fn rested(&mut self, now: f64) -> bool {
        let due = !self.played && now - self.started >= OREUI_TOUCH_SOUND_DELAY_SECONDS;
        self.played |= due;
        due
    }

    /// Whether a completed tap still owes its sound; reports that only once.
    fn tapped(&mut self) -> bool {
        !std::mem::replace(&mut self.played, true)
    }
}

/// Applies one captured finger while preserving slider ownership and cancelling swiped taps.
#[allow(clippy::too_many_arguments)]
pub(super) fn drive(
    menu: &mut MenuRuntime,
    presentation: &UiPresentationRuntime,
    touches: &Touches,
    touch_events: &[TouchInput],
    capture: &mut GuiScaleDrag,
    native_settings: bool,
    server_list_owns_pointer: bool,
    scrolled: Option<u64>,
    now: f64,
) -> Option<(UiPoint, MenuField)> {
    // A tap outside dismisses the iOS keyboard, and applies a readout's number everywhere.
    let ends_outside = menu.text.field.is_some_and(|field| {
        cfg!(target_os = "ios") || matches!(field, MenuField::SettingValue(_))
    });
    if let Some(id) = capture.menu_touch
        && ends_outside
        && released_outside_field(
            &mut capture.outside_field_tap,
            touches,
            touch_events,
            id,
            menu.text.field_activation,
            !server_list_owns_pointer && capture.preview_touch != Some(id) && scrolled != Some(id),
            |p| {
                UiPoint::new(p.x, p.y).ok().is_some_and(|point| {
                    presentation
                        .hit_test_menu(point)
                        .and_then(|action| action.text_field())
                        .is_none()
                })
            },
        )
    {
        menu.leave_field();
    }
    let mut caret_press = None;
    let press = |menu: &mut MenuRuntime, action, sound: bool| {
        let action = if native_settings {
            menu.live_settings_action(action)
        } else {
            action
        };
        if sound {
            presentation.play_menu_press_sound(action);
        }
        menu.activate_from_input(action);
    };
    if touches.any_just_pressed() {
        menu.nav.touch_available = true;
        menu.nav.input_mode = MenuInputMode::Touch;
    }
    let owner = capture.menu_touch;
    for touch in touches
        .iter_just_pressed()
        .filter(|touch| owner == Some(touch.id()))
    {
        if server_list_owns_pointer
            || capture.preview_touch == Some(touch.id())
            || scrolled == Some(touch.id())
        {
            continue;
        }
        let position = touch.position();
        let Ok(position) = UiPoint::new(position.x, position.y) else {
            continue;
        };
        let thumb = native_settings
            .then(|| presentation.settings_slider_thumb_hit_test(position))
            .flatten();
        if let Some(action) = thumb
            .map(|row| settings_pointer::slider_thumb_action(menu, row))
            .or_else(|| presentation.hit_test_menu(position))
        {
            menu.nav.input_mode = MenuInputMode::Touch;
            {
                if matches!(action, launcher::menu::MenuAction::SettingsScale(_)) {
                    // A finger takes over from the mouse. Off-thumb presses stay pending taps.
                    capture.finish_gui_scale_drag(menu);
                    if !native_settings || thumb.is_some() {
                        capture.gui_scale_track = presentation.gui_scale_slider_track();
                    }
                }
                if is_captured_slider(presentation, action, position, capture.gui_scale_track) {
                    focus_touch(menu, presentation, action, position, native_settings);
                }
                menu.nav.pressed = Some(action);
                if let launcher::menu::MenuAction::SettingsOption(index, _) = action
                    && launcher::menu::settings_options::SETTINGS_OPTIONS
                        .get(usize::from(index))
                        .is_some_and(|option| {
                            matches!(
                                option.kind,
                                launcher::menu::settings_options::SettingKind::Slider
                            )
                        })
                    && (!native_settings || thumb == Some(index))
                {
                    let rest =
                        settings_pointer::grab_slider(menu, presentation, index, Some(position));
                    capture.touch_slider = Some((touch.id(), index, rest));
                    capture.touch_press = None;
                } else {
                    capture.touch_press = Some((touch.id(), action, position));
                    capture.touch_press_sound = TouchPressSound::begin(now);
                }
            }
        }
    }
    if let Some((id, index, rest)) = capture.touch_slider {
        if let Some(touch) = touches.get_pressed(id).or_else(|| touches.get_released(id)) {
            let position = touch.position();
            if let Ok(point) = UiPoint::new(position.x, position.y)
                && let Some(action) = presentation.settings_slider_drag_action(index, point)
            {
                menu.nav.input_mode = MenuInputMode::Touch;
                let rest = settings_pointer::drag_slider(menu, rest, action);
                capture.touch_slider = Some((id, index, rest));
                menu.preferences.settings.slider_pointer = presentation
                    .settings_slider_drag_fraction(index, point)
                    .map(|fraction| launcher::menu::view::SettingsSliderPointer {
                        option: index,
                        fraction,
                        mouse_input: false,
                        captured_track: None,
                    });
                menu.nav.pressed = Some(action);
            }
        }
        if touches.get_pressed(id).is_none() {
            capture.touch_slider = None;
            menu.preferences.settings.slider_pointer = None;
        }
    }
    if let Some((id, action, start)) = capture.touch_press
        && let Some(touch) = touches.get_pressed(id).or_else(|| touches.get_released(id))
        && let Ok(point) = UiPoint::new(touch.position().x, touch.position().y)
        && !is_captured_slider(presentation, action, point, capture.gui_scale_track)
        && (point.x() - start.x()).hypot(point.y() - start.y()) > ui::TOUCH_DRAG_DISTANCE
    {
        capture.touch_press = None;
        menu.nav.pressed = None;
    }
    if let Some((id, mut action, start)) = capture.touch_press {
        let hit = |point| {
            use launcher::menu::{MenuAction, settings_options::SettingKind};
            let hovered = presentation.hit_test_menu(point)?;
            if let MenuAction::SettingsFavorite(id) = hovered
                && match action {
                    MenuAction::SettingsOption(index, _) => {
                        id.index() == usize::from(index)
                            && matches!(id.definition().kind, SettingKind::Toggle)
                    }
                    MenuAction::SettingsFullscreen(_) => id == SettingId::FullScreen,
                    _ => false,
                }
                && presentation.hit_test_menu(start) == Some(hovered)
            {
                return Some(action);
            }
            Some(hovered)
        };
        if let Some(touch) = touches.get_released(id) {
            let position = touch.position();
            let hovered = UiPoint::new(position.x, position.y).ok().and_then(hit);
            if !UiPoint::new(position.x, position.y)
                .ok()
                .is_some_and(|point| {
                    slider_drag(
                        menu,
                        presentation,
                        &mut action,
                        capture.gui_scale_track,
                        point,
                        true,
                    )
                })
                && let Some(action) = native_release_action(action, hovered)
            {
                if let Ok(point) = UiPoint::new(position.x, position.y) {
                    focus_touch(menu, presentation, action, point, native_settings);
                }
                press(menu, action, capture.touch_press_sound.tapped());
                caret_press = UiPoint::new(position.x, position.y)
                    .ok()
                    .zip(action.text_field());
            }
            capture.touch_press = None;
        } else if let Some(touch) = touches.get_pressed(id) {
            if presentation.menu_sounds_follow_oreui() && capture.touch_press_sound.rested(now) {
                presentation.play_menu_press_sound(action);
            }
            let position = touch.position();
            let hovered = UiPoint::new(position.x, position.y).ok().and_then(hit);
            let slider_dragged = UiPoint::new(position.x, position.y)
                .ok()
                .is_some_and(|point| {
                    slider_drag(
                        menu,
                        presentation,
                        &mut action,
                        capture.gui_scale_track,
                        point,
                        false,
                    )
                });
            if slider_dragged {
                capture.touch_press = Some((id, action, start));
            } else if native_release_action(action, hovered).is_some() {
                menu.nav.pressed = Some(action);
            }
        } else {
            capture.touch_press = None;
        }
    }
    if capture
        .menu_touch
        .is_some_and(|id| touches.get_pressed(id).is_none())
    {
        capture.menu_touch = None;
    }
    caret_press
}

/// Only a completed tap outside the same focused field dismisses its keyboard.
fn released_outside_field(
    pending: &mut Option<(u64, u64)>,
    touches: &Touches,
    events: &[TouchInput],
    id: u64,
    activation: u64,
    available: bool,
    outside: impl Fn(bevy::prelude::Vec2) -> bool,
) -> bool {
    let Some(touch) = touches.get_pressed(id).or_else(|| touches.get_released(id)) else {
        *pending = None;
        return false;
    };
    if touches.just_pressed(id) {
        *pending = outside(touch.start_position()).then_some((id, activation));
    }
    if !available || crate::touch_travel::left_tap(touch, events) {
        *pending = None;
    }
    touches.just_released(id)
        && pending.take() == Some((id, activation))
        && outside(touch.position())
}

/// Updates the slider that captured the finger even outside its original track.
/// `gui_scale_track` is the GUI-scale track as laid out when the finger captured it.
fn slider_drag(
    menu: &mut MenuRuntime,
    presentation: &UiPresentationRuntime,
    captured: &mut launcher::menu::MenuAction,
    gui_scale_track: Option<ui::UiRect>,
    point: UiPoint,
    released: bool,
) -> bool {
    if matches!(captured, launcher::menu::MenuAction::SettingsScale(_)) {
        let Some(track) = gui_scale_track else {
            return false;
        };
        let Some(action) =
            settings_pointer::gui_scale_drag(menu, presentation, point, Some(track), false)
        else {
            return false;
        };
        *captured = action;
        true
    } else {
        settings_pointer::pack_touch_drag(menu, presentation, captured, point, released)
    }
}

/// Distinguishes captured drag controls from ordinary taps before applying the movement slop.
pub(super) fn is_captured_slider(
    presentation: &UiPresentationRuntime,
    action: launcher::menu::MenuAction,
    point: UiPoint,
    gui_scale_track: Option<ui::UiRect>,
) -> bool {
    use launcher::{
        menu::MenuAction,
        shader_options::{Action, Input},
    };
    match action {
        MenuAction::SettingsScale(_) => gui_scale_track.is_some(),
        MenuAction::GlobalResources(launcher::global_resources::Action::Edit(pack, row, _)) => {
            presentation
                .pack_slider_drag_action(pack, row, point)
                .is_some()
        }
        MenuAction::ShaderOptions(Action::Element {
            screen,
            index,
            input: Input::Select(_),
        }) => presentation
            .shader_option_slider_drag_action(screen, index, point)
            .is_some(),
        _ => false,
    }
}

/// Ordinary touch controls gain focus after a tap, so a pending pan cannot reveal its tile.
fn focus_touch(
    menu: &mut MenuRuntime,
    presentation: &UiPresentationRuntime,
    action: launcher::menu::MenuAction,
    point: UiPoint,
    native_settings: bool,
) {
    if native_settings
        && let launcher::menu::MenuAction::SettingsOption(index, _) = action
        && launcher::menu::settings_options::SETTINGS_OPTIONS
            .get(usize::from(index))
            .is_some_and(|option| {
                matches!(
                    option.kind,
                    launcher::menu::settings_options::SettingKind::Slider
                )
            })
        && !presentation.settings_slider_thumb_contains(index, point)
    {
        return;
    }
    menu.focus_pointer(action);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quick_tap_sounds_once_as_it_completes() {
        let mut sound = TouchPressSound::begin(0.0);
        assert!(!sound.rested(OREUI_TOUCH_SOUND_DELAY_SECONDS / 2.0));
        assert!(sound.tapped());
        assert!(!sound.tapped());
    }

    #[test]
    fn a_resting_finger_sounds_once_at_the_delay_and_not_on_release() {
        let mut sound = TouchPressSound::begin(0.0);
        assert!(sound.rested(OREUI_TOUCH_SOUND_DELAY_SECONDS));
        assert!(!sound.rested(1.0));
        assert!(!sound.tapped());
    }
}

#[cfg(test)]
mod keyboard_tests {
    use super::*;
    use bevy::input::touch::{TouchPhase, touch_screen_input_system};
    use bevy::prelude::*;

    #[test]
    fn outside_taps_dismiss_and_drags_field_switches_and_cancellation_do_not() {
        #[derive(Resource, Default)]
        struct Fixture {
            pending: Option<(u64, u64)>,
            activation: u64,
            dismissed: usize,
        }
        let mut app = App::new();
        app.add_message::<TouchInput>()
            .init_resource::<Touches>()
            .init_resource::<Fixture>()
            .add_systems(PreUpdate, touch_screen_input_system)
            .add_systems(
                Update,
                |touches: Res<Touches>,
                 mut events: MessageReader<TouchInput>,
                 mut f: ResMut<Fixture>| {
                    let events: Vec<_> = events.read().copied().collect();
                    let activation = f.activation;
                    if released_outside_field(
                        &mut f.pending,
                        &touches,
                        &events,
                        1,
                        activation,
                        true,
                        |p| p.x < 50.0,
                    ) {
                        f.dismissed += 1;
                    }
                },
            );
        let window = app.world_mut().spawn_empty().id();
        let step = |app: &mut App, phase, x| {
            app.world_mut().write_message(TouchInput {
                phase,
                position: Vec2::new(x, 0.),
                window,
                force: None,
                id: 1,
            });
            app.update();
        };
        use TouchPhase::{Canceled, Ended, Moved, Started};
        for (phase, x) in [
            (Started, 10.),
            (Moved, 40.),
            (Ended, 10.),
            (Started, 10.),
            (Canceled, 10.),
            (Started, 51.),
            (Moved, 49.),
            (Ended, 49.),
            (Started, 49.),
            (Moved, 51.),
            (Ended, 51.),
            (Started, 10.),
        ] {
            step(&mut app, phase, x);
        }
        app.world_mut().resource_mut::<Fixture>().activation += 1;
        step(&mut app, Ended, 10.);
        assert_eq!(app.world().resource::<Fixture>().dismissed, 0);
        for (phase, x) in [(Started, 10.), (Moved, 40.), (Moved, 10.)] {
            app.world_mut().write_message(TouchInput {
                phase,
                position: Vec2::new(x, 0.),
                window,
                force: None,
                id: 1,
            });
        }
        step(&mut app, Ended, 10.);
        assert_eq!(app.world().resource::<Fixture>().dismissed, 0);
        step(&mut app, Started, 10.);
        step(&mut app, Ended, 10.);
        assert_eq!(app.world().resource::<Fixture>().dismissed, 1);
    }
}
