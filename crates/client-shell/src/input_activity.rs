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
        mouse::{MouseButton, MouseButtonInput, MouseWheel},
        touch::{TouchInput, TouchPhase, Touches},
    },
    prelude::{Local, Query, Res, With},
    window::{PrimaryWindow, RawCursorMoved, Window, WindowEvent},
};
use client_state::{ConnectedPhysicalDevices, EffectiveGameplayInputMode, ScreenFocus};
use semantic_input::InputMode;

/// Stick deflection that counts as a directional press (needs native measurement).
pub const STICK_PRESS: f32 = 0.5;

/// Systems that only act on raw input: a just-pressed or just-released key or mouse button, a
/// fresh keyboard or keyboard-focus message, a touch or a gamepad. On a frame with none of
/// these they would do nothing, so the set runs only under [`raw_input_activity`]. Readers of
/// routed or deferred input, such as a world tap's Use press after its finger lifts, stay out.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RawInputReaders;

/// Advances only this condition's cursor, leaving downstream readers independent.
fn fresh<M: bevy::prelude::Message>(cursor: &mut MessageCursor<M>, messages: &Messages<M>) -> bool {
    let unread = !cursor.is_empty(messages);
    cursor.clear(messages);
    unread
}

#[derive(Default)]
struct ActivityCursors {
    keyboard: MessageCursor<KeyboardInput>,
    focus: MessageCursor<KeyboardFocusLost>,
    #[cfg(not(target_arch = "wasm32"))]
    buttons: MessageCursor<MouseButtonInput>,
    #[cfg(not(target_arch = "wasm32"))]
    wheel: MessageCursor<MouseWheel>,
    #[cfg(not(target_arch = "wasm32"))]
    touch: MessageCursor<TouchInput>,
    #[cfg(not(target_arch = "wasm32"))]
    ime: MessageCursor<bevy::window::Ime>,
}

/// The raw input a frame can carry, read without consuming any of it.
#[derive(SystemParam)]
pub struct RawInput<'w, 's> {
    cursors: Local<'s, std::cell::RefCell<ActivityCursors>>,
    keys: Option<Res<'w, ButtonInput<KeyCode>>>,
    mouse: Option<Res<'w, ButtonInput<MouseButton>>>,
    keyboard: Option<Res<'w, Messages<KeyboardInput>>>,
    focus_lost: Option<Res<'w, Messages<KeyboardFocusLost>>>,
    touches: Option<Res<'w, Touches>>,
    gamepads: Query<'w, 's, (), With<Gamepad>>,
}

impl RawInput<'_, '_> {
    /// Whether this frame carries raw input: a key or mouse button changed state, a keyboard or
    /// keyboard-focus message is unread, a touch is down or just ended, or a gamepad is
    /// connected. A missing input resource counts as input, so harnesses without one run every
    /// reader.
    pub fn active(&self) -> bool {
        fn changed<T: Copy + Eq + std::hash::Hash + Send + Sync>(buttons: &ButtonInput<T>) -> bool {
            buttons.get_just_pressed().next().is_some()
                || buttons.get_just_released().next().is_some()
        }
        // Advance both even when a simultaneous button edge already woke this frame.
        let mut cursors = self.cursors.borrow_mut();
        let keyboard = self
            .keyboard
            .as_deref()
            .is_none_or(|m| fresh(&mut cursors.keyboard, m));
        let focus = self
            .focus_lost
            .as_deref()
            .is_none_or(|m| fresh(&mut cursors.focus, m));
        keyboard
            || focus
            || self.keys.as_deref().is_none_or(changed)
            || self.mouse.as_deref().is_none_or(changed)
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

/// Raw pointer messages that can outlive the button state an earlier screen already cleared.
#[derive(SystemParam)]
pub struct PointerMessages<'w> {
    buttons: Option<Res<'w, Messages<MouseButtonInput>>>,
    wheel: Option<Res<'w, Messages<MouseWheel>>>,
}

impl PointerMessages<'_> {
    /// Wake even closed screens so they discard edges before a later screen can read them.
    pub fn buffered(&self) -> bool {
        self.buttons
            .as_ref()
            .is_some_and(|events| !events.is_empty())
            || self.wheel.as_ref().is_some_and(|events| !events.is_empty())
    }
}

/// Raw touch messages observed without consuming them.
#[derive(SystemParam)]
pub struct TouchMessages<'w> {
    events: Option<Res<'w, Messages<TouchInput>>>,
}

impl TouchMessages<'_> {
    /// Whether any raw touch input message is buffered this frame.
    pub fn pending(&self) -> bool {
        self.events
            .as_ref()
            .is_some_and(|events| !events.is_empty())
    }
}

/// The device the player is using, whether gameplay or a screen owns input.
#[derive(SystemParam)]
pub struct UsedDevice<'w, 's> {
    focus: Option<Res<'w, ScreenFocus>>,
    gameplay: Option<Res<'w, EffectiveGameplayInputMode>>,
    physical: Option<Res<'w, ConnectedPhysicalDevices>>,
    events: Option<Res<'w, Messages<WindowEvent>>>,
    read: Local<'s, MessageCursor<WindowEvent>>,
    mouse: Local<'s, PhysicalMouse>,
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
    /// Screens own input through the frame they close. Gameplay uses the mobile HUD mode
    /// where available and the routed device elsewhere.
    pub fn mode(&mut self, routed: Option<InputMode>) -> Option<InputMode> {
        self.mode_on(std::env::consts::OS, routed)
    }

