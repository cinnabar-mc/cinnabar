//! Translates one backend arrival stream without combining independently ordered readers.

use std::{borrow::Cow, time::Duration};

use super::*;
use bevy::{
    ecs::message::MessageCursor, input::ButtonState, prelude::Messages, window::WindowEvent,
};
use client_interaction::hotbar::WheelSteps;
use semantic_input::{Action, DesktopEvent, DesktopEvents, PhysicalControl};

#[cfg(test)]
mod tests;

/// Drains the backend batch even while capture is unavailable; missing order fails closed.
pub(super) fn collect(
    inputs: &SemanticPhysicalInputs,
    messages: Option<&Messages<WindowEvent>>,
    cursor: &mut MessageCursor<WindowEvent>,
    wheel: &mut WheelSteps,
) -> Option<(DesktopEvents, bool)> {
    let messages = messages?;
    let window = inputs.window.0;
    let wheel_enabled = inputs.settings.as_ref().is_none_or(|settings| {
        settings
            .user_settings_update()
            .1
            .gameplay
            .mouse_wheel_hotbar_scrolling
    });
    let now = inputs
        .time
        .as_ref()
        .map_or(Duration::ZERO, |time| time.elapsed());
    let mut batch = Vec::new();
    let mut output = DesktopEvents::default();
    let mut lost = false;
    let mut wheel_stepped = false; // Bedrock's HUD cycles at most one slot per frame.
    let reserved = inputs
        .reserved
        .as_ref()
        .filter(|controls| !controls.keys.is_empty());
    // Platform buttons carry their own event-time modifiers, in the order they were written. They
    // are matched against every event, before reservations filter the batch.
    let mut platform_buttons = inputs
        .platform_buttons
        .as_ref()
        .map(|buttons| buttons.0.as_slice())
        .unwrap_or_default()
        .iter()
        .peekable();
    for event in cursor.read(messages) {
        let platform_modifiers = match event {
            WindowEvent::MouseButtonInput(input) => platform_buttons
                .next_if(|(written, _)| written == input)
                .map(|(_, modifiers)| *modifiers),
            _ => None,
        };
        let relevant = match event {
            WindowEvent::KeyboardInput(event) => {
                event.window == window
                    && !event.repeat
                    && !reserved.is_some_and(|controls| {
                        controls.keys.contains(&format!("{:?}", event.key_code))
                    })
            }
            WindowEvent::MouseButtonInput(event) => {
                event.window == window
                    && !reserved.is_some_and(|controls| {
                        crate::semantic_controls::POINTER_BUTTONS
                            .iter()
                            .any(|(button, name)| {
                                *button == event.button
                                    && controls.keys.iter().any(|key| key == name)
                            })
                    })
            }
            WindowEvent::MouseWheel(event) => {
                event.window == window
                    && !inputs
                        .reserved
                        .as_ref()
                        .is_some_and(|reserved| reserved.scroll)
            }
            WindowEvent::KeyboardFocusLost(_) => {
                lost = true;
                false
            }
            WindowEvent::WindowFocused(event) => {
                lost |= event.window == window && !event.focused;
                false
            }
            WindowEvent::WindowOccluded(event) => {
                lost |= event.window == window && event.occluded;
                false
            }
            _ => false,
        };
        if relevant {
            batch.push((event, platform_modifiers));
        }
    }
    let mut keys = Cow::Borrowed(&*inputs.keys);
    for (event, _) in batch.iter().rev() {
        if let WindowEvent::KeyboardInput(event) = event {
            change_key(
                keys.to_mut(),
                event.key_code,
                event.state != ButtonState::Pressed,
            );
        }
    }
    output.set_initial_modifiers(modifiers(&keys));
    for (event, platform_modifiers) in batch {
        let button = match event {
            WindowEvent::KeyboardInput(event) => {
                let pressed = event.state == ButtonState::Pressed;
                change_key(keys.to_mut(), event.key_code, pressed);
                keyboard_usage(event.key_code)
                    .map(|code| (PhysicalControl::KeyboardUsage(code), pressed))
            }
            WindowEvent::MouseButtonInput(event) => mouse_button_code(event.button).map(|code| {
                (
                    PhysicalControl::MouseButton(code),
                    event.state == ButtonState::Pressed,
                )
            }),
            WindowEvent::MouseWheel(event) => {
                if let Some(step) = wheel.step(event.y, event.unit, now)
                    && wheel_enabled
                    && !wheel_stepped
                {
                    wheel_stepped = true;
                    output.push(DesktopEvent::Scroll {
                        next: step == Action::HotbarNext,
                    });
                }
                None
            }
            _ => None,
        };
        if let Some((control, pressed)) = button {
            output.push(DesktopEvent::Button {
                control,
                pressed,
                modifiers: platform_modifiers.unwrap_or_else(|| modifiers(&keys)),
            });
        }
    }
    Some((output, lost))
}

/// Updates physical keyboard state while reconstructing the batch's modifier timeline.
fn change_key(keys: &mut ButtonInput<KeyCode>, key: KeyCode, pressed: bool) {
    if pressed {
        keys.press(key);
    } else {
        keys.release(key);
    }
}

/// Resolves both physical sides of each modifier from the event-time held state.
fn modifiers(keys: &ButtonInput<KeyCode>) -> ModifierChord {
    ModifierChord {
        shift: keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight),
        control: keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight),
        alt: keys.pressed(KeyCode::AltLeft) || keys.pressed(KeyCode::AltRight),
        super_key: keys.pressed(KeyCode::SuperLeft) || keys.pressed(KeyCode::SuperRight),
    }
}
