use super::{MenuRuntime, UiPoint, UiPresentationRuntime};
use launcher::{
    menu::MenuAction,
    shader_options::{Action, Input},
};

/// The action a press on the thumb of slider `row` (by
/// [`MenuAction::settings_slider_row`]) starts, at the slider's current value.
pub(super) fn slider_thumb_action(menu: &MenuRuntime, row: u16) -> MenuAction {
    let gui_scale = MenuAction::SettingsScale(menu.displayed_gui_scale_percent());
    if gui_scale.settings_slider_row() == Some(row) {
        gui_scale
    } else {
        MenuAction::SettingsOption(row, menu.preferences.settings_options.get(usize::from(row)))
    }
}

/// Starts dragging slider `index` from `point` and returns the stop it rests on. The value stays,
/// even between two stops, until the pointer reaches another one.
pub(super) fn grab_slider(
    menu: &mut MenuRuntime,
    presentation: &UiPresentationRuntime,
    index: u16,
    point: Option<UiPoint>,
) -> Option<MenuAction> {
    menu.capture_settings_slider(index);
    point.and_then(|point| presentation.settings_slider_drag_action(index, point))
}

/// Applies `stop`, which a held slider's pointer is on, unless the slider still rests there.
/// Returns where it rests now. The mouse and a finger can each hold a slider, so each keeps its own.
pub(super) fn drag_slider(
    menu: &mut MenuRuntime,
    rest: Option<MenuAction>,
    stop: MenuAction,
) -> Option<MenuAction> {
    if rest == Some(stop) {
        return rest;
    }
    if let MenuAction::SettingsOption(index, value) = stop {
        menu.set_option(index, value);
    }
    None
}

/// Updates native slider capture and applies movement until the pointer releases. `touch_held`
/// keeps the pointer state of a thumb a finger holds, even while its row is scrolled out of view.
pub(super) fn update_slider(
    menu: &mut MenuRuntime,
    presentation: &UiPresentationRuntime,
    pointer: Option<UiPoint>,
    pointer_pressed: bool,
    pointer_just_pressed: bool,
    touch_held: bool,
    native_settings: bool,
) {
    update_pack_slider(
        menu,
        presentation,
        pointer,
        pointer_pressed,
        pointer_just_pressed,
    );
    let on_settings = menu.screen() == launcher::menu::MenuScreen::Settings;
    if !pointer_pressed || !on_settings {
        menu.preferences.settings_input.slider_drag = None;
    }
    if !(pointer_pressed || touch_held) || !on_settings {
        menu.preferences.settings.slider_pointer = None;
    }
    if pointer_just_pressed {
        if menu.nav.hovered.is_none() {
            // A press on empty space leaves an open readout.
            menu.commit_setting_value();
        }
        menu.preferences.settings_input.slider_drag = match menu.nav.hovered {
            Some(launcher::menu::MenuAction::SettingsOption(index, _))
                if matches!(
                    launcher::menu::settings_options::SETTINGS_OPTIONS[usize::from(index)].kind,
                    launcher::menu::settings_options::SettingKind::Slider
                ) && (!native_settings
                    || pointer.is_some_and(|point| {
                        presentation.settings_slider_thumb_contains(index, point)
                    })) =>
            {
                Some(index)
            }
            _ => None,
        };
        if let Some(index) = menu.preferences.settings_input.slider_drag {
            let rest = grab_slider(menu, presentation, index, pointer);
            menu.preferences.settings_input.slider_rest = rest;
        }
    }
    if pointer_pressed
        && let Some(index) = menu.preferences.settings_input.slider_drag
        && let Some(action) =
            pointer.and_then(|point| presentation.settings_slider_drag_action(index, point))
    {
        menu.nav.hovered = Some(action);
        menu.nav.pressed = Some(action);
        if !pointer_just_pressed {
            let rest = menu.preferences.settings_input.slider_rest;
            let rest = drag_slider(menu, rest, action);
            menu.preferences.settings_input.slider_rest = rest;
        }
        menu.preferences.settings.slider_pointer = pointer.and_then(|point| {
            presentation
                .settings_slider_drag_fraction(index, point)
                .map(|fraction| launcher::menu::view::SettingsSliderPointer {
                    option: index,
                    fraction,
                    mouse_input: menu.nav.input_mode.mouse(),
                    captured_track: None,
                })
        });
    }
}

/// Applies a GUI-scale drag on the original track and publishes its unrounded thumb position.
pub(super) fn gui_scale_drag(
    menu: &mut MenuRuntime,
    presentation: &UiPresentationRuntime,
    point: UiPoint,
    track: Option<ui::UiRect>,
    mouse_input: bool,
) -> Option<MenuAction> {
    use launcher::menu::{settings_options::SettingId, view::SettingsSliderPointer};
    use ui::{GuiScaleModifier, GuiScalePercent};

    let track = track.or_else(|| presentation.gui_scale_slider_track())?;
    if track.height() <= 0.0 {
        return None;
    }
    let fraction = presentation.gui_scale_drag_fraction(point, Some(track))?;
    let percent = GuiScalePercent::from_fraction(fraction);
    let action = MenuAction::SettingsScale(percent);
    if menu.gui_scale_modifier() != GuiScaleModifier::Percent(percent)
        || menu.gui_scale_preference().is_some()
    {
        menu.activate_from_input(action);
    }
    menu.preferences.settings.slider_pointer = Some(SettingsSliderPointer {
        option: SettingId::GuiScale.index() as u16,
        fraction,
        mouse_input,
        captured_track: Some(track),
    });
    menu.nav.pressed = Some(action);
    Some(action)
}

