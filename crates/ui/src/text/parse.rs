//! Bedrock `§` formatting-code parser.

use super::{BedrockColor, MAX_TEXT_SPANS, TextError, TextSpan, TextSpans, TextStyle};

pub fn parse_bedrock_text(text: &str, max_bytes: usize) -> Result<TextSpans, TextError> {
    parse_bedrock_text_with_style(text, max_bytes, TextStyle::default())
}

pub(super) fn parse_bedrock_text_with_style(
    text: &str,
    max_bytes: usize,
    base_style: TextStyle,
) -> Result<TextSpans, TextError> {
    parse_bedrock_text_with_sources(text, max_bytes, base_style).map(|(spans, _)| spans)
}

/// `byte` moved back onto its formatting code's `§` when it falls between the `§` and the
/// character that `§` consumes. Text inserted there would pair with the `§` instead, hiding
/// itself and the code's change; inserted before the `§`, it lands in the same visual place.
pub fn formatting_code_boundary(text: &str, byte: usize) -> usize {
    let mut characters = text.char_indices();
    while let Some((at, character)) = characters.next() {
        if at >= byte {
            break;
        }
        if character == '§' {
            if at + character.len_utf8() == byte {
                return at;
            }
            // `§` consumes whatever follows it, another `§` included.
            characters.next();
        }
    }
    byte
}

/// The codes that restore the formatting in effect at the end of `text`: each code since the
/// last reset once, in the order last written.
pub fn active_formatting_codes(text: &str) -> String {
    let mut active: Vec<char> = Vec::new();
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character != '§' {
            continue;
        }
        let Some(code) = characters.next() else {
            break;
        };
        match formatting_change(code) {
            Some(FormattingChange::Reset) => active.clear(),
            Some(_) => {
                active.retain(|kept| *kept != code);
                active.push(code);
            }
            None => {}
        }
    }
    active.into_iter().flat_map(|code| ['§', code]).collect()
}

/// Parses formatting once and retains each visible character's source byte end.
pub(super) fn parse_bedrock_text_with_sources(
    text: &str,
    max_bytes: usize,
    base_style: TextStyle,
) -> Result<(TextSpans, Vec<usize>), TextError> {
    if text.len() > max_bytes {
        return Err(TextError::TextBytesExceeded {
            actual: text.len(),
            limit: max_bytes,
        });
    }

    let mut spans = Vec::new();
    let mut sources = Vec::new();
    let mut buffer = String::new();
    let mut style = base_style;
    let mut buffer_style = base_style;
    let mut characters = NormalizedChars::new(text).peekable();
    while let Some((end, character)) = characters.next() {
        if character != '§' {
            if style != buffer_style {
                push_span(&mut spans, &mut buffer, buffer_style)?;
                buffer_style = style;
            }
            buffer.push(character);
            sources.push(end);
            continue;
        }

        let Some((_, code)) = characters.peek().copied() else {
            if style != buffer_style {
                push_span(&mut spans, &mut buffer, buffer_style)?;
                buffer_style = style;
            }
            buffer.push(character);
            sources.push(end);
            continue;
        };
        // Vanilla consumes `§` plus any following character (a newline too); an
        // unknown code draws nothing, which servers use for hidden markers.
        let Some(change) = formatting_change(code) else {
            characters.next();
            continue;
        };

        characters.next();
        match change {
            FormattingChange::Color(color) => {
                style.color = color;
            }
            FormattingChange::Obfuscated => style.obfuscated = true,
            FormattingChange::Bold => style.bold = true,
            FormattingChange::Italic => style.italic = true,
            FormattingChange::Reset => style = base_style,
        }
    }
    push_span(&mut spans, &mut buffer, buffer_style)?;
    Ok((TextSpans(spans), sources))
}

pub(super) struct NormalizedChars<'a> {
    characters: std::iter::Peekable<std::str::CharIndices<'a>>,
}

impl<'a> NormalizedChars<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Self {
            characters: text.char_indices().peekable(),
        }
    }
}

impl Iterator for NormalizedChars<'_> {
    type Item = (usize, char);

    fn next(&mut self) -> Option<Self::Item> {
        let (at, character) = self.characters.next()?;
        if character == '\r' && self.characters.peek().is_some_and(|(_, c)| *c == '\n') {
            let (at, _) = self.characters.next()?;
            return Some((at + 1, '\n'));
        }
        Some((at + character.len_utf8(), character))
    }
}

/// Commits one contiguous run once its visible style changes.
fn push_span(
    spans: &mut Vec<TextSpan>,
    buffer: &mut String,
    style: TextStyle,
) -> Result<(), TextError> {
    if buffer.is_empty() {
        return Ok(());
    }
    let actual = spans
        .len()
        .checked_add(1)
        .ok_or(TextError::FixedPointOverflow)?;
    if actual > MAX_TEXT_SPANS {
        return Err(TextError::SpanLimitExceeded {
            actual,
            limit: MAX_TEXT_SPANS,
        });
    }
    spans.push(TextSpan {
        text: std::mem::take(buffer).into_boxed_str(),
        style,
    });
    Ok(())
}

#[derive(Clone, Copy)]
enum FormattingChange {
    Color(BedrockColor),
    Obfuscated,
    Bold,
    Italic,
    Reset,
}

/// Codes are case-sensitive; an unlisted digit or `a`-`w` falls back to white.
fn formatting_change(code: char) -> Option<FormattingChange> {
    use FormattingChange as Change;
    if let Some(color) = BedrockColor::from_code(code) {
        return Some(Change::Color(color));
    }
    Some(match code {
        'k' => Change::Obfuscated,
        'l' => Change::Bold,
        'o' => Change::Italic,
        'r' => Change::Reset,
        _ => return None,
    })
}

#[cfg(test)]
mod review_tests {
    use super::*;

    #[test]
    fn insertion_points_never_split_a_formatting_code() {
        let text = "§aGreen §§b§";
        let after_section = |at: usize| at + '§'.len_utf8();
        assert_eq!(formatting_code_boundary(text, after_section(0)), 0);
        assert_eq!(formatting_code_boundary(text, "§a".len()), "§a".len());
        assert_eq!(formatting_code_boundary(text, "§aG".len()), "§aG".len());
        let pair = "§aGreen ".len();
        assert_eq!(formatting_code_boundary(text, after_section(pair)), pair);
        // The second `§` of `§§` is the first one's code, so the boundary after it is free.
        assert_eq!(
            formatting_code_boundary(text, after_section(after_section(pair))),
            after_section(after_section(pair))
        );
        let trailing = text.len() - '§'.len_utf8();
        assert_eq!(formatting_code_boundary(text, text.len()), trailing);
    }

    #[test]
    fn active_codes_restart_at_a_reset_and_stay_bounded() {
        assert_eq!(active_formatting_codes("§aA§r§lB§cC"), "§l§c");
        assert_eq!(active_formatting_codes("§l§aA§l§b§?§"), "§a§l§b");
        assert_eq!(active_formatting_codes(&"§l§c".repeat(5_000)), "§l§c");
        assert_eq!(active_formatting_codes("plain§r"), "");
    }

    #[test]
    fn review_redundant_style_changes_have_bounded_parsing_work() {
        let text = "a§l§r".repeat(1_000_000);
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = parse_bedrock_text(&text, text.len()).unwrap();
            send.send((result.0.len(), result.0[0].text.len())).unwrap();
        });
        assert_eq!(
            receive
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap(),
            (1, 1_000_000)
        );
    }
}
