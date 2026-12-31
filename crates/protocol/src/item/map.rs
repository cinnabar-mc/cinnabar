//! Map identity retained in an item's user data.

use super::{decode_extra_nbt, read_u16_le, root_tag};

/// Root byte marking a map that shows players.
pub(super) const DISPLAY_PLAYERS: &[u8] = b"map_display_players";

/// Reads the signed map identity from a decoded root compound.
fn map_id_from_nbt(nbt: &[u8]) -> Option<i64> {
    if let Some(payload) = root_tag(&mut &*nbt, 4, b"map_uuid") {
        return Some(i64::from_le_bytes(payload.get(..8)?.try_into().ok()?));
    }
    let mut payload = root_tag(&mut &*nbt, 8, b"map_uuid")?;
    let length = usize::from(read_u16_le(&mut payload)?);
    map_id_from_decimal(payload.get(..length)?)
}

/// Whether the decoded root compound's display byte is set.
fn displays_players_from_nbt(nbt: &[u8]) -> bool {
    root_tag(&mut &*nbt, 1, DISPLAY_PLAYERS)
        .and_then(|payload| payload.first())
        .is_some_and(|&value| value != 0)
}

/// A map item's saved image identity and whether its decorations are displayed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapItemRef {
    pub id: i64,
    /// The item's `map_display_players` tag, which enables map decorations.
    pub display_players: bool,
}

impl MapItemRef {
    #[must_use]
    pub const fn new(id: i64, display_players: bool) -> Self {
        Self {
            id,
            display_players,
        }
    }
}

/// Reads a map's identity and decoration display flag from a root long or decimal string.
#[must_use]
pub fn item_map(extra_data: &[u8]) -> Option<MapItemRef> {
    let nbt = decode_extra_nbt(extra_data)?;
    Some(MapItemRef::new(
        map_id_from_nbt(nbt)?,
        displays_players_from_nbt(nbt),
    ))
}

/// Reads a signed map identity from a root long or a decimal string.
#[must_use]
pub fn item_map_id(extra_data: &[u8]) -> Option<i64> {
    map_id_from_nbt(decode_extra_nbt(extra_data)?)
}

/// Whether a filled or empty map's user data marks it as one that shows players.
#[must_use]
pub fn item_map_displays_players(extra_data: &[u8]) -> bool {
    decode_extra_nbt(extra_data).is_some_and(displays_players_from_nbt)
}

/// Parses a signed decimal prefix after ASCII whitespace, rejecting missing digits and overflow.
/// Both inventory items and block-entity items use this map identity representation.
#[must_use]
pub fn map_id_from_decimal(mut bytes: &[u8]) -> Option<i64> {
    while bytes
        .first()
        .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c))
    {
        bytes = &bytes[1..];
    }
    let negative = bytes.first() == Some(&b'-');
    if negative || bytes.first() == Some(&b'+') {
        bytes = &bytes[1..];
    }
    let mut digits = bytes
        .iter()
        .copied()
        .take_while(u8::is_ascii_digit)
        .peekable();
    digits.peek()?;
    let mut value = 0i64;
    for digit in digits {
        let digit = i64::from(digit - b'0');
        value = if negative {
            value.checked_mul(10)?.checked_sub(digit)?
        } else {
            value.checked_mul(10)?.checked_add(digit)?
        };
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wraps one typed map identity in an original fixed little-endian item compound.
    fn extra(tag: u8, value: &[u8]) -> Vec<u8> {
        let mut bytes = vec![255, 255, 1, 10, 0, 0, tag, 8, 0];
        bytes.extend_from_slice(b"map_uuid");
        bytes.extend_from_slice(value);
        bytes.push(0);
        bytes
    }

    /// Encodes a string payload without requiring a game pack or server fixture.
    fn string(value: &[u8]) -> Vec<u8> {
        let mut payload = (value.len() as u16).to_le_bytes().to_vec();
        payload.extend_from_slice(value);
        extra(8, &payload)
    }

    #[test]
    fn only_a_set_byte_marks_a_map_that_shows_players() {
        let marked = |tag: u8, value: &[u8]| {
            let name = DISPLAY_PLAYERS;
            let mut bytes = vec![255, 255, 1, 10, 0, 0, tag, name.len() as u8, 0];
            bytes.extend_from_slice(name);
            bytes.extend_from_slice(value);
            bytes.push(0);
            item_map_displays_players(&bytes)
        };
        assert!(marked(1, &[1]));
        assert!(!marked(1, &[0]));
        assert!(!marked(3, &1i32.to_le_bytes()));
        assert!(!item_map_displays_players(&extra(4, &266i64.to_le_bytes())));
        assert!(!item_map_displays_players(&[]));
    }

    #[test]
    fn signed_map_identities_keep_the_entire_long_range() {
        for id in [i64::MIN, -266, -1, 0, 266, i64::MAX] {
            assert_eq!(item_map_id(&extra(4, &id.to_le_bytes())), Some(id));
        }
    }

    #[test]
    fn decimal_map_identities_keep_signed_prefixes_without_overflow() {
        for (source, expected) in [
            ("266", Some(266)),
            (" \t\u{b}+266suffix", Some(266)),
            ("-266\0ignored", Some(-266)),
            ("-9223372036854775808", Some(i64::MIN)),
            ("9223372036854775807", Some(i64::MAX)),
            ("9223372036854775808", None),
            ("-9223372036854775809", None),
            ("", None),
            (" \t-", None),
            ("no digits", None),
        ] {
            assert_eq!(
                item_map_id(&string(source.as_bytes())),
                expected,
                "{source:?}"
            );
        }
    }

    #[test]
    fn map_display_players_tracks_the_byte_tag() {
        // Replace the single root long with a compound carrying both tags.
        let mut with_flag = vec![
            255, 255, 1, 10, 0, 0, 4, 8, 0, b'm', b'a', b'p', b'_', b'u', b'u', b'i', b'd',
        ];
        with_flag.extend_from_slice(&266i64.to_le_bytes());
        with_flag.extend_from_slice(&[1, DISPLAY_PLAYERS.len() as u8, 0]);
        with_flag.extend_from_slice(DISPLAY_PLAYERS);
        with_flag.extend_from_slice(&[1, 0]);
        assert_eq!(item_map(&with_flag), Some(MapItemRef::new(266, true)));
        assert_eq!(item_map_id(&with_flag), Some(266));
        let flag_index = with_flag.len() - 2;
        with_flag[flag_index] = 0;
        assert_eq!(item_map(&with_flag), Some(MapItemRef::new(266, false)));
        let without_flag = extra(4, &266i64.to_le_bytes());
        assert_eq!(item_map(&without_flag), Some(MapItemRef::new(266, false)));
    }

    #[test]
    fn absent_malformed_and_other_typed_ids_do_not_create_a_map() {
        assert_eq!(item_map_id(&[]), None);
        assert_eq!(item_map_id(&extra(3, &266i32.to_le_bytes())), None);
        let complete = extra(4, &266i64.to_le_bytes());
        for end in 0..complete.len() - 1 {
            assert_eq!(item_map_id(&complete[..end]), None, "truncated at {end}");
        }
    }
}
