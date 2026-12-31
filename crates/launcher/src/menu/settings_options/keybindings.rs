//! Desktop key remapping uses the same physical controls as the gameplay router.

#[cfg(test)]
use super::EXTRA_KEYS;
use super::{
    BindingId, SettingsOptions,
    bindings::{
        ALL_KEYBOARD_EXTRAS, BINDINGS, EXTRA_GAMEPAD, GAMEPAD_BINDINGS, KEY_BINDINGS, LATE_DEFAULTS,
    },
    control_bindings::{
        GAMEPAD_OFFSET, UNBOUND_CONTROL, decode_control, encode_control, is_gamepad,
    },
    full_keyboard,
};
use semantic_input::{
    Action, ActionBinding, ControlSettings, InputChord, InputContext, PhysicalControl,
};

/// Marks a saved gamepad row; the rest of its name is the binding's own.
pub(super) const GAMEPAD_KEY_PREFIX: &str = "gamepad:";

pub const DEBUG_OVERLAY_KEY: &str = BindingId::DebugOverlay.name();
pub const PLAYER_LIST_KEY: &str = BindingId::PlayerList.name();

/// Vanilla's "Open Notification" binding name.
pub const OPEN_NOTIFICATION_KEY: &str = BindingId::InteractWithToast.name();

/// Labels for client controls that have no installed language-pack entry.
pub fn custom_key_label(name: &str) -> Option<&'static str> {
    BindingId::from_name(name)?.definition().label
}

/// Whether the row saved as `name` may hold `control`. Menus act on Menu Cancel before they
/// hit-test a press, so on the left button it would leave nothing clickable.
pub(super) fn row_accepts(name: &str, control: PhysicalControl) -> bool {
    row_id(name) != Some(BindingId::MenuCancel) || control != PhysicalControl::MouseButton(1)
}

/// An edit to one action's keyboard and mouse row, as the Controls settings make it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyBindingChange {
    Assign(PhysicalControl),
    Unbind,
    Reset,
}

/// Why a keyboard and mouse row edit was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyBindingRejected {
    /// The action has no remappable keyboard and mouse row.
    NoKeyboardRow,
    /// The Controls settings refuse this edit, such as a gamepad control or an invalid set.
    Refused,
}

impl SettingsOptions {
    /// Applies a keyboard and mouse row edit for a remappable action through the same rules
    /// as the Controls settings. Returns whether the saved bindings changed, so repeating an
    /// applied edit is a no-op; a refused edit leaves the bindings unchanged.
    pub fn change_action_key(
        &mut self,
        action: Action,
        change: KeyBindingChange,
    ) -> Result<bool, KeyBindingRejected> {
        let index = BindingId::from_action(action)
            .and_then(|id| id.row(false))
            .ok_or(KeyBindingRejected::NoKeyboardRow)?;
        let before = self.keys.clone();
        // Assignment always replaces the row, as a Controls remap does, so default alternatives
        // such as a second modifier key are dropped; repeating it leaves the keys unchanged.
        let accepted = match change {
            KeyBindingChange::Assign(control) => self.remap(index, control),
            KeyBindingChange::Unbind => self.unbind_key(index),
            KeyBindingChange::Reset => self.reset_key(index),
        };
        if !accepted {
            return Err(KeyBindingRejected::Refused);
        }
        Ok(self.keys != before)
    }

    /// Captures active yielding defaults before a remap can change their conflicts.
    fn active_late_defaults(&self) -> [(Action, Option<PhysicalControl>); LATE_DEFAULTS.len()] {
        LATE_DEFAULTS.map(|action| {
            let index = KEY_BINDINGS
                .iter()
                .position(|(candidate, _)| *candidate == action)
                .expect("late defaults belong to the keyboard layout");
            (action, self.key_control(index))
        })
    }

    /// Legacy layouts can suppress new defaults; interactive edits retain active actions.
    fn preserve_late_defaults(
        &mut self,
        previous: [(Action, Option<PhysicalControl>); LATE_DEFAULTS.len()],
    ) -> [Option<&'static str>; LATE_DEFAULTS.len()] {
        let mut inserted = [None; LATE_DEFAULTS.len()];
        for (index, (action, control)) in previous.into_iter().enumerate() {
            if self.default_yields(action)
                && let Some(control) = control
            {
                let id = BindingId::from_action(action).expect("registered late default");
                let code = encode_control(control).expect("resolved controls have persisted codes");
                let name = self.keyboard_name(id);
                self.keys.insert(name.to_owned(), code);
                inserted[index] = Some(name);
            }
        }
        inserted
    }

    /// Lets an untouched late default yield to a conflicting saved keyboard control.
    fn default_yields(&self, action: Action) -> bool {
        if !LATE_DEFAULTS.contains(&action) {
            return false;
        }
        let id = BindingId::from_action(action).expect("registered late default");
        if self.keys.contains_key(self.keyboard_name(id)) {
            return false;
        }
        let defaults = ControlSettings::builtin();
        defaults
            .bindings()
            .iter()
            .find(|binding| binding.action == action)
            .is_some_and(|binding| self.saved_rows_on(binding.chord.control).next().is_some())
    }

