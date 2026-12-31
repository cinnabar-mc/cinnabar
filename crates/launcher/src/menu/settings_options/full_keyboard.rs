//! Full keyboard has its own assignments, including for keys shared with the ordinary layout.

use super::{
    BindingId, SettingId, SettingsOptions,
    bindings::{
        ALL_KEYBOARD_EXTRAS, BINDINGS, DeviceRow, EXTRA_GAMEPAD, GAMEPAD_BINDINGS, KEY_BINDINGS,
    },
    control_bindings::{
        GAMEPAD_OFFSET, UNBOUND_CONTROL, decode_control, encode_control, is_gamepad,
    },
    reset::binding_rows,
};
use semantic_input::PhysicalControl;

pub(super) const PREFIX: &str = "full:";

/// The camera and hotbar rows precede the common keyboard controls in the full layout.
pub(super) const FIRST: usize = BindingId::LookUpSlight.row(false).unwrap();

impl SettingsOptions {
    /// Whether the keyboard layout with look and item cycling controls is selected.
    pub fn full_keyboard(&self) -> bool {
        self.value(SettingId::FullKeyboardGameplay) != 0
    }

    /// Gives edits of the same action in each keyboard layout distinct saved names.
    pub(super) fn keyboard_name(&self, id: BindingId) -> &'static str {
        static NAMES: std::sync::LazyLock<Box<[String]>> = std::sync::LazyLock::new(|| {
            BINDINGS
                .iter()
                .map(|row| format!("{PREFIX}{}", row.name))
                .collect()
        });
        if self.full_keyboard() {
            &NAMES[id as usize]
        } else {
            id.name()
        }
    }

    /// Keyboard rows in display order, with stable indices for remap and search actions.
    pub(super) fn keyboard_rows(&self) -> impl Iterator<Item = usize> + use<> {
        let end = if self.full_keyboard() {
            binding_rows(false).end
        } else {
            FIRST
        };
        (FIRST..end).chain(0..FIRST)
    }

    /// The active device's rows and their language keys for settings and search.
    pub fn binding_labels(
        &self,
        gamepad: bool,
    ) -> impl Iterator<Item = (usize, &'static str)> + use<> {
        let keyboard = self.keyboard_rows().filter(move |_| !gamepad).map(|row| {
            let name = if row < KEY_BINDINGS.len() {
                KEY_BINDINGS[row].1
            } else {
                ALL_KEYBOARD_EXTRAS[row - KEY_BINDINGS.len()].0
            };
            (row, name)
        });
        let pad = GAMEPAD_BINDINGS
            .iter()
            .map(|(_, name)| *name)
            .chain(EXTRA_GAMEPAD.iter().map(|(name, _)| *name))
            .enumerate()
            .map(|(row, name)| (GAMEPAD_OFFSET + row, name));
        keyboard.chain(pad.filter(move |_| gamepad))
    }

    /// Validates stored controls with the same device rules as interactive remapping.
    pub fn stored_bindings_valid(&self) -> bool {
        let mut other = self.clone();
        other.set(
            SettingId::FullKeyboardGameplay.index(),
            i32::from(!self.full_keyboard()),
        );
        self.layout_valid() && other.layout_valid()
    }

    /// Checks one layout even when another is selected in the saved file.
    fn layout_valid(&self) -> bool {
        self.controls().is_ok()
            && self.keyboard_rows().chain(binding_rows(true)).all(|index| {
                let Some((name, _, _)) = self.binding(index) else {
                    return true;
                };
                let Some(code) = self.keys.get(name) else {
                    return true;
                };
                *code == UNBOUND_CONTROL
                    || decode_control(*code)
                        .is_some_and(|control| is_gamepad(control) == (index >= GAMEPAD_OFFSET))
            })
    }

    /// Secondary default keys disappear together when the player replaces a row.
    pub fn alternate_keys(&self, id: BindingId) -> impl Iterator<Item = PhysicalControl> + use<> {
        let defaults = if self.keys.contains_key(self.keyboard_name(id)) {
            [None, None]
        } else if id == BindingId::LookCenter && self.full_keyboard() {
            [
                Some(PhysicalControl::KeyboardUsage(0x4d)),
                Some(PhysicalControl::KeyboardUsage(0x31)),
            ]
        } else {
            [id.definition().secondary, None]
        };
        defaults.into_iter().flatten()
    }
}

/// Overrides for the shared rows. Tab belongs to effects here, leaving Player List unassigned.
pub(super) fn default_code(name: &str) -> Option<u16> {
    use BindingId::*;
    let id = BindingId::from_name(name.strip_prefix(PREFIX)?)?;
    Some(match id {
        Attack => 0x14,
        PickItem => 0x1b,
        Use => 0x08,
        Drop => 0x1d,
        Inventory => 0x06,
        MobEffects => 0x2b,
        MenuCancel => 0x13,
        PlayerList => UNBOUND_CONTROL,
        _ => {
            let Some(DeviceRow::Extra(_, Some(key))) = id.definition().keyboard else {
                return None;
            };
            return encode_control(key);
        }
    })
}
