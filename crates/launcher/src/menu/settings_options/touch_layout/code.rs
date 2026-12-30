//! Compact offline codes for sharing a touch setup.

use super::{TouchLayout, TouchSetup};
use crate::menu::settings_options::touch_control_mode::TOUCH_CONTROL_MODES;
use ui::mod_touch::TOUCH_CONTROL_SCALE;

// Version 1 reserves these bit positions for the lifetime of the code.
const CONTROLS: [&str; 11] = [
    "joystick",
    "dpad",
    "jump",
    "sneak",
    "sprint",
    "attack",
    "use",
    "menu",
    "chat",
    "utilities",
    "gyro_pause",
];
// The first ten placements precede the two mode bits. Later controls follow both.
const MODE_SHIFT: usize = 10;
const MODE_BITS: usize = 2;
const MODE_MASK: u16 = ((1 << MODE_BITS) - 1) << MODE_SHIFT;
const _: () = assert!(TOUCH_CONTROL_MODES.len() <= 1 << MODE_BITS);
const _: () = assert!(CONTROLS.len() + MODE_BITS <= u16::BITS as usize);

/// Keeps the original v1 mode and placement bits stable as new controls are appended.
fn control_bit(index: usize) -> u16 {
    1 << if index < MODE_SHIFT {
        index
    } else {
        index + MODE_BITS
    }
}

const VERSION: u8 = 1;
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const HEADER: usize = 3;
/// Bytes per placed control: x, y and scale.
const RECORD: usize = 3;
const CHECKSUM: usize = 1;
const MAX_SYMBOLS: usize = ((HEADER + RECORD * CONTROLS.len() + CHECKSUM) * 8).div_ceil(5);
const GROUP: usize = 5;

const SEPARATORS: usize = (MAX_SYMBOLS - 1) / GROUP;
/// Maximum pasted code length, including the displayed separators and spaces.
pub const MAX_TOUCH_CODE_BYTES: usize = MAX_SYMBOLS + 2 * SEPARATORS;

/// Errors safe to present beside a layout code input.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum TouchCodeError {
    #[error("Check the layout code and try again.")]
    Invalid,
    #[error("This code needs a different version of Cinnabar.")]
    Version,
}

impl TouchSetup {
    /// Encodes built-in control placements and mode as a compact, case-insensitive offline code.
    pub fn share_code(&self) -> String {
        let mut bytes = vec![VERSION, 0, 0];
        let mut flags = u16::from(self.mode) << MODE_SHIFT;
        let [min, max] = TOUCH_CONTROL_SCALE;
        for (index, name) in CONTROLS.into_iter().enumerate() {
            if let Some(position) = self.layout.position(name) {
                flags |= control_bit(index);
                bytes.extend(position.map(unit_byte));
                bytes.push(unit_byte((self.layout.scale(name) - min) / (max - min)));
            }
        }
        bytes[1..HEADER].copy_from_slice(&flags.to_le_bytes());
        bytes.push(checksum(&bytes));
        let mut code = String::with_capacity(MAX_TOUCH_CODE_BYTES);
        let mut bits = 0;
        let mut pending = 0u16;
        let mut symbols = 0usize;
        let mut write = |index| {
            if symbols > 0 && symbols.is_multiple_of(GROUP) {
                code.push('-');
            }
            code.push(char::from(ALPHABET[index]));
            symbols += 1;
        };
        for byte in bytes {
            pending = (pending << 8) | u16::from(byte);
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                write(usize::from((pending >> bits) & 31));
            }
        }
        if bits > 0 {
            write(usize::from((pending << (5 - bits)) & 31));
        }
        code
    }

    /// Validates the complete frame before building an import draft.
    pub fn from_share_code(code: &str) -> Result<Self, TouchCodeError> {
        use TouchCodeError::{Invalid, Version};
        let code = code.trim();
        if code.len() > MAX_TOUCH_CODE_BYTES {
            return Err(Invalid);
        }
        let mut bytes = Vec::with_capacity((code.len() * 5) / 8);
        let mut bits = 0;
        let mut pending = 0u16;
        for letter in code.bytes().filter(|byte| !matches!(byte, b'-' | b' ')) {
            let letter = match letter.to_ascii_uppercase() {
                b'O' => b'0',
                b'I' | b'L' => b'1',
                letter => letter,
            };
            let symbol = ALPHABET
                .iter()
                .position(|&byte| byte == letter)
                .ok_or(Invalid)?;
            pending = (pending << 5) | symbol as u16;
            bits += 5;
            if bits >= 8 {
                bits -= 8;
                bytes.push((pending >> bits) as u8);
            }
        }
        if bits >= 5 || pending & ((1 << bits) - 1) != 0 {
            return Err(Invalid);
        }
        let (&check, body) = bytes.split_last().ok_or(Invalid)?;
        if body.len() < HEADER || checksum(body) != check {
            return Err(Invalid);
        }
        if body[0] != VERSION {
            return Err(Version);
        }
        let flags = u16::from_le_bytes([body[1], body[2]]);
        let mode = (flags & MODE_MASK) >> MODE_SHIFT;
        let mask = flags & !MODE_MASK;
        if usize::from(mode) >= TOUCH_CONTROL_MODES.len()
            || u32::from(flags) >= 1 << (CONTROLS.len() + MODE_BITS)
            || body.len() != HEADER + RECORD * mask.count_ones() as usize
        {
            return Err(Invalid);
        }
        let mut layout = TouchLayout::default();
        let [min, max] = TOUCH_CONTROL_SCALE;
        let (records, _) = body[HEADER..].as_chunks::<RECORD>();
        let mut records = records.iter();
        for (index, name) in CONTROLS.into_iter().enumerate() {
            if mask & control_bit(index) != 0 {
                let &[x, y, scale] = records.next().expect("validated placement count");
                let position = [x, y].map(|v| f32::from(v) / 255.);
                let scale = if scale == unit_byte((1. - min) / (max - min)) {
                    1.
                } else {
                    min + (max - min) * f32::from(scale) / 255.
                };
                layout.set_scaled(name, position, scale);
            }
        }
        Ok(Self {
            layout,
            mode: mode as u8,
        })
    }
}

