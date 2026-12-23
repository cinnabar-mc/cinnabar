//! Whether raw input reached this frame, for systems that only react to it, and which device the
//! player last used.
use bevy::{
    ecs::{
        message::{MessageCursor, Messages},
        schedule::SystemSet,
        system::SystemParam,
    },
    input::{
        ButtonInput, ButtonState,
        gamepad::Gamepad,
        keyboard::{KeyCode, KeyboardFocusLost, KeyboardInput},
        mouse::MouseButton,
        touch::{TouchPhase, Touches},
    },
    math::Vec2,
    prelude::{Local, Query, Res, With},
    window::{PrimaryWindow, Window, WindowEvent},
};
use client_state::{ConnectedPhysicalDevices, ScreenFocus};
use semantic_input::InputMode;

/// Stick deflection that counts as a directional press (needs native measurement).
pub const STICK_PRESS: f32 = 0.5;

/// Systems that only act on raw input: a just-pressed or just-released key or mouse button, a
/// buffered keyboard or keyboard-focus message, a touch or a gamepad. On a frame with none of
/// these they would do nothing, so the set runs only under [`raw_input_activity`]. Readers of
/// routed or deferred input, such as a world tap's Use press after its finger lifts, stay out.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RawInputReaders;

/// The raw input a frame can carry, read without consuming any of it.
#[derive(SystemParam)]
pub struct RawInput<'w, 's> {
    keys: Option<Res<'w, ButtonInput<KeyCode>>>,
    mouse: Option<Res<'w, ButtonInput<MouseButton>>>,
    keyboard: Option<Res<'w, Messages<KeyboardInput>>>,
    focus_lost: Option<Res<'w, Messages<KeyboardFocusLost>>>,
    touches: Option<Res<'w, Touches>>,
    gamepads: Query<'w, 's, (), With<Gamepad>>,
}

impl RawInput<'_, '_> {
    /// Whether this frame carries raw input: a key or mouse button changed state, a keyboard or
    /// keyboard-focus message is buffered, a touch is down or just ended, or a gamepad is
    /// connected. A missing input resource counts as input, so harnesses without one run every
    /// reader.
    pub fn active(&self) -> bool {
        fn changed<T: Copy + Eq + std::hash::Hash + Send + Sync>(buttons: &ButtonInput<T>) -> bool {
            buttons.get_just_pressed().next().is_some()
                || buttons.get_just_released().next().is_some()
        }
        self.keys.as_deref().is_none_or(changed)
            || self.mouse.as_deref().is_none_or(changed)
            || self
                .keyboard
                .as_deref()
                .is_none_or(|messages| !messages.is_empty())
            || self
                .focus_lost
                .as_deref()
                .is_none_or(|messages| !messages.is_empty())
            || self.touches.as_deref().is_none_or(|touches| {
                touches.iter().next().is_some()
                    || touches.iter_just_released().next().is_some()
                    || touches.iter_just_canceled().next().is_some()
            })
            || !self.gamepads.is_empty()
    }
}

/// Runs [`RawInputReaders`] only on a frame that carries raw input; see [`RawInput::active`].
pub fn raw_input_activity(input: RawInput) -> bool {
    input.active()
}

/// The device the player is using, whether gameplay or a screen owns input.
#[derive(SystemParam)]
pub struct UsedDevice<'w, 's> {
    focus: Option<Res<'w, ScreenFocus>>,
    physical: Option<Res<'w, ConnectedPhysicalDevices>>,
    events: Option<Res<'w, Messages<WindowEvent>>>,
    read: Local<'s, MessageCursor<WindowEvent>>,
    gamepads: Query<'w, 's, &'static Gamepad>,
    window: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    /// A screen owned input last frame.
    screen: Local<'s, bool>,
    /// A stick was deflected last frame; holding it is not a new use.
    deflected: Local<'s, bool>,
    /// The device last used on iOS, unset before the first frame.
    last: Local<'s, Option<InputMode>>,
}