    /// The saved rows, other than command macros, holding `control` on its own device.
    fn saved_rows_on(&self, control: PhysicalControl) -> impl Iterator<Item = (&String, u16)> {
        self.keys
            .iter()
            .filter(move |(name, code)| {
                self.layout(is_gamepad(control)).contains(name)
                    && !super::command_macros::is_macro(name)
                    && decode_control(**code) == Some(control)
            })
            .map(|(name, code)| (name, *code))
    }

    /// Resolves a settings row to its persisted name and optional semantic action.
    pub(super) fn binding(
        &self,
        index: usize,
    ) -> Option<(&'static str, Option<Action>, Option<PhysicalControl>)> {
        if let Some(index) = index.checked_sub(GAMEPAD_OFFSET) {
            let name = gamepad_row_names().get(index)?.as_str();
            if let Some((action, _)) = GAMEPAD_BINDINGS.get(index) {
                return Some((name, Some(*action), None));
            }
            let (row, control) = EXTRA_GAMEPAD.get(index.checked_sub(GAMEPAD_BINDINGS.len())?)?;
            return Some((
                name,
                BindingId::from_name(row)?.definition().action,
                *control,
            ));
        }
        if index >= full_keyboard::FIRST && !self.full_keyboard() {
            return None;
        }
        let (key, fallback) = if let Some((_, name)) = KEY_BINDINGS.get(index) {
            (*name, None)
        } else {
            let (name, control) =
                ALL_KEYBOARD_EXTRAS.get(index.checked_sub(KEY_BINDINGS.len())?)?;
            (*name, Some(*control))
        };
        let id = BindingId::from_name(key)?;
        let name = self.keyboard_name(id);
        let fallback = full_keyboard::default_code(name).map_or(fallback, decode_control);
        Some((name, id.definition().action, fallback))
    }

    /// Reads the persisted device binding, falling back to the gameplay router's defaults.
    pub fn key_control(&self, index: usize) -> Option<PhysicalControl> {
        let control = self.row_control(index)?;
        let gamepad = index >= GAMEPAD_OFFSET;
        // Imported layouts can bypass remapping. Never drop an item on a swap press.
        if BindingId::Drop.row(gamepad) == Some(index)
            && self.row_control(BindingId::SwapOffhand.row(gamepad)?) == Some(control)
        {
            return None;
        }
        Some(control)
    }

    /// Resolves one row before checking for a shared Drop and Swap control.
    fn row_control(&self, index: usize) -> Option<PhysicalControl> {
        let (name, action, fallback) = self.binding(index)?;
        if self.keys.get(name) == Some(&UNBOUND_CONTROL) {
            return None;
        }
        if action.is_some_and(|action| self.default_yields(action)) {
            return None;
        }
        // Layouts saved before a yielding row existed can hold its default on another action.
        if row_id(name).is_some_and(|id| id.definition().yields_control())
            && !self.keys.contains_key(name)
            && fallback.is_some_and(|default| self.saved_rows_on(default).next().is_some())
        {
            return None;
        }
        self.keys
            .get(name)
            .and_then(|code| decode_control(*code))
            .filter(|control| is_gamepad(*control) == (index >= GAMEPAD_OFFSET))
            .or(fallback)
            .or_else(|| default_controls(index, action, name).next())
            .map(|control| self.swap_gamepad_control(control))
    }

    /// Compares the whole device row before applying global button swaps.
    pub fn key_modified(&self, index: usize) -> bool {
        let Some((name, action, fallback)) = self.binding(index) else {
            return false;
        };
        let mut defaults = default_controls(index, action, name);
        let primary = fallback.or_else(|| defaults.next());
        self.key_control(index) != primary.map(|control| self.swap_gamepad_control(control))
            || self.keys.contains_key(name)
                && (row_id(name).is_some_and(|id| {
                    id.definition().secondary.is_some() || id == BindingId::LookCenter
                }) || defaults.any(|control| Some(control) != primary))
    }

    /// Reads a registered UI action through the settings grid's remapping table.
    ///
    /// ```compile_fail
    /// let options = launcher::menu::settings_options::SettingsOptions::default();
    /// options.named_key_control("key.inventory");
    /// ```
    pub fn named_key_control(&self, id: BindingId) -> Option<PhysicalControl> {
        self.key_control(id.row(false)?)
    }

    /// Keeps secondary defaults until an explicit remap replaces the key list.
    pub fn secondary_key_control(&self, id: BindingId) -> Option<PhysicalControl> {
        self.alternate_keys(id).next()
    }

