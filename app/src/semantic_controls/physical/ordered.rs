//! Translates one backend arrival stream without combining independently ordered readers.

use std::time::Duration;

use super::*;
use bevy::{
    ecs::message::MessageCursor, input::ButtonState, prelude::Messages, window::WindowEvent,
};
use client_interaction::hotbar::WheelSteps;
use semantic_input::{Action, DesktopEvent, DesktopEvents, PhysicalControl};

#[cfg(test)]
mod tests;

/// Only the values needed after rewinding modifiers survive the first pass.
pub(super) enum Edge {
    Key(KeyCode, bool),
    Button(MouseButton, bool, Option<ModifierChord>),
    Wheel(f32, bevy::input::mouse::MouseScrollUnit),
}

/// Drains the backend batch even while capture is unavailable; missing order fails closed.
pub(super) fn collect(
    inputs: &SemanticPhysicalInputs,
    messages: Option<&Messages<WindowEvent>>,
    cursor: &mut MessageCursor<WindowEvent>,
    wheel: &mut WheelSteps,
    mut keys: Modifiers,
    batch: &mut Vec<Edge>,
) -> Option<(DesktopEvents, bool)> {
    let messages = messages?;
    let mut output = DesktopEvents::default();
    if cursor.is_empty(messages) {
        output.set_initial_modifiers(keys.chord());
        return Some((output, false));
    }
    let window = inputs.window.0;
    let wheel_enabled = || {
        inputs.settings.as_ref().is_none_or(|settings| {
            settings
                .user_settings_update()
                .1
                .gameplay
                .mouse_wheel_hotbar_scrolling
        })
    };
    let now = inputs
        .time
        .as_ref()
        .map_or(Duration::ZERO, |time| time.elapsed());
    batch.clear();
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
        match event {
            WindowEvent::KeyboardInput(event)
                if event.window == window
                    && !event.repeat
                    && !reserved.is_some_and(|controls| {
                        controls.keys.contains(&format!("{:?}", event.key_code))
                    }) =>
            {
                batch.push(Edge::Key(
                    event.key_code,
                    event.state == ButtonState::Pressed,
                ))
            }
            WindowEvent::MouseButtonInput(event)
                if event.window == window
                    && !reserved.is_some_and(|controls| controls.withholds(event.button)) =>
            {
                batch.push(Edge::Button(
                    event.button,
                    event.state == ButtonState::Pressed,
                    platform_modifiers,
                ))
            }
            WindowEvent::MouseWheel(event)
                if event.window == window
                    && !inputs
                        .reserved
                        .as_ref()
                        .is_some_and(|reserved| reserved.scroll) =>
            {
                batch.push(Edge::Wheel(event.y, event.unit))
            }
            WindowEvent::KeyboardFocusLost(_) => lost = true,
            WindowEvent::WindowFocused(event) => lost |= event.window == window && !event.focused,
            WindowEvent::WindowOccluded(event) => lost |= event.window == window && event.occluded,
            _ => {}
        }
    }
    if batch.is_empty() {
        output.set_initial_modifiers(keys.chord());
        return Some((output, lost));
    }
    for edge in batch.iter().rev() {
        if let Edge::Key(key, pressed) = edge {
            keys.set(*key, !*pressed);
        }
    }
    output.set_initial_modifiers(keys.chord());
    for edge in batch.drain(..) {
        let mut platform_modifiers = None;
        let button = match edge {
            Edge::Key(key, pressed) => {
                keys.set(key, pressed);
                keyboard_usage(key).map(|code| (PhysicalControl::KeyboardUsage(code), pressed))
            }
            Edge::Button(button, pressed, modifiers) => {
                platform_modifiers = modifiers;
                mouse_button_code(button).map(|code| (PhysicalControl::MouseButton(code), pressed))
            }
            Edge::Wheel(y, unit) => {
                if let Some(step) = wheel.step(y, unit, now)
                    && !wheel_stepped
                    && wheel_enabled()
                {
                    wheel_stepped = true;
                    output.push(DesktopEvent::Scroll {
                        next: step == Action::HotbarNext,
                    });
                }
                None
            }
        };
        if let Some((control, pressed)) = button {
            output.push(DesktopEvent::Button {
                control,
                pressed,
                modifiers: platform_modifiers.unwrap_or_else(|| keys.chord()),
            });
        }
    }
    Some((output, lost))
}

/// Only eight held bits change an event's chord. Rewind them without cloning Bevy's key sets.
#[derive(Clone, Copy, Default)]
pub(super) struct Modifiers {
    shift: [bool; 2],
    control: [bool; 2],
    alt: [bool; 2],
    super_key: [bool; 2],
}

impl Modifiers {
    /// Takes a physical sample, including taps when the caller supplies just-pressed keys.
    pub(super) fn from_keys<'a>(keys: impl Iterator<Item = &'a KeyCode>) -> Self {
        let mut state = Self::default();
        for key in keys {
            state.set(*key, true);
        }
        state
    }

    /// Changes one physical side without releasing its still-held counterpart.
    pub(super) fn set(&mut self, key: KeyCode, pressed: bool) {
        let slot = match key {
            KeyCode::ShiftLeft => &mut self.shift[0],
            KeyCode::ShiftRight => &mut self.shift[1],
            KeyCode::ControlLeft => &mut self.control[0],
            KeyCode::ControlRight => &mut self.control[1],
            KeyCode::AltLeft => &mut self.alt[0],
            KeyCode::AltRight => &mut self.alt[1],
            KeyCode::SuperLeft => &mut self.super_key[0],
            KeyCode::SuperRight => &mut self.super_key[1],
            _ => return,
        };
        *slot = pressed;
    }

    /// Combines the two sides only at the event or sample boundary.
    pub(super) fn chord(&self) -> ModifierChord {
        ModifierChord {
            shift: self.shift.contains(&true),
            control: self.control.contains(&true),
            alt: self.alt.contains(&true),
            super_key: self.super_key.contains(&true),
        }
    }
}
