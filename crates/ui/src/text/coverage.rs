//! Whether one named face can draw a whole label, which decides its backup face.

use assets::{CompiledFontCatalog, is_private_use_glyph};

use super::{invisible::is_invisible, parse::NormalizedChars};

/// Reports whether `face` has every character of `text`, formatting codes and controls aside.
/// A trailing `§` formats nothing and counts as text.
/// `line_feed` says whether the native face has that character, which no catalog records.
/// `fallback` says whether the face's fallback chain completes it, as it does a shipped
/// substitute for a native face. A pack's face has only its own glyphs, and spaces.
/// Private-use glyphs come from the default font's sheets, so they never count through the chain.
pub fn face_draws_text(
    face: &CompiledFontCatalog,
    line_feed: bool,
    fallback: bool,
    text: &str,
) -> bool {
    let mut characters = NormalizedChars::new(text).map(|(_, character)| character);
    while let Some(character) = characters.next() {
        let drawn = match character {
            '§' if characters.next().is_some() => true,
            '\n' => line_feed,
            ' ' => true,
            _ if is_invisible(character) => true,
            _ => face.covers(character, fallback && !is_private_use_glyph(character)),
        };
        if !drawn {
            return false;
        }
    }
    true
}

/// Whether `text` draws any glyph once formatting codes, spaces and invisible characters are
/// set aside. A trailing `§` formats nothing and counts as text.
pub fn has_visible_text(text: &str) -> bool {
    let mut characters = NormalizedChars::new(text).map(|(_, character)| character);
    while let Some(character) = characters.next() {
        let formatting = character == '§' && characters.next().is_some();
        if !formatting && !character.is_whitespace() && !is_invisible(character) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::has_visible_text;

    #[test]
    fn formatting_and_blank_characters_are_not_visible_text() {
        for blank in ["", " ", "§r", "§l§a \u{a0}", "\u{200b}\n§r"] {
            assert!(!has_visible_text(blank), "{blank:?}");
        }
        for visible in ["Night Vision", "§rx", "§", "\u{e100}"] {
            assert!(has_visible_text(visible), "{visible:?}");
        }
    }
}