    /// Saves a mapping only if the complete gameplay binding set remains valid. A control taken
    /// from a yielding row, such as Menu Cancel, leaves that row unassigned.
    pub fn remap(&mut self, index: usize, control: PhysicalControl) -> bool {
        let Some((name, _, _)) = self.binding(index) else {
            return false;
        };
        if is_gamepad(control) != (index >= GAMEPAD_OFFSET) || !row_accepts(name, control) {
            return false;
        }
        let Some(code) = encode_control(self.swap_gamepad_control(control)) else {
            return false;
        };
        let gamepad = index >= GAMEPAD_OFFSET;
        let assigning_swap = BindingId::SwapOffhand.row(gamepad) == Some(index);
        let taken: Vec<_> = BINDINGS
            .iter()
            .filter(|definition| {
                definition.yields_control() || assigning_swap && definition.id == BindingId::Drop
            })
            .filter_map(|definition| definition.id.row(gamepad))
            .filter(|row| *row != index && self.row_control(*row) == Some(control))
            .filter_map(|row| Some(self.binding(row)?.0))
            .collect();
        let active_defaults = self.active_late_defaults();
        let previous = self.keys.insert(name.to_owned(), code);
        let inserted_defaults = self.preserve_late_defaults(active_defaults);
        if self.controls().is_err() {
            for name in inserted_defaults.into_iter().flatten() {
                self.keys.remove(name);
            }
            match previous {
                Some(code) => {
                    self.keys.insert(name.to_owned(), code);
                }
                None => {
                    self.keys.remove(name);
                }
            }
            return false;
        }
        for name in taken {
            self.keys.insert(name.to_owned(), UNBOUND_CONTROL);
        }
        true
    }

    /// Clears one action's keyboard and mouse assignments, preserving the gamepad layout.
    pub fn unbind_key(&mut self, index: usize) -> bool {
        if index >= GAMEPAD_OFFSET {
            return false;
        }
        let Some((name, _, _)) = self.binding(index) else {
            return false;
        };
        let previous_defaults = self.active_late_defaults();
        self.keys.insert(name.to_owned(), UNBOUND_CONTROL);
        for (action, control) in previous_defaults {
            if control.is_none() {
                let id = BindingId::from_action(action).expect("registered late default");
                let name = self.keyboard_name(id);
                self.keys.entry(name.to_owned()).or_insert(UNBOUND_CONTROL);
            }
        }
        true
    }

    /// Restores one action's default control while preserving other remaps.
    pub fn reset_key(&mut self, index: usize) -> bool {
        let Some((name, action, fallback)) = self.binding(index) else {
            return false;
        };
        let mut active_defaults = self.active_late_defaults();
        if let Some((_, control)) = active_defaults
            .iter_mut()
            .find(|(candidate, _)| Some(*candidate) == action)
        {
            *control = Self::default().key_control(index);
        }
        let previous = self.keys.remove(name);
        let displaced = fallback
            .map(|default| self.unassign_saved_rows_on(name, default))
            .unwrap_or_default();
        let inserted_defaults = self.preserve_late_defaults(active_defaults);
        if self.controls().is_err() {
            for name in inserted_defaults.into_iter().flatten() {
                self.keys.remove(name);
            }
            self.keys.extend(displaced);
            if let Some(previous) = previous {
                self.keys.insert(name.to_owned(), previous);
            }
            return false;
        }
        true
    }

    /// Returns the displaced entries so a refused reset can restore them.
    fn unassign_saved_rows_on(
        &mut self,
        name: &str,
        control: PhysicalControl,
    ) -> Vec<(String, u16)> {
        let reset = row_id(name);
        let take_all = reset.is_some_and(|id| id.definition().yields_control());
        let displaced: Vec<_> = self
            .saved_rows_on(control)
            .filter(|(other, _)| {
                take_all
                    || reset == Some(BindingId::Drop)
                        && row_id(other) == Some(BindingId::SwapOffhand)
            })
            .map(|(name, code)| (name.clone(), code))
            .collect();
        for (name, _) in &displaced {
            self.keys.insert(name.clone(), UNBOUND_CONTROL);
        }
        displaced
    }

    /// Rebuilds and validates the gameplay bindings before handing them to the router.
    pub fn controls(&self) -> Result<ControlSettings, semantic_input::BindingError> {
        let original = ControlSettings::builtin();
        let mut bindings = original.bindings().to_vec();
        for action in LATE_DEFAULTS {
            if self.default_yields(action) {
                bindings.retain(|binding| binding.action != action);
            }
        }
        for index in self.keyboard_rows().chain(super::reset::binding_rows(true)) {
            let Some((name, Some(action), _)) = self.binding(index) else {
                continue;
            };
            let saved = self.keys.get(name).copied();
            let Some(code) = saved.or_else(|| full_keyboard::default_code(name)) else {
                continue;
            };
            let control = decode_control(code);
            if control.is_none() && code != UNBOUND_CONTROL {
                continue;
            }
            let mut replaced = false;
            bindings.retain_mut(|binding| {
                if !belongs_to_row(binding, index, Some(action)) {
                    return true;
                }
                let Some(control) = control else {
                    return false;
                };
                if replaced {
                    return false;
                }
                binding.chord.control = control;
                replaced = true;
                true
            });
            if !replaced && let Some(control) = control {
                bindings.push(ActionBinding {
                    action,
                    context: InputContext::Gameplay,
                    chord: InputChord {
                        control,
                        modifiers: Default::default(),
                    },
                });
            }
        }
        if self.full_keyboard() {
            for control in self.alternate_keys(BindingId::LookCenter) {
                bindings.push(ActionBinding {
                    action: Action::LookCenter,
                    context: InputContext::Gameplay,
                    chord: InputChord {
                        control,
                        modifiers: Default::default(),
                    },
                });
            }
        }
        for binding in &mut bindings {
            binding.chord.control = self.swap_gamepad_control(binding.chord.control);
        }
        ControlSettings::new(
            bindings,
            original.mouse_sensitivity,
            original.gamepad_look_sensitivity,
            original.touch_look_sensitivity,
            original.invert_mouse_y,
            original.invert_gamepad_y,
            original.gamepad_move_deadzone,
            original.gamepad_look_deadzone,
        )
    }
}

