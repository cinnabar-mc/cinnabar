//! Ordered native keyboard and mouse input for the primary window.

use bevy::{
    input::{
        ButtonState,
        keyboard::KeyboardInput,
        mouse::{MouseButtonInput, MouseMotion, MouseScrollUnit, MouseWheel},
        touch::TouchPhase,
    },
    prelude::*,
    window::{CursorLeft, PrimaryWindow, RawCursorMoved, WindowEvent},
};

use super::hid_keys;

/// One native callback, retained in arrival order across input kinds.
pub(super) enum NativeWindowEvent {
    Key {
        usage: u16,
        pressed: bool,
    },
    Motion(Vec2),
    Button {
        button: MouseButton,
        pressed: bool,
    },
    Scroll(Vec2),
    /// Absolute position in physical pixels, or none when hover ends.
    Cursor(Option<Vec2>),
}

/// Native callbacks waiting for the next input update.
#[derive(Resource, Default)]
pub(super) struct PendingWindowEvents(pub Vec<NativeWindowEvent>);

/// Forwards callbacks before Bevy processes input, preserving order and IME ownership.
pub(super) fn forward(
    mut pending: ResMut<PendingWindowEvents>,
    window: Option<Single<(Entity, &Window), With<PrimaryWindow>>>,
    focus: Option<Res<client_state::CursorFocus>>,
    mut ordered: MessageWriter<WindowEvent>,
) {
    let Some(window) = window else {
        pending.0.clear();
        return;
    };
    let (entity, window) = window.into_inner();
    let locked = focus.is_some_and(|focus| focus.0.grab_free_capture());
    for event in pending.0.drain(..) {
        let event: WindowEvent = match event {
            NativeWindowEvent::Key { usage, pressed } => {
                let Some(key_code) = hid_keys::key_code(usage) else {
                    continue;
                };
                if window.ime_enabled && key_code == KeyCode::Backspace {
                    continue;
                }
                KeyboardInput {
                    key_code,
                    logical_key: hid_keys::logical_key(key_code),
                    state: button_state(pressed),
                    text: None,
                    repeat: false,
                    window: entity,
                }
                .into()
            }
            NativeWindowEvent::Motion(delta) => MouseMotion { delta }.into(),
            NativeWindowEvent::Button { button, pressed } => MouseButtonInput {
                button,
                state: button_state(pressed),
                window: entity,
            }
            .into(),
            NativeWindowEvent::Scroll(delta) => MouseWheel {
                unit: MouseScrollUnit::Line,
                x: delta.x,
                y: delta.y,
                window: entity,
                phase: TouchPhase::Moved,
            }
            .into(),
            NativeWindowEvent::Cursor(position) => {
                if locked {
                    continue;
                }
                match position {
                    Some(position) => RawCursorMoved {
                        window: entity,
                        physical_position: position.as_dvec2(),
                    }
                    .into(),
                    None => CursorLeft { window: entity }.into(),
                }
            }
        };
        ordered.write(event);
    }
}

/// Converts a native pressed flag to Bevy's button state.
fn button_state(pressed: bool) -> ButtonState {
    if pressed {
        ButtonState::Pressed
    } else {
        ButtonState::Released
    }
}

#[cfg(test)]
mod tests;
