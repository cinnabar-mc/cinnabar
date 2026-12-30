//! Mouse and gamepad input for the native chat screen and its settings popup.

use super::*;
use bevy::input::touch::{TouchInput, Touches};
use client_shell::ui_resources::update;
use oreui::BedHit;
use ui_screens::chat_screen::ChatHit;
mod touch;

/// Sends Menu Cancel to the top chat popup before dismissing the chat itself.
pub(super) fn handle_menu_cancel(
    runtime: &mut UiRuntime,
    presentation: Option<&mut UiPresentationRuntime>,
) -> bool {
    if !runtime.chat_focused() {
        return false;
    }
    if let Some(presentation) = presentation {
        if presentation.chat_link_confirmation_open() {
            presentation.cancel_chat_link();
            return true;
        }
        if presentation.chat_settings_open() {
            presentation.set_chat_settings_open(false);
            return true;
        }
    }
    runtime.close_chat();
    true
}

/// Routes chat pointer actions while a settings modal owns its underlying controls.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn drive_chat_ui_actions(
    mut player_runtime: bevy::prelude::ResMut<client_state::PlayerRuntime>,
    time: Res<Time<Real>>,
    window: Single<(bevy::prelude::Entity, &Window), With<PrimaryWindow>>,
    mut menu: Option<ResMut<client_shell::menu::MenuRuntime>>,
    mut mouse_buttons: ResMut<ButtonInput<MouseButton>>,
    wheel: Option<Res<AccumulatedMouseScroll>>,
    (touches, touch_messages, mut touch_cursor): (
        Res<Touches>,
        Option<Res<Messages<TouchInput>>>,
        Local<MessageCursor<TouchInput>>,
    ),
    mut gesture: Local<touch::ChatTouch>,
    mut gamepads: Query<&mut Gamepad>,
    coordinates: super::chat_coordinates::ChatCoordinateContext,
    mut presentation: ResMut<UiPresentationResource>,
    mut runtime: ResMut<UiRuntimeResource>,
    mut focus: Option<ResMut<client_state::CursorFocus>>,
    driven: Option<Res<client_state::DrivenInput>>,
    mut keyboard: Option<ResMut<client_shell::platform_text::KeyboardRequests>>,
    owner: InputOwner,
) {
    let (window_entity, window) = *window;
    let touch_events: Vec<TouchInput> = touch_messages
        .as_deref()
        .map(|messages| touch_cursor.read(messages).copied().collect())
        .unwrap_or_default();
    let frame = owner.frame(&runtime, &player_runtime, menu.as_deref());
    if !frame.reads(|scene| matches!(scene, Scene::Bed | Scene::Chat | Scene::Loading)) {
        update(&mut presentation, |presentation| {
            presentation.set_bed_pointer(None) | presentation.set_chat_pointer(None)
        });
        gesture.cancel();
        return;
    }
    let input_available = driven.is_some()
        || (window.focused && focus.as_ref().is_none_or(|focus| focus.available()));
    let pointer = window
        .cursor_position()
        .and_then(|position| UiPoint::new(position.x, position.y).ok());
    let menu_visible = menu.as_ref().is_some_and(|menu| menu.is_visible());
    let bed =
        !menu_visible && input_available && runtime.local_sleeping() && !runtime.chat_focused();
    update(&mut presentation, |view| {
        view.set_bed_pointer(pointer.filter(|_| bed))
    });
    // The bed screen's keys, including a keyboard Menu Cancel, are routed with the frame's keys.
    if bed && let Some(button) = menu_cancel_mouse(menu.as_deref(), &mouse_buttons) {
        mouse_buttons.reset(button);
        runtime.request_wake();
        if let Some(focus) = focus.as_deref_mut() {
            focus.authorize_screen_return();
        }
        return;
    }
    if bed && mouse_buttons.just_pressed(MouseButton::Left) {
        let hit = pointer.and_then(|position| presentation.hit_test_bed(position));
        if hit.is_some() {
            client_ui::sound_requests::ui_click();
        }
        match hit {
            Some(BedHit::LeaveBed) => {
                runtime.request_wake();
                if let Some(focus) = focus.as_deref_mut() {
                    focus.authorize_screen_return();
                }
            }
            Some(BedHit::OpenChat) => {
                runtime.open_chat(&mut player_runtime);
            }
            None => {}
        }
        return;
    }
    if menu_visible || !runtime.chat_focused() || !input_available {
        update(&mut presentation, |view| view.set_chat_pointer(None));
        gesture.cancel();
        return;
    }
    let now_millis = u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX);
    update(&mut presentation, |view| {
        coordinates.publish(&player_runtime, &runtime, view) | view.set_chat_pointer(pointer)
    });
    if let Some(wheel) = wheel.as_deref()
        && wheel.delta.y != 0.0
    {
        presentation.scroll_chat(wheel.delta.y, wheel.unit == MouseScrollUnit::Pixel);
    }

    let mut presses: Vec<UiPoint> = Vec::new();
    if mouse_buttons.just_pressed(MouseButton::Left)
        && let Some(position) = pointer
    {
        presses.push(position);
    }
    // The tap that opens chat lands before chat draws, so it cannot dismiss it.
    let dismissable = cfg!(target_os = "ios") && presentation.chat_drawn();
    match gesture.drive(&touches, &touch_events, &presentation, dismissable) {
        Some(touch::ChatTouchAction::Scroll(delta)) => presentation.scroll_chat(delta, true),
        Some(touch::ChatTouchAction::Dismiss) => {
            runtime.dismiss_chat();
            if let Some(focus) = focus.as_deref_mut() {
                focus.authorize_screen_return();
            }
            return;
        }
        Some(touch::ChatTouchAction::Tap(start, end))
            if presentation.hit_test_chat(start) == presentation.hit_test_chat(end) =>
        {
            presses.push(end);
        }
        Some(touch::ChatTouchAction::Slider(action)) => {
            if let Some(menu) = menu.as_deref_mut() {
                menu.activate(action);
            }
        }
        _ => {}
    }
    for position in presses {
        let hit = presentation.hit_test_chat(position);
        // A tap on the draft reopens a platform keyboard the OS dismissed.
        if hit == Some(ChatHit::TextInput)
            && let Some(keyboard) = keyboard.as_deref_mut()
        {
            keyboard.show(window_entity);
        }
        match hit {
            Some(ChatHit::ExtensionAction(index)) => {
                presentation.request_chat_extension_action(index);
                runtime.close_chat();
                if let Some(focus) = focus.as_deref_mut() {
                    focus.authorize_screen_return();
                }
            }
            Some(ChatHit::Link(index)) => presentation.request_chat_link(index),
            Some(ChatHit::LinkOpen) => {
                if let Some(url) = presentation.take_confirmed_chat_link() {
                    launcher_host::desktop::open_url(&url);
                }
            }
            Some(ChatHit::LinkCancel) => presentation.cancel_chat_link(),
            _ if presentation.chat_link_confirmation_open() => {}
            Some(ChatHit::SettingsOpen) => {
                if let Some(menu) = menu.as_deref_mut() {
                    // The menu covers chat, retaining its draft and completions for the return.
                    menu.open_chat_settings();
                    if let Some(focus) = focus.as_deref_mut() {
                        focus.authorize_screen_return();
                    }
                } else {
                    presentation.set_chat_settings_open(true);
                }
            }
            Some(ChatHit::SettingsClose) => presentation.set_chat_settings_open(false),
            Some(ChatHit::SettingsAction(action)) => {
                if let Some(menu) = menu.as_deref_mut() {
                    menu.activate(action);
                }
            }
            _ if presentation.chat_settings_open() => {}
            Some(ChatHit::CoordinateDropdown) => {
                presentation.select_chat_coordinates(None);
            }
            Some(ChatHit::CoordinateSource(facing)) => {
                presentation.select_chat_coordinates(Some(facing));
            }
            Some(ChatHit::CopyCoordinates) => {
                if let Some(text) = presentation.chat_coordinate_text()
                    && PlatformClipboard.write_text(text).is_ok()
                {
                    presentation.chat_coordinates_copied(now_millis);
                }
            }
            Some(ChatHit::Paste) => {
                let _ = runtime.paste_chat_text(&mut PlatformClipboard);
            }
            Some(ChatHit::Send) => {
                dispatch_chat_ui_action(&mut runtime, UiAction::Accept, None, now_millis);
            }
            Some(ChatHit::SubmitCommand(index)) => {
                if let Some(command) = presentation.chat_submission(index)
                    && runtime
                        .queue_supplied_chat_message(command, now_millis)
                        .is_ok()
                {
                    runtime.close_chat();
                    if let Some(focus) = focus.as_deref_mut() {
                        focus.authorize_screen_return();
                    }
                    return;
                }
            }
            Some(ChatHit::Close) => {
                dispatch_chat_ui_action(&mut runtime, UiAction::Cancel, None, now_millis);
            }
            _ => {
                let suggestion = match hit {
                    Some(ChatHit::Suggestion(index)) => Some(index),
                    _ => None,
                };
                dispatch_chat_ui_action(
                    &mut runtime,
                    UiAction::PointerPrimary {
                        position,
                        phase: PointerPhase::Pressed,
                    },
                    suggestion,
                    now_millis,
                );
            }
        }
    }
    for gamepad in &gamepads {
        for button in [
            GamepadButton::DPadUp,
            GamepadButton::DPadDown,
            GamepadButton::South,
            GamepadButton::East,
            GamepadButton::RightTrigger,
            GamepadButton::LeftTrigger,
        ] {
            if gamepad.just_pressed(button) {
                if presentation.chat_link_confirmation_open() {
                    if button == GamepadButton::East {
                        presentation.cancel_chat_link();
                    }
                    continue;
                }
                if presentation.chat_settings_open() {
                    if button == GamepadButton::East {
                        presentation.set_chat_settings_open(false);
                    }
                    continue;
                }
                dispatch_chat_ui_action(
                    &mut runtime,
                    gamepad_chat_action(button).expect("the mapped button list is exhaustive"),
                    None,
                    now_millis,
                );
            }
        }
    }
    if !runtime.chat_focused() {
        menu_cancel::end_pad_edges(&mut gamepads);
        if let Some(focus) = focus.as_deref_mut() {
            focus.authorize_screen_return();
        }
    }
}

/// The chat action a controller button raises: the d-pad navigates, the face buttons accept and
/// cancel, and the triggers cycle suggestions.
pub(crate) const fn gamepad_chat_action(button: GamepadButton) -> Option<UiAction> {
    match button {
        GamepadButton::DPadUp => Some(UiAction::Navigate([0, -1])),
        GamepadButton::DPadDown => Some(UiAction::Navigate([0, 1])),
        GamepadButton::South => Some(UiAction::Accept),
        GamepadButton::East => Some(UiAction::Cancel),
        GamepadButton::RightTrigger => Some(UiAction::TabNext),
        GamepadButton::LeftTrigger => Some(UiAction::TabPrevious),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_buttons_map_to_the_shared_ui_action_adapter() {
        assert_eq!(
            gamepad_chat_action(GamepadButton::DPadUp),
            Some(UiAction::Navigate([0, -1]))
        );
        assert_eq!(
            gamepad_chat_action(GamepadButton::South),
            Some(UiAction::Accept)
        );
        assert_eq!(
            gamepad_chat_action(GamepadButton::East),
            Some(UiAction::Cancel)
        );
        assert_eq!(gamepad_chat_action(GamepadButton::North), None);
    }
}