/// Matches only the gameplay bindings replaced by an edit of this device row.
fn belongs_to_row(binding: &ActionBinding, index: usize, action: Option<Action>) -> bool {
    binding.context == InputContext::Gameplay
        && Some(binding.action) == action
        && is_gamepad(binding.chord.control) == (index >= GAMEPAD_OFFSET)
        && !matches!(
            binding.chord.control,
            PhysicalControl::MouseAxis(_) | PhysicalControl::TouchControl(_)
        )
}

/// Yields the primary and alternate controls supplied by the input router.
fn default_controls(
    index: usize,
    action: Option<Action>,
    name: &str,
) -> impl Iterator<Item = PhysicalControl> {
    let shared = full_keyboard::default_code(name).is_none();
    ControlSettings::builtin()
        .bindings()
        .iter()
        .filter(move |binding| shared && belongs_to_row(binding, index, action))
        .map(|binding| binding.chord.control)
}

/// Returns the common binding ID for either device's saved name.
fn row_id(name: &str) -> Option<BindingId> {
    BindingId::from_name(
        name.strip_prefix(GAMEPAD_KEY_PREFIX)
            .or_else(|| name.strip_prefix(full_keyboard::PREFIX))
            .unwrap_or(name),
    )
}

/// Persisted names of the gamepad rows, [`GAMEPAD_KEY_PREFIX`] before each row's name, in row order.
fn gamepad_row_names() -> &'static [String] {
    static NAMES: std::sync::LazyLock<Box<[String]>> = std::sync::LazyLock::new(|| {
        GAMEPAD_BINDINGS
            .iter()
            .map(|(_, name)| *name)
            .chain(EXTRA_GAMEPAD.iter().map(|(name, _)| *name))
            .map(|name| format!("{GAMEPAD_KEY_PREFIX}{name}"))
            .collect()
    });
    &NAMES
}

impl SettingsOptions {
    /// Uses the most recently observed layout label, falling back to the physical name.
    pub fn key_name(&self, control: PhysicalControl) -> String {
        if let PhysicalControl::KeyboardUsage(usage) = control
            && let Some(label) = self.key_labels.get(&usage)
        {
            return label.clone();
        }
        key_name(control)
    }

    /// Records a printable layout character without changing any saved binding.
    pub fn set_key_label(&mut self, usage: u16, text: &str) {
        if !matches!(usage, 0x04..=0x27 | 0x2d..=0x38 | 0x64) {
            return;
        }
        let mut chars = text.chars();
        let Some(character) = chars.next() else {
            return;
        };
        if chars.next().is_some() || character.is_control() || character.is_whitespace() {
            return;
        }
        self.key_labels.insert(usage, text.to_uppercase());
    }
}

