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

/// Whether `text` has a character `draws` shows, leaving out what no layout asks its font for:
/// formatting codes, line feeds and invisible characters.
/// A trailing `§` formats nothing and counts as text.
pub fn has_visible_text(text: &str, draws: impl Fn(char) -> bool) -> bool {
    let mut characters = NormalizedChars::new(text).map(|(_, character)| character);
    while let Some(character) = characters.next() {
        let drawn = match character {
            '§' if characters.next().is_some() => false,
            '\n' => false,
            _ => !is_invisible(character) && draws(character),
        };
        if drawn {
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
            assert!(
                !has_visible_text(blank, |c| !c.is_whitespace()),
                "{blank:?}"
            );
        }
        for visible in ["Night Vision", "§rx", "§", "\u{e100}"] {
            assert!(
                has_visible_text(visible, |c| !c.is_whitespace()),
                "{visible:?}"
            );
        }
    }

    /// The font decides for spaces and symbols alike, but is never asked for a line feed, a format
    /// code or a zero-width character.
    #[test]
    fn the_font_decides_which_characters_are_visible() {
        for character in [' ', '\u{2002}', '\u{2800}', 'A'] {
            let text = format!("§r{character}");
            assert!(has_visible_text(&text, |drawn| drawn == character));
            assert!(!has_visible_text(&text, |drawn| drawn != character));
        }
        assert!(!has_visible_text("§r\n\u{200b}", |_| true));
    }
}