fn unit_byte(value: f32) -> u8 {
    (value * 255.).round() as u8
}

fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |mut crc, &byte| {
        crc ^= byte;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc & 0x80 == 0 { 0 } else { 0x07 };
        }
        crc
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_crosshair_code_keeps_its_mode_and_gains_an_optional_ratchet() {
        // Version 1, Jump at bottom left and Utilities at top right, both at factory scale.
        let legacy = "0420M-07Z6F-ZG0CV-Y";
        let mut setup = TouchSetup::from_share_code(legacy).unwrap();
        assert_eq!(
            setup.control_mode(),
            semantic_input::TouchControlMode::Crosshair
        );
        assert_eq!(setup.layout.position("jump"), Some([0., 1.]));
        assert_eq!(setup.layout.position("utilities"), Some([1., 0.]));
        assert_eq!(setup.layout.position("gyro_pause"), None);
        assert_eq!(setup.share_code(), legacy);
        setup.layout.set_scaled("gyro_pause", [1., 1.], 2.);
        let encoded = setup.share_code();
        assert_ne!(encoded, legacy);
        assert_eq!(TouchSetup::from_share_code(&encoded).unwrap(), setup);
    }

    #[test]
    fn portable_codes_round_trip_every_control_and_leave_mod_data_out() {
        let mut setup = TouchSetup {
            mode: 2,
            ..Default::default()
        };
        for name in CONTROLS {
            setup.layout.set_scaled(name, [0.13, 1.], 2.3);
        }
        let code = setup.share_code();
        setup.layout.set("mod-private", [0., 1.]);
        assert_eq!(setup.share_code(), code);
        assert_eq!(code.len(), MAX_SYMBOLS + SEPARATORS);
        assert!(TouchSetup::from_share_code(&code.replace('-', "- ")).is_ok());
        let decoded = TouchSetup::from_share_code(&code.to_lowercase()).unwrap();
        assert_eq!(decoded.mode, setup.mode);
        assert_eq!(decoded.share_code(), code);
        assert_eq!(decoded.layout.position("mod-private"), None);
        for name in CONTROLS {
            let [x, y] = decoded.layout.position(name).unwrap();
            assert!((x - 0.13).abs() <= 0.002);
            assert_eq!(y, 1.);
            assert!((decoded.layout.scale(name) - 2.3).abs() < 0.006);
        }
    }

    /// A renamed or new placeable control must reach the code, under a new version if needed.
    #[test]
    fn every_placeable_control_has_a_code_bit() {
        let document = serde_json::from_slice(assets::TOUCH_LAYOUT).unwrap();
        let mut authored = std::collections::BTreeSet::new();
        super::super::control_names(&document, &mut authored);
        for fixed in [
            "look",
            "emote",
            "debug_overlay",
            "player_list",
            "dismiss_utilities",
        ] {
            assert!(authored.remove(fixed), "{fixed}");
        }
        let shared: std::collections::BTreeSet<_> = CONTROLS.into_iter().collect();
        assert_eq!(authored, shared);
    }

    #[test]
    fn rejects_corruption_trailing_bits_and_overlong_input() {
        let code = TouchSetup::default().share_code();
        assert_eq!(
            TouchSetup::from_share_code(&code),
            Ok(TouchSetup::default())
        );
        let changed = format!("Z{}", &code[1..]);
        for bad in [
            changed,
            format!("{code}0"),
            code[..code.len() - 1].into(),
            "A".repeat(MAX_TOUCH_CODE_BYTES + 1),
        ] {
            assert_eq!(
                TouchSetup::from_share_code(&bad),
                Err(TouchCodeError::Invalid)
            );
        }
    }
}