/// Displays a physical keyboard, mouse or gamepad control without a layout label.
pub fn key_name(control: PhysicalControl) -> String {
    match control {
        PhysicalControl::KeyboardUsage(code @ 0x04..=0x1d) => {
            char::from(b'A' + (code - 4) as u8).to_string()
        }
        PhysicalControl::KeyboardUsage(code @ 0x1e..=0x26) => (code - 0x1d).to_string(),
        PhysicalControl::KeyboardUsage(0x27) => "0".to_owned(),
        PhysicalControl::KeyboardUsage(0x2b) => "Tab".to_owned(),
        PhysicalControl::KeyboardUsage(0x2c) => "Space".to_owned(),
        PhysicalControl::KeyboardUsage(0xe0) => "Left Control".to_owned(),
        PhysicalControl::KeyboardUsage(0xe1) => "Left Shift".to_owned(),
        PhysicalControl::KeyboardUsage(code @ 0x3a..=0x45) => format!("F{}", code - 0x39),
        PhysicalControl::KeyboardUsage(0x39) => "Caps Lock".to_owned(),
        PhysicalControl::KeyboardUsage(0x46) => "Print Screen".to_owned(),
        PhysicalControl::KeyboardUsage(0x47) => "Scroll Lock".to_owned(),
        PhysicalControl::KeyboardUsage(0x48) => "Pause".to_owned(),
        PhysicalControl::KeyboardUsage(0x31) => "\\".to_owned(),
        PhysicalControl::KeyboardUsage(0x4b) => "Page Up".to_owned(),
        PhysicalControl::KeyboardUsage(0x4d) => "End".to_owned(),
        PhysicalControl::KeyboardUsage(0x4e) => "Page Down".to_owned(),
        PhysicalControl::KeyboardUsage(0x4f) => "Right Arrow".to_owned(),
        PhysicalControl::KeyboardUsage(0x50) => "Left Arrow".to_owned(),
        PhysicalControl::KeyboardUsage(0x51) => "Down Arrow".to_owned(),
        PhysicalControl::KeyboardUsage(0x52) => "Up Arrow".to_owned(),
        PhysicalControl::KeyboardUsage(0x53) => "Num Lock".to_owned(),
        PhysicalControl::KeyboardUsage(0x54) => "Numpad /".to_owned(),
        PhysicalControl::KeyboardUsage(0x55) => "Numpad *".to_owned(),
        PhysicalControl::KeyboardUsage(0x56) => "Numpad -".to_owned(),
        PhysicalControl::KeyboardUsage(0x57) => "Numpad +".to_owned(),
        PhysicalControl::KeyboardUsage(0x58) => "Numpad Enter".to_owned(),
        PhysicalControl::KeyboardUsage(0x62) => "Numpad 0".to_owned(),
        PhysicalControl::KeyboardUsage(0x63) => "Numpad .".to_owned(),
        PhysicalControl::KeyboardUsage(0x64) => "Intl Backslash".to_owned(),
        PhysicalControl::KeyboardUsage(0x65) => "Context Menu".to_owned(),
        PhysicalControl::KeyboardUsage(0x67) => "Numpad =".to_owned(),
        PhysicalControl::KeyboardUsage(0x85) => "Numpad ,".to_owned(),
        PhysicalControl::KeyboardUsage(code @ 0x59..=0x61) => format!("Numpad {}", code - 0x58),
        PhysicalControl::KeyboardUsage(code @ 0x68..=0x73) => format!("F{}", code - 0x5b),
        PhysicalControl::MouseButton(button) => format!("Mouse {button}"),
        PhysicalControl::KeyboardUsage(code) => format!("Key {code:02X}"),
        PhysicalControl::GamepadButton(0) => "A".to_owned(),
        PhysicalControl::GamepadButton(1) => "B".to_owned(),
        PhysicalControl::GamepadButton(2) => "Y".to_owned(),
        PhysicalControl::GamepadButton(3) => "X".to_owned(),
        PhysicalControl::GamepadButton(4) => "LB".to_owned(),
        PhysicalControl::GamepadButton(5) => "RB".to_owned(),
        PhysicalControl::GamepadButton(8) => "LS".to_owned(),
        PhysicalControl::GamepadButton(9) => "RS".to_owned(),
        PhysicalControl::GamepadButton(11) => "D-pad Up".to_owned(),
        PhysicalControl::GamepadButton(12) => "D-pad Down".to_owned(),
        PhysicalControl::GamepadButton(13) => "D-pad Left".to_owned(),
        PhysicalControl::GamepadButton(14) => "D-pad Right".to_owned(),
        PhysicalControl::GamepadAxis { axis: 4, .. } => "LT".to_owned(),
        PhysicalControl::GamepadAxis { axis: 5, .. } => "RT".to_owned(),
        _ => String::new(),
    }
}

#[cfg(test)]
#[path = "overlay_binding_tests.rs"]
mod overlay_binding_tests;

