//! Device-specific bindings share the physical control codes used by gameplay.

#[cfg(test)]
use super::BindingId;
use super::SettingId;
use super::bindings::EXTRA_KEYS;
#[cfg(test)]
use super::bindings::{EXTRA_GAMEPAD, GAMEPAD_BINDINGS};
use super::keybindings::row_accepts;
use semantic_input::{AxisDirection, PhysicalControl};

/// Persisted empty assignment; an absent entry instead selects the default binding.
pub const UNBOUND_CONTROL: u16 = 0;

pub const GAMEPAD_OFFSET: usize = 0x8000;
/// Keeps keyboard and gamepad bindings in disjoint persisted code ranges.
pub fn encode_control(control: PhysicalControl) -> Option<u16> {
    match control {
        PhysicalControl::KeyboardUsage(code) if (0x04..=0xe7).contains(&code) => Some(code),
        PhysicalControl::MouseButton(button) if (1..=8).contains(&button) => {
            Some(0x100 + u16::from(button))
        }
        PhysicalControl::GamepadButton(button) if button <= 31 => Some(0x200 + u16::from(button)),
        PhysicalControl::GamepadAxis {
            axis: axis @ 4..=5,
            direction: AxisDirection::Positive,
        } => Some(0x300 + u16::from(axis)),
        _ => None,
    }
}

/// Rejects persisted controls the desktop capture path cannot produce.
pub fn decode_control(code: u16) -> Option<PhysicalControl> {
    match code {
        0x04..=0xe7 => Some(PhysicalControl::KeyboardUsage(code)),
        0x101..=0x108 => Some(PhysicalControl::MouseButton((code - 0x100) as u8)),
        0x200..=0x21f => Some(PhysicalControl::GamepadButton((code - 0x200) as u8)),
        0x304..=0x305 => Some(PhysicalControl::GamepadAxis {
            axis: (code - 0x300) as u8,
            direction: AxisDirection::Positive,
        }),
        _ => None,
    }
}

/// Identifies gamepad controls without treating the movement sticks as remappable buttons.
pub fn is_gamepad(control: PhysicalControl) -> bool {
    matches!(
        control,
        PhysicalControl::GamepadButton(_) | PhysicalControl::GamepadAxis { .. }
    )
}

/// The emoticon that names a gamepad control in vanilla's server text.
fn gamepad_emoticon(control: PhysicalControl) -> Option<&'static str> {
    Some(match control {
        PhysicalControl::GamepadButton(0) => "xbox_face_button_down",
        PhysicalControl::GamepadButton(1) => "xbox_face_button_right",
        PhysicalControl::GamepadButton(2) => "xbox_face_button_up",
        PhysicalControl::GamepadButton(3) => "xbox_face_button_left",
        PhysicalControl::GamepadButton(4) => "xbox_bumper_left",
        PhysicalControl::GamepadButton(5) => "xbox_bumper_right",
        PhysicalControl::GamepadButton(8) => "xbox_stick_left",
        PhysicalControl::GamepadButton(9) => "xbox_stick_right",
        PhysicalControl::GamepadButton(11) => "xbox_dpad_up",
        PhysicalControl::GamepadButton(12) => "xbox_dpad_down",
        PhysicalControl::GamepadButton(13) => "xbox_dpad_left",
        PhysicalControl::GamepadButton(14) => "xbox_dpad_right",
        PhysicalControl::GamepadAxis { axis: 4, .. } => "xbox_trigger_left",
        PhysicalControl::GamepadAxis { axis: 5, .. } => "xbox_trigger_right",
        _ => return None,
    })
}

/// The emoticon, without its colons, that vanilla's server text uses for a mouse button or
/// gamepad control, or `None` for controls it names with text.
pub fn control_emoticon(control: PhysicalControl) -> Option<&'static str> {
    match control {
        PhysicalControl::MouseButton(1) => Some("mouse_left_button"),
        PhysicalControl::MouseButton(2) => Some("mouse_right_button"),
        PhysicalControl::MouseButton(3) => Some("mouse_middle_button"),
        _ => gamepad_emoticon(control),
    }
}

impl super::SettingsOptions {
    /// Imports a keyboard layout as one validated batch, so swapped keys do not conflict midway.
    pub fn import_keyboard_bindings(
        &mut self,
        bindings: &std::collections::BTreeMap<String, Option<PhysicalControl>>,
    ) -> usize {
        let mut candidate = self.clone();
        let mut accepted = 0;
        for (name, control) in bindings {
            if !super::KEY_BINDINGS.iter().any(|(_, key)| *key == name)
                && !EXTRA_KEYS.iter().any(|(key, _)| *key == name)
            {
                continue;
            }
            let code = match control {
                None => UNBOUND_CONTROL,
                Some(control) if !is_gamepad(*control) && row_accepts(name, *control) => {
                    match encode_control(*control) {
                        Some(code) => code,
                        None => continue,
                    }
                }
                _ => continue,
            };
            candidate.keys.insert(name.clone(), code);
            accepted += 1;
        }
        if !candidate.stored_bindings_valid() {
            return bindings.len();
        }
        *self = candidate;
        bindings.len() - accepted
    }

    /// Applies the vanilla A/B and X/Y physical-button swaps after resolving a binding.
    pub fn swap_gamepad_control(&self, control: PhysicalControl) -> PhysicalControl {
        let PhysicalControl::GamepadButton(button) = control else {
            return control;
        };
        let button = match button {
            0 | 1 if self.value(SettingId::SwapGamepadAbButtons) != 0 => 1 - button,
            2 | 3 if self.value(SettingId::SwapGamepadXyButtons) != 0 => 5 - button,
            _ => button,
        };
        PhysicalControl::GamepadButton(button)
    }
}

#[cfg(test)]
mod emote_tests {
    use super::*;

    #[test]
    fn legacy_supplemental_rows_keep_saved_drop_and_screenshot_bindings() {
        let loaded = super::super::SettingsOptions::decode(
            br#"{"keys":{"key.drop":69,"key.screenshot":70}}"#,
        )
        .unwrap();
        let base = super::super::KEY_BINDINGS.len();
        assert_eq!(
            loaded.key_control(base + 3),
            Some(PhysicalControl::KeyboardUsage(69))
        );
        assert_eq!(
            loaded.key_control(base + 5),
            Some(PhysicalControl::KeyboardUsage(70))
        );
        assert_eq!(
            loaded.named_key_control(BindingId::Emote),
            Some(PhysicalControl::KeyboardUsage(0x05))
        );
    }

    #[test]
    fn native_emote_gamepad_default_and_device_remapping_survive_reload() {
        let row = EXTRA_GAMEPAD
            .iter()
            .position(|(name, _)| *name == "key.emote")
            .unwrap();
        let index = GAMEPAD_OFFSET + GAMEPAD_BINDINGS.len() + row;
        let mut settings = super::super::SettingsOptions::default();
        assert_eq!(
            settings.key_control(index),
            Some(PhysicalControl::GamepadButton(13))
        );
        assert!(settings.remap(index, PhysicalControl::GamepadButton(9)));
        let mut loaded =
            super::super::SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(
            loaded.key_control(index),
            Some(PhysicalControl::GamepadButton(9))
        );
        assert_eq!(
            loaded.named_key_control(BindingId::Emote),
            Some(PhysicalControl::KeyboardUsage(0x05))
        );
        assert!(loaded.reset_key(index));
        assert_eq!(
            loaded.key_control(index),
            Some(PhysicalControl::GamepadButton(13))
        );
    }
}