impl UsedDevice<'_, '_> {
    /// The mode in use: gameplay's `routed` one, or under a screen the last device used, none on
    /// an idle frame. A screen releases the cursor, so the gameplay router no longer hears the
    /// keyboard and mouse and can report a gamepad that is merely connected. Its sample for the
    /// frame a screen closes predates the close, so that frame still counts as the screen's.
    ///
    /// iOS always uses the last device, starting with touch: its router samples a keyboard and
    /// mouse on every gameplay frame, connected or not, and falls back to them between touches.
    pub fn mode(&mut self, routed: Option<InputMode>) -> Option<InputMode> {
        self.mode_on(std::env::consts::OS, routed)
    }

    /// [`Self::mode`] for the named platform.
    fn mode_on(&mut self, os: &str, routed: Option<InputMode>) -> Option<InputMode> {
        // Read every frame, so input from before a screen opened never counts under it.
        let used = self.used(os);
        if os == "ios" {
            let last = used.or(*self.last).unwrap_or(InputMode::Touch);
            *self.last = Some(last);
            return Some(last);
        }
        let screen = self
            .focus
            .as_deref()
            .is_some_and(|focus| focus.menu_visible || focus.ui_focused || focus.absorbs_input);
        let was_screen = std::mem::replace(&mut *self.screen, screen);
        if screen || was_screen { used } else { routed }
    }

    /// The device used this frame; a window event wins over a gamepad.
    fn used(&mut self, os: &str) -> Option<InputMode> {
        // Touch keyboards also send keys, so a platform that counts keyboards must have one.
        let keyboard = self
            .physical
            .as_deref()
            .is_none_or(|devices| devices.keyboards > 0);
        // iOS counts no keyboards. Its touch keyboard types unidentified keys and a real Backspace,
        // and a hardware Backspace is not forwarded while text input is active.
        let typed_backspace =
            os == "ios" && self.window.single().is_ok_and(|window| window.ime_enabled);
        let window = self.events.as_deref().and_then(|events| {
            self.read
                .read(events)
                .filter(|event| !(typed_backspace && is_backspace(event)))
                .filter_map(|event| window_device(event, keyboard))
                .last()
        });
        let deflected = self
            .gamepads
            .iter()
            .any(|pad| pad.left_stick().abs().max_element() > STICK_PRESS);
        let steered = !std::mem::replace(&mut *self.deflected, deflected) && deflected;
        let pressed = self
            .gamepads
            .iter()
            .any(|pad| pad.get_just_pressed().next().is_some());
        window.or((steered || pressed).then_some(InputMode::GamePad))
    }
}

/// Whether a window event is the Backspace key.
fn is_backspace(event: &WindowEvent) -> bool {
    matches!(event, WindowEvent::KeyboardInput(key) if key.key_code == KeyCode::Backspace)
}

/// The device behind a window event that shows the player using it.
fn window_device(event: &WindowEvent, keyboard: bool) -> Option<InputMode> {
    match event {
        WindowEvent::TouchInput(touch) if touch.phase == TouchPhase::Started => {
            Some(InputMode::Touch)
        }
        // Unidentified keys include the platform Back gesture.
        WindowEvent::KeyboardInput(key)
            if keyboard
                && key.state == ButtonState::Pressed
                && !key.repeat
                && !matches!(key.key_code, KeyCode::Unidentified(_)) =>
        {
            Some(InputMode::KeyboardMouse)
        }
        event if physical_mouse_used(event) => Some(InputMode::KeyboardMouse),
        _ => None,
    }
}

/// Whether a window event is a physical mouse moving, pressing or scrolling. winit repeats the
/// unchanged cursor position with each uncaptured button change, so only a real move counts.
pub fn physical_mouse_used(event: &WindowEvent) -> bool {
    match event {
        WindowEvent::CursorMoved(moved) => moved.delta.is_none_or(|delta| delta != Vec2::ZERO),
        WindowEvent::MouseWheel(_) => true,
        WindowEvent::MouseButtonInput(input) => input.state == ButtonState::Pressed,
        _ => false,
    }
}

#[cfg(test)]
mod tests;