#[cfg(test)]
#[path = "unbound_tests.rs"]
mod unbound_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_defaults_and_row_names_match_their_sources() {
        assert_eq!(ControlSettings::builtin(), &ControlSettings::default());
        for (index, (_, name)) in GAMEPAD_BINDINGS.iter().enumerate() {
            assert_eq!(gamepad_row_names()[index], format!("gamepad:{name}"));
        }
        for (index, (name, _)) in EXTRA_GAMEPAD.iter().enumerate() {
            assert_eq!(
                gamepad_row_names()[GAMEPAD_BINDINGS.len() + index],
                format!("gamepad:{name}")
            );
        }
        assert_eq!(
            gamepad_row_names().len(),
            GAMEPAD_BINDINGS.len() + EXTRA_GAMEPAD.len()
        );
    }

    /// Bindings resolve from the saved settings on every read, so an edit applies the next frame.
    #[test]
    fn remaps_and_unbinds_resolve_on_the_next_read() {
        let mut settings = SettingsOptions::default();
        let pad = BindingId::PickItem.row(true).unwrap();
        let key = BindingId::PickItem.row(false).unwrap();
        assert!(settings.remap(pad, PhysicalControl::GamepadButton(9)));
        assert_eq!(
            settings.key_control(pad),
            Some(PhysicalControl::GamepadButton(9))
        );
        assert!(settings.remap(key, PhysicalControl::KeyboardUsage(0x15)));
        assert_eq!(
            settings.named_key_control(BindingId::PickItem),
            Some(PhysicalControl::KeyboardUsage(0x15))
        );
        assert!(settings.unbind_key(key));
        assert_eq!(settings.named_key_control(BindingId::PickItem), None);
        assert!(settings.reset_key(key));
        assert_eq!(
            settings.named_key_control(BindingId::PickItem),
            SettingsOptions::default().named_key_control(BindingId::PickItem)
        );
    }

    /// Taking Menu Cancel's control unassigns it, and it stays unassigned after the action moves on.
    #[test]
    fn remapping_an_action_onto_menu_cancel_unassigns_it() {
        let mut settings = SettingsOptions::default();
        let hotbar = BindingId::Hotbar4.row(false).unwrap();
        let back = settings.named_key_control(BindingId::MenuCancel).unwrap();
        assert!(settings.remap(hotbar, back));
        assert_eq!(settings.key_control(hotbar), Some(back));
        assert_eq!(settings.named_key_control(BindingId::MenuCancel), None);
        assert!(settings.remap(hotbar, PhysicalControl::KeyboardUsage(0x15)));
        assert_eq!(settings.named_key_control(BindingId::MenuCancel), None);
    }

    /// Menu Cancel's own control and other buttons leave the row bound.
    #[test]
    fn other_remaps_keep_menu_cancel() {
        let mut settings = SettingsOptions::default();
        let back = settings.named_key_control(BindingId::MenuCancel).unwrap();
        let hotbar = BindingId::Hotbar4.row(false).unwrap();
        assert!(settings.remap(hotbar, PhysicalControl::KeyboardUsage(0x15)));
        assert_eq!(
            settings.named_key_control(BindingId::MenuCancel),
            Some(back)
        );
        let cancel = BindingId::MenuCancel.row(false).unwrap();
        assert!(settings.remap(cancel, back));
        assert_eq!(
            settings.named_key_control(BindingId::MenuCancel),
            Some(back)
        );
    }

    /// A layout saved before Menu Cancel existed keeps its action on the button.
    #[test]
    fn saved_action_on_menu_cancels_default_keeps_the_button() {
        let back = SettingsOptions::default()
            .named_key_control(BindingId::MenuCancel)
            .unwrap();
        let mut settings = SettingsOptions::default();
        settings.keys.insert(
            BindingId::Hotbar4.name().to_owned(),
            encode_control(back).unwrap(),
        );
        assert_eq!(settings.named_key_control(BindingId::MenuCancel), None);
        assert_eq!(settings.named_key_control(BindingId::Hotbar4), Some(back));
    }

    /// Resetting Menu Cancel restores its button over the action holding it, across a reload.
    #[test]
    fn resetting_menu_cancel_takes_its_default_back_from_another_action() {
        let mut settings = SettingsOptions::default();
        let hotbar = BindingId::Hotbar4.row(false).unwrap();
        let cancel = BindingId::MenuCancel.row(false).unwrap();
        let back = settings.named_key_control(BindingId::MenuCancel).unwrap();
        assert!(settings.remap(hotbar, back));
        assert!(settings.reset_key(cancel));
        assert_eq!(
            settings.named_key_control(BindingId::MenuCancel),
            Some(back)
        );
        assert_eq!(settings.key_control(hotbar), None);
        let loaded = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(loaded.named_key_control(BindingId::MenuCancel), Some(back));
        assert_eq!(loaded.key_control(hotbar), None);
        assert!(loaded.stored_bindings_valid());
    }

    /// The off-hand swap takes vanilla's F and controller X without colliding with another row.
    #[test]
    fn offhand_swap_defaults_to_unshared_controls() {
        let settings = SettingsOptions::default();
        for (gamepad, control) in [
            (false, PhysicalControl::KeyboardUsage(0x09)),
            (true, PhysicalControl::GamepadButton(3)),
        ] {
            let swap = BindingId::SwapOffhand.row(gamepad).unwrap();
            assert_eq!(settings.key_control(swap), Some(control));
            let holders: Vec<_> = BINDINGS
                .iter()
                .filter_map(|binding| binding.id.row(gamepad))
                .filter(|row| settings.key_control(*row) == Some(control))
                .collect();
            assert_eq!(holders, [swap]);
        }
    }

    /// A saved action keeps the swap's control on its own device only.
    #[test]
    fn saved_action_on_the_offhand_swaps_default_keeps_the_control() {
        for gamepad in [false, true] {
            let swap = BindingId::SwapOffhand.row(gamepad).unwrap();
            let other = BindingId::SwapOffhand.row(!gamepad).unwrap();
            let inventory = BindingId::Inventory.row(gamepad).unwrap();
            let defaults = SettingsOptions::default();
            let control = defaults.key_control(swap).unwrap();
            let mut settings = SettingsOptions::default();
            assert!(settings.remap(inventory, control));
            let name = BindingId::SwapOffhand.name();
            settings.keys.remove(name);
            settings.keys.remove(&format!("{GAMEPAD_KEY_PREFIX}{name}"));
            let loaded = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
            assert_eq!(loaded.key_control(inventory), Some(control));
            assert_eq!(loaded.key_control(swap), None);
            assert_eq!(loaded.key_control(other), defaults.key_control(other));
        }
    }

    /// Remapping onto the swap's control unassigns it, and its reset takes the control back.
    #[test]
    fn remap_and_reset_move_the_offhand_swaps_control_on_each_device() {
        for gamepad in [false, true] {
            let mut settings = SettingsOptions::default();
            let swap = BindingId::SwapOffhand.row(gamepad).unwrap();
            let inventory = BindingId::Inventory.row(gamepad).unwrap();
            let control = settings.key_control(swap).unwrap();
            assert!(settings.remap(inventory, control));
            assert_eq!(settings.key_control(swap), None);
            assert!(settings.reset_key(swap));
            let loaded = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
            assert_eq!(loaded.key_control(swap), Some(control));
            assert_eq!(loaded.key_control(inventory), None);
            assert!(loaded.stored_bindings_valid());
        }
    }

    #[test]
    fn swap_displaces_drop_until_drop_takes_its_control_back() {
        for gamepad in [false, true] {
            let swap = BindingId::SwapOffhand.row(gamepad).unwrap();
            let drop = BindingId::Drop.row(gamepad).unwrap();
            let other = BindingId::Drop.row(!gamepad).unwrap();
            let mut settings = SettingsOptions::default();
            let control = settings.key_control(drop).unwrap();
            let untouched = settings.key_control(other);
            assert!(settings.remap(swap, control));
            let mut loaded =
                SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
            assert_eq!(loaded.key_control(swap), Some(control));
            assert_eq!(loaded.key_control(drop), None);
            assert_eq!(loaded.key_control(other), untouched);
            assert!(loaded.reset_key(swap));
            assert_eq!(loaded.key_control(drop), None);
            assert!(loaded.remap(swap, control));
            assert!(loaded.reset_key(drop));
            assert_eq!(loaded.key_control(drop), Some(control));
            assert_eq!(loaded.key_control(swap), None);
        }
    }

    #[test]
    fn saved_duplicate_drop_and_swap_bindings_only_swap() {
        let mut settings = SettingsOptions::default();
        let mouse = PhysicalControl::MouseButton(5);
        for id in [BindingId::Drop, BindingId::SwapOffhand] {
            settings
                .keys
                .insert(id.name().into(), encode_control(mouse).unwrap());
        }
        let mut loaded = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(
            loaded.named_key_control(BindingId::SwapOffhand),
            Some(mouse)
        );
        assert_eq!(loaded.named_key_control(BindingId::Drop), None);
        assert!(loaded.remap(BindingId::Drop.row(false).unwrap(), mouse));
        assert_eq!(loaded.named_key_control(BindingId::Drop), Some(mouse));
        assert_eq!(loaded.named_key_control(BindingId::SwapOffhand), None);
    }

    /// Resetting another action leaves a Menu Cancel the player already gave up unassigned.
    #[test]
    fn resetting_an_action_keeps_menu_cancel_unassigned() {
        let mut settings = SettingsOptions::default();
        let hotbar = BindingId::Hotbar4.row(false).unwrap();
        let back = settings.named_key_control(BindingId::MenuCancel).unwrap();
        assert!(settings.remap(hotbar, back));
        assert!(settings.reset_key(hotbar));
        assert_eq!(settings.named_key_control(BindingId::MenuCancel), None);
    }

    #[test]
    fn controller_pick_remap_creates_a_semantic_binding() {
        let mut settings = SettingsOptions::default();
        let row = BindingId::PickItem.row(true).unwrap();
        for button in [9, 14] {
            assert!(settings.remap(row, PhysicalControl::GamepadButton(button)));
            let controls = settings.controls().unwrap();
            let picks: Vec<_> = controls
                .bindings()
                .iter()
                .filter(|binding| {
                    binding.context == InputContext::Gameplay
                        && binding.action == Action::PickItem
                        && is_gamepad(binding.chord.control)
                })
                .collect();
            assert_eq!(picks.len(), 1);
            assert_eq!(
                picks[0].chord.control,
                PhysicalControl::GamepadButton(button)
            );
            assert!(controls.bindings().iter().any(|binding| {
                binding.action == Action::PickItem
                    && binding.chord.control == PhysicalControl::MouseButton(3)
            }));
            let mut router = semantic_input::SemanticInputRouter::default();
            router.replace_bindings(controls).unwrap();
            for (index, pressed) in [false, true, true, false, true].into_iter().enumerate() {
                let activity_sequence = index as u64 + 1;
                router
                    .route(semantic_input::DeviceFrame {
                        keyboard_mouse: Some(semantic_input::KeyboardMouseFrame {
                            activity_sequence: 1,
                            ..Default::default()
                        }),
                        desktop_events: Some(Default::default()),
                        controllers: vec![semantic_input::ControllerFrame {
                            device_id: 1,
                            activity_sequence,
                            buttons: if pressed { vec![button] } else { vec![] },
                            ..Default::default()
                        }],
                        ..Default::default()
                    })
                    .unwrap();
                let snapshot = router.finalize().unwrap();
                let phase = snapshot.phases[Action::PickItem as usize];
                assert_eq!(phase.pressed, pressed && index != 2);
                assert!(!phase.held);
                if pressed {
                    assert_eq!(snapshot.input_mode, semantic_input::InputMode::GamePad);
                    assert!(snapshot.ordered.is_none());
                }
            }
        }
        assert!(settings.reset_key(row));
        assert!(
            !settings
                .controls()
                .unwrap()
                .bindings()
                .iter()
                .any(|binding| {
                    binding.action == Action::PickItem && is_gamepad(binding.chord.control)
                })
        );
    }

    #[test]
    fn fake_azerty_layout_labels_preserve_saved_bindings() {
        let mut settings = SettingsOptions::default();
        let row = KEY_BINDINGS
            .iter()
            .position(|(action, _)| *action == semantic_input::Action::Hotbar1)
            .unwrap();
        assert!(settings.remap(row, PhysicalControl::KeyboardUsage(0x14)));
        let saved = serde_json::to_value(&settings).unwrap();
        for (usage, character, expected) in [
            (0x14, "a", "A"),
            (0x04, "q", "Q"),
            (0x1a, "z", "Z"),
            (0x1d, "w", "W"),
            (0x1f, "é", "É"),
            (0x1e, "&", "&"),
            (0x33, "m", "M"),
        ] {
            settings.set_key_label(usage, character);
            assert_eq!(
                settings.key_name(PhysicalControl::KeyboardUsage(usage)),
                expected
            );
        }
        assert_eq!(serde_json::to_value(&settings).unwrap(), saved);
        let loaded: SettingsOptions = serde_json::from_value(saved).unwrap();
        assert_eq!(loaded.key_control(row), settings.key_control(row));
        assert_eq!(loaded.controls().unwrap(), settings.controls().unwrap());
        assert_eq!(loaded.key_name(PhysicalControl::KeyboardUsage(0x14)), "Q");
    }

    #[test]
    fn layout_labels_update_and_leave_named_controls_unchanged() {
        let mut settings = SettingsOptions::default();
        let q = PhysicalControl::KeyboardUsage(0x14);
        assert_eq!(settings.key_name(q), "Q");
        settings.set_key_label(0x14, "a");
        assert_eq!(settings.key_name(q), "A");
        settings.set_key_label(0x14, "q");
        assert_eq!(settings.key_name(q), "Q");
        for text in ["", "\n", " ", "ab"] {
            settings.set_key_label(0x14, text);
            assert_eq!(settings.key_name(q), "Q");
        }
        for (usage, text, expected) in [
            (0x2c, " ", "Space"),
            (0x59, "1", "Numpad 1"),
            (0xe1, "a", "Left Shift"),
        ] {
            settings.set_key_label(usage, text);
            assert_eq!(
                settings.key_name(PhysicalControl::KeyboardUsage(usage)),
                expected
            );
        }
        assert_eq!(
            settings.key_name(PhysicalControl::MouseButton(1)),
            "Mouse 1"
        );
        assert_eq!(
            settings.key_name(PhysicalControl::KeyboardUsage(0xff)),
            "Key FF"
        );
    }

    #[test]
    fn additional_keyboard_usages_have_readable_names() {
        for (usage, expected) in [
            (0x2b, "Tab"),
            (0x39, "Caps Lock"),
            (0x46, "Print Screen"),
            (0x47, "Scroll Lock"),
            (0x48, "Pause"),
            (0x53, "Num Lock"),
            (0x54, "Numpad /"),
            (0x55, "Numpad *"),
            (0x56, "Numpad -"),
            (0x57, "Numpad +"),
            (0x58, "Numpad Enter"),
            (0x59, "Numpad 1"),
            (0x5a, "Numpad 2"),
            (0x5b, "Numpad 3"),
            (0x5c, "Numpad 4"),
            (0x5d, "Numpad 5"),
            (0x5e, "Numpad 6"),
            (0x5f, "Numpad 7"),
            (0x60, "Numpad 8"),
            (0x61, "Numpad 9"),
            (0x62, "Numpad 0"),
            (0x63, "Numpad ."),
            (0x64, "Intl Backslash"),
            (0x65, "Context Menu"),
            (0x67, "Numpad ="),
            (0x68, "F13"),
            (0x69, "F14"),
            (0x6a, "F15"),
            (0x6b, "F16"),
            (0x6c, "F17"),
            (0x6d, "F18"),
            (0x6e, "F19"),
            (0x6f, "F20"),
            (0x70, "F21"),
            (0x71, "F22"),
            (0x72, "F23"),
            (0x73, "F24"),
            (0x85, "Numpad ,"),
        ] {
            assert_eq!(key_name(PhysicalControl::KeyboardUsage(usage)), expected);
        }
    }
}
