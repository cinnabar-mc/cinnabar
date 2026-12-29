//! Physical key and pointer observations retained while personal panels consume input.

use super::{POINTER_BUTTONS, PhysicalControls, pointer_button};
use bevy::{
    input::{ButtonState, keyboard::KeyboardInput, mouse::MouseButtonInput},
    math::Vec2,
    prelude::{ButtonInput, Entity, KeyCode, Messages, MouseButton, Window},
    window::WindowEvent,
};

impl PhysicalControls {
    /// Discards queued edges when no granted control owner is active.
    pub(super) fn discard_pending(
        &mut self,
        keyboard: Option<&Messages<KeyboardInput>>,
        mouse: Option<&Messages<MouseButtonInput>>,
    ) {
        if let Some(events) = keyboard {
            self.keys.clear(events);
        }
        if let Some(events) = mouse {
            self.mouse.clear(events);
        }
        self.left_held = false;
        self.held_keys.clear();
        self.held_seeded = false;
        self.panel_pointer_active = false;
    }

    /// Adopts keys already down at attachment as held, without producing press edges.
    pub(super) fn seed_held<'a>(&mut self, pressed: impl Iterator<Item = &'a KeyCode>) {
        if std::mem::replace(&mut self.held_seeded, true) {
            return;
        }
        for key in pressed.filter(|key| !matches!(key, KeyCode::Unidentified(_))) {
            self.track_held(format!("{key:?}"), true);
        }
    }

    /// Tracks held keys from events, since reserved keys are reset out of the shared input state.
    pub(super) fn track_held(&mut self, key: String, pressed: bool) {
        // Keep the complete physical set so keys beyond the wire cap become visible
        // when earlier keys release, without waiting for another press.
        match (pressed, self.held_keys.binary_search(&key)) {
            (true, Err(index)) => self.held_keys.insert(index, key),
            (false, Ok(index)) => {
                self.held_keys.remove(index);
            }
            _ => {}
        }
    }

    /// Projects the stable physical-name order under the shared wire cap.
    pub(super) fn held_sample(&self) -> Vec<String> {
        self.held_keys
            .iter()
            .take(mod_api::MAX_CONTROL_KEYS)
            .cloned()
            .collect()
    }

    /// Observes same-window pointer edges without consuming ordinary gameplay buttons.
    pub(super) fn pointer_edges(
        &mut self,
        events: Option<&Messages<MouseButtonInput>>,
        buttons: Option<&ButtonInput<MouseButton>>,
        window: Entity,
        focused: bool,
    ) -> Vec<String> {
        let mut pressed = Vec::new();
        let previous =
            POINTER_BUTTONS.map(|(_, name)| self.held_keys.iter().any(|key| key == name));
        let mut down = previous;
        if let Some(events) = events {
            for event in self.mouse.read(events) {
                if event.window != window {
                    continue;
                }
                let Some(index) = pointer_button(event.button) else {
                    continue;
                };
                let next = event.state == ButtonState::Pressed;
                if next && !down[index] && focused && pressed.len() < mod_api::MAX_CONTROL_KEYS {
                    pressed.push(POINTER_BUTTONS[index].1.to_owned());
                }
                down[index] = next;
            }
        } else {
            down = Default::default();
            if let Some(buttons) = buttons {
                for index in buttons
                    .get_pressed()
                    .filter_map(|button| pointer_button(*button))
                {
                    down[index] = true;
                }
                for (index, (_, name)) in POINTER_BUTTONS.iter().enumerate() {
                    if focused
                        && buttons
                            .get_just_pressed()
                            .any(|button| pointer_button(*button) == Some(index))
                    {
                        pressed.push((*name).to_owned());
                    }
                }
            }
        }
        self.left_held = down[0];
        for (index, (_, name)) in POINTER_BUTTONS.iter().enumerate() {
            if down[index] != previous[index] {
                self.track_held((*name).into(), down[index]);
            }
        }
        pressed
    }

    /// Positions of the last primary press and its release, including a release from
    /// a drag started last frame. Ignore moves that do not drive this window's cursor.
    pub(super) fn primary_positions(
        &mut self,
        ordered: Option<&Messages<WindowEvent>>,
        window: Entity,
        state: &Window,
        follows: impl Fn(usize) -> bool,
    ) -> (Option<Vec2>, Option<Vec2>) {
        let end = state.cursor_position();
        let mut at = std::mem::replace(&mut self.cursor, end);
        // A press needs the live position. Only a drag can use the last point before exit.
        self.last_inside = at.or(self.last_inside);
        let mut moved = false;
        let mut press = None;
        let mut release = None;
        let Some(events) = ordered else {
            return (end, None);
        };
        for (event, id) in self.pointer.read_with_id(events) {
            match event {
                WindowEvent::CursorMoved(event) if event.window == window && follows(id.id) => {
                    let scale = f64::from(state.scale_factor());
                    at = Some((event.physical_position / scale).as_vec2());
                    self.last_inside = at;
                    moved = true;
                }
                WindowEvent::CursorLeft(event) if event.window == window && follows(id.id) => {
                    at = None;
                    moved = true;
                }
                WindowEvent::MouseButtonInput(event)
                    if event.window == window && event.button == MouseButton::Left =>
                {
                    if event.state == ButtonState::Pressed {
                        press = Some(at);
                        release = None;
                    } else if press.is_some() || self.left_held {
                        release = release.or(self.last_inside);
                    }
                }
                _ => {}
            }
        }
        // A touch or an unordered sample already placed the cursor.
        if moved {
            (press.unwrap_or(end), release)
        } else {
            (end, None)
        }
    }

    /// Remembers input ownership independently of guest reload or quarantine.
    pub(super) fn finish_panel(
        &mut self,
        open: bool,
        focused: bool,
        absorbed: bool,
        captured: bool,
    ) -> bool {
        if !focused || absorbed {
            self.restore_capture = false;
        }
        if open && !self.panel_owned {
            self.restore_capture = captured;
        }
        let restore = !open && self.panel_owned && self.restore_capture && focused && !absorbed;
        self.panel_owned = open;
        if !open {
            self.restore_capture = false;
        }
        restore
    }

    /// Tracks accepted focused panel gestures, separating interruption from a normal release.
    pub(super) fn focused_pointer_sample(
        &mut self,
        open: bool,
        focused: bool,
        absorbed: bool,
        cursor: bool,
        pressed: bool,
    ) -> (bool, bool) {
        let accepting = open && focused && !absorbed && cursor;
        let cancelled = self.panel_pointer_active && !accepting;
        self.panel_pointer_active =
            accepting && self.left_held && (self.panel_pointer_active || pressed);
        (self.panel_pointer_active, cancelled)
    }

    /// Reads Shift from the single physical key owner after UI-reserved keys were consumed.
    pub(super) fn shift_held(&self, focused: bool) -> bool {
        focused
            && self
                .held_keys
                .iter()
                .any(|key| matches!(key.as_str(), "ShiftLeft" | "ShiftRight"))
    }
}
