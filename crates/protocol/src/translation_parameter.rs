//! Parameter localization shared by TextPacket and raw-text translations.

use std::{borrow::Cow, sync::Arc};

/// Looks up a leading `%` whole key once; unknown keys and other text stay literal.
/// Formatting codes and percent tokens in the returned translation are preserved.
pub fn localize_parameter_prefix<'a>(
    text: &'a str,
    lookup: &dyn Fn(&str) -> Option<Arc<str>>,
    max_bytes: usize,
) -> Cow<'a, str> {
    match text
        .strip_prefix('%')
        .filter(|marked| !marked.is_empty())
        .and_then(|marked| lookup_key(marked, lookup))
    {
        Some(value) => Cow::Owned(prefix(&value, max_bytes).to_owned()),
        None => Cow::Borrowed(prefix(text, max_bytes)),
    }
}

/// Whether a `%`-marked template resolves at least one token through `lookup`.
pub(crate) fn marked_text_resolves(
    mut text: &str,
    lookup: &dyn Fn(&str) -> Option<Arc<str>>,
) -> bool {
    while let Some(percent) = text.find('%') {
        text = &text[percent + 1..];
        let end = text
            .find(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '-' | '.' | '_'))
            .unwrap_or(text.len());
        if lookup_key(&text[..end], lookup).is_some() {
            return true;
        }
        let rest = &text[end..];
        let Some(delimiter) = rest.chars().next() else {
            break;
        };
        text = &rest[delimiter.len_utf8()..];
    }
    false
}

/// Streams the vanilla label localization of a `%`-marked template: each `%token`
/// is replaced by its translation or its own text without the `%`, while literal
/// formatting and delimiters stay. Returned translations are literal chunks and
/// are never localized recursively.
pub(crate) fn localize_marked_text_chars<'a>(
    mut text: &'a str,
    lookup: &'a dyn Fn(&str) -> Option<Arc<str>>,
) -> impl Iterator<Item = char> + Clone + 'a {
    let mut part = MarkedPart::Literal;
    let mut current = LocalizedChunk::Literal("");
    let mut offset = 0usize;
    std::iter::from_fn(move || {
        loop {
            if let Some(character) = current.as_str()[offset..].chars().next() {
                offset += character.len_utf8();
                return Some(character);
            }
            drop(std::mem::replace(&mut current, LocalizedChunk::Literal("")));
            offset = 0;
            if text.is_empty() {
                return None;
            }
            let (end, translated) = match part {
                MarkedPart::Literal => {
                    let end = text.find('%').unwrap_or(text.len());
                    let literal = &text[..end];
                    text = text.get(end + 1..).unwrap_or("");
                    part = MarkedPart::Token;
                    current = LocalizedChunk::Literal(literal);
                    continue;
                }
                MarkedPart::Token => {
                    part = MarkedPart::Delimiter;
                    let end = text
                        .find(|ch: char| {
                            !ch.is_ascii_alphanumeric() && !matches!(ch, '-' | '.' | '_')
                        })
                        .unwrap_or(text.len());
                    (end, true)
                }
                MarkedPart::Delimiter => {
                    part = MarkedPart::Literal;
                    (text.chars().next().map_or(0, char::len_utf8), false)
                }
            };
            let chunk = &text[..end];
            text = &text[end..];
            current = if translated {
                lookup_key(chunk, lookup)
                    .map_or(LocalizedChunk::Literal(chunk), LocalizedChunk::Translation)
            } else {
                LocalizedChunk::Literal(chunk)
            };
        }
    })
}

#[derive(Clone)]
enum LocalizedChunk<'a> {
    Literal(&'a str),
    Translation(Arc<str>),
}

impl LocalizedChunk<'_> {
    fn as_str(&self) -> &str {
        match self {
            Self::Literal(text) => text,
            Self::Translation(text) => text,
        }
    }
}

#[derive(Clone, Copy)]
enum MarkedPart {
    Literal,
    Token,
    Delimiter,
}

/// Looks up a whole key exactly, then ASCII-lowercased when it has uppercase letters.
fn lookup_key(text: &str, lookup: &dyn Fn(&str) -> Option<Arc<str>>) -> Option<Arc<str>> {
    if text.is_empty() {
        return None;
    }
    lookup(text).or_else(|| {
        text.bytes()
            .any(|byte| byte.is_ascii_uppercase())
            .then(|| lookup(&text.to_ascii_lowercase()))
            .flatten()
    })
}

/// Retains complete UTF-8 scalars inside the output budget.
fn prefix(text: &str, max_bytes: usize) -> &str {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Provides a small language table for parameter lookup tests.
    fn table(key: &str) -> Option<Arc<str>> {
        (key == "menu.play").then(|| Arc::from("Play"))
    }

    #[test]
    fn parameters_only_translate_a_marked_whole_key() {
        for (text, expected) in [
            ("%menu.play", "Play"),
            ("menu.play", "menu.play"),
            ("100% literal %menu.play", "100% literal %menu.play"),
            ("%menu.play!", "%menu.play!"),
            ("%missing.key", "%missing.key"),
            ("%", "%"),
        ] {
            for limit in 0..=expected.len() + 1 {
                assert_eq!(
                    localize_parameter_prefix(text, &table, limit),
                    prefix(expected, limit)
                );
            }
        }
    }

    #[test]
    fn translated_parameter_capacity_respects_the_prefix_budget() {
        let expanded: Arc<str> = "x".repeat(100_000).into();
        let translate = |key: &str| (key == "x").then(|| Arc::clone(&expanded));
        let Cow::Owned(result) = localize_parameter_prefix("%x", &translate, 123) else {
            panic!("translated text is owned")
        };
        assert_eq!(result.len(), 123);
        assert!(result.capacity() <= 123);
    }

    #[test]
    fn marked_text_streaming_matches_vanilla_tokens_and_lookup() {
        for (text, expected) in [
            ("§e%menu.play!", "§ePlay!"),
            ("§e%menu.play%menu.play", "§ePlay%menu.play"),
            ("%missing x", "missing x"),
            ("%%menu.play", "%menu.play"),
            ("§l%menu.play🌍%menu.play", "§lPlay🌍Play"),
        ] {
            let streamed: String = localize_marked_text_chars(text, &table).collect();
            assert_eq!(streamed, expected, "{text:?}");
        }
        for (text, resolved) in [
            ("§e%menu.play!", true),
            ("§e%MENU.PLAY", true),
            ("%missing %menu.play", true),
            ("%missing x", false),
            ("%%menu.play", false),
        ] {
            assert_eq!(
                marked_text_resolves(text, &|key| table(key)),
                resolved,
                "{text:?}"
            );
        }
    }

    #[test]
    fn parameter_lookup_is_single_pass_and_bounded() {
        let calls = std::cell::Cell::new(0);
        let translate = |key: &str| {
            calls.set(calls.get() + 1);
            (key == "alias").then(|| Arc::from("§a%menu.play🌍"))
        };
        let result = localize_parameter_prefix("%alias", &translate, 15);
        assert_eq!(result, "§a%menu.play");
        assert_eq!(calls.get(), 1);
        let Cow::Owned(result) = result else {
            panic!("translated text is owned")
        };
        assert!(result.capacity() <= 15);
    }
}