/// Resolves a captured slider on the screen that owns it.
fn pack_drag(
    menu: &MenuRuntime,
    presentation: &UiPresentationRuntime,
    captured: MenuAction,
    point: UiPoint,
) -> Option<MenuAction> {
    use resource_pack::SettingEdit;
    match captured {
        MenuAction::ShaderOptions(Action::Element {
            screen,
            index,
            input: Input::Select(_),
        }) if menu
            .shader_options_view()
            .is_some_and(|view| view.screen == screen) =>
        {
            presentation.shader_option_slider_drag_action(screen, index, point)
        }
        MenuAction::GlobalResources(launcher::global_resources::Action::Edit(
            pack,
            row,
            SettingEdit::Step(_) | SettingEdit::Slide { .. },
        )) => presentation.pack_slider_drag_action(pack, row, point),
        _ => None,
    }
}

/// Captures shader and resource pack sliders until release, even outside their tracks.
fn update_pack_slider(
    menu: &mut MenuRuntime,
    presentation: &UiPresentationRuntime,
    pointer: Option<UiPoint>,
    held: bool,
    just_pressed: bool,
) {
    if menu.screen() != launcher::menu::MenuScreen::Settings || menu.nav.dialog.is_some() {
        menu.preferences.settings_input.pack_slider_drag = None;
        return;
    }
    let captured = if just_pressed {
        menu.nav.hovered
    } else {
        menu.preferences.settings_input.pack_slider_drag
    };
    let action = captured
        .zip(pointer)
        .and_then(|(previous, point)| pack_drag(menu, presentation, previous, point));
    if let Some(action) = action {
        if just_pressed || captured != Some(action) {
            menu.activate_from_input(action);
        }
        menu.nav.hovered = Some(action);
        menu.nav.pressed = Some(action);
    }
    menu.preferences.settings_input.pack_slider_drag = action;
    if !held {
        menu.preferences.settings_input.pack_slider_drag = None;
    }
}

/// Keeps a pack slider's captured touch on its own track, including beyond the track edges.
pub(super) fn pack_touch_drag(
    menu: &mut MenuRuntime,
    presentation: &UiPresentationRuntime,
    captured: &mut MenuAction,
    point: UiPoint,
    released: bool,
) -> bool {
    let Some(action) = pack_drag(menu, presentation, *captured, point) else {
        // A screen change cancels the captured slider without turning its release into a tap.
        return matches!(
            captured,
            MenuAction::ShaderOptions(Action::Element {
                input: Input::Select(_),
                ..
            }) | MenuAction::GlobalResources(launcher::global_resources::Action::Edit(
                _,
                _,
                resource_pack::SettingEdit::Slide { .. }
            ))
        );
    };
    if released || *captured != action {
        menu.activate_from_input(action);
    }
    *captured = action;
    menu.nav.pressed = Some(action);
    true
}

/// Resolves a release within the same control while rejecting unrelated controls.
pub(super) fn native_release_action(
    pressed: launcher::menu::MenuAction,
    hovered: Option<launcher::menu::MenuAction>,
) -> Option<launcher::menu::MenuAction> {
    let hovered = hovered?;
    if hovered == pressed {
        return Some(hovered);
    }
    match (pressed, hovered) {
        (MenuAction::SettingsScale(_), MenuAction::SettingsScale(_)) => Some(hovered),
        (
            MenuAction::ShaderOptions(Action::Element {
                screen,
                index,
                input: Input::Select(_),
            }),
            MenuAction::ShaderOptions(Action::Element {
                screen: at,
                index: element,
                input: Input::Select(_),
            }),
        ) if screen == at && index == element => Some(hovered),
        (
            launcher::menu::MenuAction::SettingsOption(index, _),
            launcher::menu::MenuAction::SettingsOption(at, _),
        ) if index == at
            && launcher::menu::settings_options::SETTINGS_OPTIONS
                .get(usize::from(index))
                .is_some_and(|option| {
                    matches!(
                        option.kind,
                        launcher::menu::settings_options::SettingKind::Slider
                            | launcher::menu::settings_options::SettingKind::Toggle
                    )
                }) =>
        {
            Some(hovered)
        }
        (
            launcher::menu::MenuAction::SettingsFullscreen(_),
            launcher::menu::MenuAction::SettingsFullscreen(_),
        ) => Some(hovered),
        _ => None,
    }
}