    /// [`Self::mode`] for the named platform.
    fn mode_on(&mut self, os: &str, routed: Option<InputMode>) -> Option<InputMode> {
        // Read every frame, so input from before a screen opened never counts under it.
        let used = self.used(os);
        let screen = self
            .focus
            .as_deref()
            .is_some_and(|focus| focus.menu_visible || focus.ui_focused || focus.absorbs_input);
        let was_screen = std::mem::replace(&mut *self.screen, screen);
        let current = if screen || was_screen {
            used
        } else if let Some(mode) = self.gameplay.as_deref() {
            Some(mode.0)
        } else if os == "ios" {
            used
        } else {
            routed
        };
        if os == "ios" {
            let last = current.or(*self.last).unwrap_or(InputMode::Touch);
            *self.last = Some(last);
            return Some(last);
        }
        current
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
                .filter_map(|event| {
                    window_device(event, keyboard, typed_backspace, &mut self.mouse)
                })
                .last()
        });
        let mut deflected = false;
        let mut pressed = false;
        for pad in &self.gamepads {
            deflected |= pad.left_stick().abs().max_element() > STICK_PRESS;
            pressed |= pad.get_just_pressed().next().is_some();
            if deflected && pressed {
                break;
            }
        }
        let steered = !std::mem::replace(&mut *self.deflected, deflected) && deflected;
        window.or((steered || pressed).then_some(InputMode::GamePad))
    }
}

/// Excludes system gestures and the Backspace sent by the iOS touch keyboard.
pub fn physical_key(key: KeyCode, typed_backspace: bool) -> bool {
    match key {
        KeyCode::Unidentified(_) => false,
        KeyCode::Backspace => !typed_backspace,
        _ => true,
    }
}

/// The device behind a window event that shows the player using it.
fn window_device(
    event: &WindowEvent,
    keyboard: bool,
    typed_backspace: bool,
    mouse: &mut PhysicalMouse,
) -> Option<InputMode> {
    match event {
        WindowEvent::TouchInput(touch) if touch.phase == TouchPhase::Started => {
            Some(InputMode::Touch)
        }
        WindowEvent::KeyboardInput(key)
            if keyboard
                && key.state == ButtonState::Pressed
                && !key.repeat
                && physical_key(key.key_code, typed_backspace) =>
        {
            Some(InputMode::KeyboardMouse)
        }
        event if mouse.used(event) => Some(InputMode::KeyboardMouse),
        _ => None,
    }
}

/// Winit repeats the last cursor position with uncaptured button changes.
#[derive(Default)]
pub struct PhysicalMouse(Option<RawCursorMoved>);

impl PhysicalMouse {
    /// Tracks ordered events and counts only motion, presses and scrolling as mouse use.
    pub fn used(&mut self, event: &WindowEvent) -> bool {
        match event {
            WindowEvent::CursorMoved(moved) => {
                self.0.replace(moved.clone()).as_ref() != Some(moved)
            }
            WindowEvent::CursorLeft(left)
                if self
                    .0
                    .as_ref()
                    .is_some_and(|last| last.window == left.window) =>
            {
                self.0 = None;
                false
            }
            WindowEvent::MouseWheel(_) => true,
            WindowEvent::MouseButtonInput(input) => input.state == ButtonState::Pressed,
            _ => false,
        }
    }
}

/// Hidden desktop menus relinquish their captures once, then wake for an edge, screen,
/// death, focus change or IME commit. Mouse look alone stays in the gameplay input path.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
pub fn menu_input_due(
    input: RawInput,
    pointer: PointerMessages,
    touch: TouchMessages,
    menu: Res<crate::menu::MenuRuntime>,
    ui: Option<Res<crate::ui_resources::UiRuntimeResource>>,
    player: Res<client_state::PlayerRuntime>,
    focus: Option<Res<client_state::CursorFocus>>,
    consent: Option<Res<client_state::ConsentInput>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    ime: Option<Res<Messages<bevy::window::Ime>>>,
    mut settled: Local<bool>,
) -> bool {
    use bevy::prelude::DetectChanges;
    use client_ui::ui_runtime::scene_stack::{Scene, SceneHost};
    let active = input.active();
    let mut cursors = input.cursors.borrow_mut();
    let pointer_or_ime = pointer
        .buttons
        .as_deref()
        .is_some_and(|m| fresh(&mut cursors.buttons, m))
        | pointer
            .wheel
            .as_deref()
            .is_some_and(|m| fresh(&mut cursors.wheel, m))
        | touch
            .events
            .as_deref()
            .is_some_and(|m| fresh(&mut cursors.touch, m))
        | ime.as_deref().is_some_and(|m| fresh(&mut cursors.ime, m));
    let quiet = !launcher::TOUCH_PRIMARY
        && !menu.is_visible()
        && !active
        && !pointer_or_ime
        && !consent.is_some_and(|consent| consent.0)
        && focus.is_none_or(|focus| focus.available())
        && windows
            .single()
            .is_ok_and(|window| window.focused && !window.ime_enabled)
        && ui.is_some_and(|ui| {
            !ui.is_changed()
                && ui.local_player_alive() != Some(false)
                && ((*settled && !player.is_changed() && !menu.is_changed())
                    || ui.input_scene(&player, SceneHost::of(Some(&*menu), &ui)) == Scene::Gameplay)
        });
    !std::mem::replace(&mut *settled, quiet) || !quiet
}

#[cfg(test)]
mod tests;
