//! Presented text shared by screens and the retained HUD: complete resolved chat messages,
//! chat formatting, and byte-prefix helpers for other text surfaces.

use std::{borrow::Cow, sync::Arc};

use ui::{ChatMessage, ChatMessageKind};

/// The presentation budget for compact text surfaces; chat messages do not use it.
pub const MAX_PRESENTED_TEXT_BYTES: usize = 512;

/// The complete HUD line, including any rewrite made when the row arrived.
pub fn resolve_chat_line<'a>(
    node: &'a ChatMessage,
    translate: impl Fn(&str) -> Option<Arc<str>>,
) -> Cow<'a, str> {
    match &node.display_text {
        Some(text) => Cow::Borrowed(text),
        None => original_chat_line(node, translate),
    }
}

/// Resolves server translation parameters and sender formatting for the original bindings.
pub fn original_chat_line<'a>(
    node: &'a ChatMessage,
    translate: impl Fn(&str) -> Option<Arc<str>>,
) -> Cow<'a, str> {
    match node.kind {
        ChatMessageKind::Translation => {
            let template = json_ui::localize_text_chars(&node.message, &translate);
            let arguments = node
                .parameters
                .iter()
                .map(|parameter| {
                    protocol::localize_parameter_prefix(parameter, &translate, usize::MAX)
                        .into_owned()
                })
                .collect::<Vec<_>>();
            Cow::Owned(protocol::format_translation_chars(template, &arguments))
        }
        ChatMessageKind::Chat => match node.source.as_deref() {
            Some(source) if !source.is_empty() => {
                let template = translate("chat.type.text").unwrap_or_else(|| Arc::from("<%s> %s"));
                Cow::Owned(protocol::format_translation(
                    &template,
                    &[source.to_owned(), node.message.as_ref().to_owned()],
                ))
            }
            _ => Cow::Borrowed(node.message.as_ref()),
        },
        _ => Cow::Borrowed(node.message.as_ref()),
    }
}

/// Colors all names, or the selected display name and all-player mentions, preserving styles.
pub fn highlight_mentions<'a>(
    text: &'a str,
    only_self: Option<&str>,
    mention_code: char,
) -> Cow<'a, str> {
    if !text.contains('@') {
        return Cow::Borrowed(text);
    }
    let target = only_self
        .filter(|name| !name.is_empty())
        .map(|local_player| format!("@{}", protocol::quote_chat_player_name(local_player)));
    let mut out = String::with_capacity(text.len() + 16);
    let mut chars = text.char_indices().peekable();
    let mut style = ui::TextStyle::default();
    let mut color = None;
    let mut last_end = 0;
    let mut previous = ' ';
    while let Some((idx, ch)) = chars.next() {
        if ch == '§' {
            if let Some((_, code)) = chars.next() {
                if ui::BedrockColor::from_code(code).is_some() {
                    color = Some(code);
                } else {
                    match code {
                        'k' => style.obfuscated = true,
                        'l' => style.bold = true,
                        'o' => style.italic = true,
                        'r' => {
                            style = ui::TextStyle::default();
                            color = None;
                        }
                        _ => {}
                    }
                }
            }
            continue;
        }
        if ch == '@' && !previous.is_alphanumeric() && !matches!(previous, '_' | '.' | '-' | '@') {
            let remaining = &text[idx..];
            let matched = if only_self.is_some() {
                [Some(protocol::ALL_PLAYERS_MENTION), target.as_deref()]
                    .into_iter()
                    .flatten()
                    .find(|candidate| {
                        remaining.strip_prefix(*candidate).is_some_and(|tail| {
                            !tail
                                .as_bytes()
                                .first()
                                .is_some_and(u8::is_ascii_alphanumeric)
                        })
                    })
            } else {
                let name = &remaining[1..];
                let len = if let Some(quoted) = name.strip_prefix('"') {
                    quoted.find('"').map_or(0, |end| end + 2)
                } else {
                    unquoted_mention_len(name, previous == '(')
                };
                (len > 0).then_some(&remaining[..len + 1])
            };
            if let Some(matched) = matched {
                let end = idx + matched.len();
                while chars.peek().is_some_and(|(next, _)| *next < end) {
                    chars.next();
                }
                out.push_str(&text[last_end..idx]);
                out.push('§');
                out.push(mention_code);
                out.push_str(&text[idx..end]);
                if let Some(code) = color {
                    // Color codes preserve the other active style flags.
                    out.push('§');
                    out.push(code);
                } else {
                    out.push_str("§r");
                    if style.obfuscated {
                        out.push_str("§k");
                    }
                    if style.bold {
                        out.push_str("§l");
                    }
                    if style.italic {
                        out.push_str("§o");
                    }
                }
                last_end = end;
            }
        }
        previous = ch;
    }
    if last_end == 0 {
        Cow::Borrowed(text)
    } else {
        out.push_str(&text[last_end..]);
        Cow::Owned(out)
    }
}

/// Keeps completion name characters together, excluding an outer closing parenthesis.
fn unquoted_mention_len(name: &str, parenthesized: bool) -> usize {
    let mut parentheses = 0;
    name.find(|ch: char| {
        if parenthesized {
            match ch {
                '(' => parentheses += 1,
                ')' if parentheses == 0 => return true,
                ')' => parentheses -= 1,
                _ => {}
            }
        }
        !ch.is_alphanumeric() && !"()-.:?_".contains(ch)
    })
    .unwrap_or(name.len())
}

/// Applies the saved default color and then mention coloring to a decoded label.
pub(crate) fn format_chat_label(
    text: &str,
    color: Option<char>,
    mention: Option<char>,
    only_self: Option<&str>,
) -> String {
    let colored = color.map(|code| {
        let mut result = format!("§{code}");
        let mut chars = text.chars();
        while let Some(ch) = chars.next() {
            result.push(ch);
            if ch == '§'
                && let Some(next) = chars.next()
            {
                result.push(next);
                if next == 'r' {
                    result.push('§');
                    result.push(code);
                }
            }
        }
        result
    });
    match mention {
        Some(mention) => {
            highlight_mentions(colored.as_deref().unwrap_or(text), only_self, mention).into_owned()
        }
        None => colored.unwrap_or_else(|| text.to_owned()),
    }
}

/// `value` cut at a character boundary to [`MAX_PRESENTED_TEXT_BYTES`].
pub fn bounded_visible_text(value: &str) -> &str {
    bounded_text(value, MAX_PRESENTED_TEXT_BYTES)
}

/// `value` cut at a character boundary to at most `max_bytes`.
pub fn bounded_text(value: &str, max_bytes: usize) -> &str {
    &value[..value.floor_char_boundary(max_bytes)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(
        kind: ChatMessageKind,
        source: Option<&str>,
        text: &str,
        parameters: &[&str],
    ) -> ChatMessage {
        ChatMessage {
            display_text: None,
            fifo_sequence: 0,
            received_millis: 0,
            kind,
            source: source.map(Arc::from),
            author_name: None,
            message: Arc::from(text),
            parameters: parameters.iter().map(|value| Arc::from(*value)).collect(),
        }
    }

    #[test]
    fn unrelated_mentions_and_longer_names_keep_their_original_text() {
        let text = "§d@Steve @something @Alex123 @Alexander @alex";
        let formatted = highlight_mentions(text, Some("Alex"), 'e');
        assert!(matches!(formatted, Cow::Borrowed(_)));
        assert_eq!(formatted, text);
    }

    #[test]
    fn everyone_mode_highlights_other_names_and_keeps_email_addresses_literal() {
        assert_eq!(
            highlight_mentions("@Alex @Steve @here test@example.com", None, 'b'),
            "§b@Alex§r §b@Steve§r §b@here§r test@example.com"
        );
        assert_eq!(
            highlight_mentions("§c§l@\"Alex One\" @Steve tail", None, 'e'),
            "§c§l§e@\"Alex One\"§c §e@Steve§c tail"
        );
    }

    #[test]
    fn everyone_mode_matches_the_completion_name_alphabet() {
        for ch in (0u8..=127).map(char::from) {
            for name in [
                format!("{ch}Alex"),
                format!("Alex{ch}One"),
                format!("Alex{ch}"),
            ] {
                let target = format!("@{name}");
                let whole_name = highlight_mentions(&target, None, 'e') == format!("§e{target}§r");
                assert_eq!(
                    whole_name,
                    protocol::quote_chat_player_name(&name) == name,
                    "name {name:?}"
                );
            }
        }
    }

    #[test]
    fn everyone_mode_highlights_mentions_inside_punctuation_delimiters() {
        for (text, expected) in [
            ("(@Alex)", "(§e@Alex§r)"),
            ("[@here]", "[§e@here§r]"),
            ("{@Steve}", "{§e@Steve§r}"),
            ("hi,@Alex!", "hi,§e@Alex§r!"),
            ("((@Alex))", "((§e@Alex§r))"),
            ("(@Alex(One))", "(§e@Alex(One)§r)"),
            ("(§l@.Alex)", "(§l§e@.Alex§r§l)"),
            ("[@Alex-One]", "[§e@Alex-One§r]"),
            ("(@\"Alex One\")", "(§e@\"Alex One\"§r)"),
        ] {
            assert_eq!(highlight_mentions(text, None, 'e'), expected, "{text}");
        }
    }

    #[test]
    fn everyone_mode_excludes_email_addresses_and_inner_ats() {
        for text in [
            "test@example.com",
            "test.name@example.com",
            "test-name@example.com",
            "test_name@example.com",
            "test+tag@example.com",
            "word@Alex",
            "@@Alex",
        ] {
            assert!(matches!(
                highlight_mentions(text, None, 'e'),
                Cow::Borrowed(_)
            ));
        }
    }

    #[test]
    fn only_the_current_display_name_and_all_players_are_highlighted() {
        for (name, expected) in [
            ("Alex", "§e@Alex§r @Steve §e@here§r"),
            ("Steve", "@Alex §e@Steve§r §e@here§r"),
            ("", "@Alex @Steve §e@here§r"),
        ] {
            assert_eq!(
                highlight_mentions("@Alex @Steve @here", Some(name), 'e'),
                expected
            );
        }
        assert_eq!(
            highlight_mentions("@hereafter @Here", Some("Alex"), 'e'),
            "@hereafter @Here"
        );
    }

    #[test]
    fn quoted_names_match_the_whole_completion_spelling() {
        for name in ["Alex One", "123", "プレイヤー"] {
            let target = format!("@{}", protocol::quote_chat_player_name(name));
            let text = format!("{target}! @{name} @{name}Extra");
            assert_eq!(
                highlight_mentions(&text, Some(name), 'e'),
                format!("§e{target}§r! @{name} @{name}Extra")
            );
        }
    }

    #[test]
    fn mentions_are_highlighted_with_selected_color() {
        let text = "Hello @PlayerName how are you?";
        let formatted = highlight_mentions(text, Some("PlayerName"), 'e');
        assert_eq!(formatted, "Hello §e@PlayerName§r how are you?");
    }

    #[test]
    fn only_self_mode_excludes_email_addresses_and_inner_ats() {
        for name in ["Alex", "Alex One", ""] {
            for text in [
                "test@Alex",
                "test.name@Alex",
                "test-name@Alex",
                "test_name@Alex",
                "@@Alex",
                "test@here",
                "@@here",
                "test@\"Alex One\"",
            ] {
                let formatted = highlight_mentions(text, Some(name), 'e');
                assert!(matches!(formatted, Cow::Borrowed(_)), "{name:?}: {text}");
                assert_eq!(formatted, text);
            }
        }
    }

    #[test]
    fn mention_highlighting_preserves_surrounding_styles() {
        let text = "§c§l§oAlert @Alex still red";
        let formatted = highlight_mentions(text, Some("Alex"), 'e');
        let spans = ui::parse_bedrock_text(&formatted, usize::MAX).unwrap();
        assert_eq!(spans.plain_text(), "Alert @Alex still red");
        let after = spans.last().unwrap();
        assert_eq!(after.style.color, ui::BedrockColor::Red);
        assert!(after.style.bold && after.style.italic);
    }

    #[test]
    fn white_mentions_and_explicit_white_survive_a_selected_chat_color() {
        let text = format_chat_label(
            "Hello @Alex§r tail §fwhite",
            Some('a'),
            Some('f'),
            Some("Alex"),
        );
        let spans = ui::parse_bedrock_text(&text, usize::MAX).unwrap();
        assert_eq!(spans.plain_text(), "Hello @Alex tail white");
        assert_eq!(spans[0].style.color, ui::BedrockColor::Green);
        assert_eq!(spans[1].style.color, ui::BedrockColor::White);
        assert_eq!(spans[2].style.color, ui::BedrockColor::Green);
        assert_eq!(spans[3].style.color, ui::BedrockColor::White);
    }

    #[test]
    fn mentions_restore_default_styles_and_handle_formatting_at_boundaries() {
        for input in ["§l§o@Alex tail", "§l§oHello @Alex tail"] {
            let text = highlight_mentions(input, Some("Alex"), 'e');
            let spans = ui::parse_bedrock_text(&text, usize::MAX).unwrap();
            let after = spans.last().unwrap();
            assert_eq!(after.style.color, ui::BedrockColor::Base);
            assert!(after.style.bold && after.style.italic);
            assert!(
                spans.iter().any(|span| span.text.contains("@Alex")
                    && span.style.color == ui::BedrockColor::Yellow)
            );
        }
    }

    #[test]
    fn translation_row_resolves_key_and_splices_ordered_parameters() {
        let node = message(
            ChatMessageKind::Translation,
            None,
            "death.attack.player",
            &["Legolas", "Gimli"],
        );
        let resolved = resolve_chat_line(&node, |key| {
            (key == "death.attack.player").then(|| Arc::from("%1$s was slain by %2$s"))
        });
        assert_eq!(resolved, "Legolas was slain by Gimli");
    }

    #[test]
    fn death_message_uses_the_active_entity_name_and_preserves_player_names() {
        let node = message(
            ChatMessageKind::Translation,
            None,
            "death.attack.mob",
            &["notchyves", "%entity.zombie.name"],
        );
        assert_eq!(
            resolve_chat_line(&node, |key| match key {
                "death.attack.mob" => Some(Arc::from("%1$s was slain by %2$s")),
                "entity.zombie.name" => Some(Arc::from("§aZombie§r")),
                "notchyves" => Some(Arc::from("must stay literal")),
                _ => None,
            }),
            "notchyves was slain by §aZombie§r"
        );
    }

    #[test]
    fn marked_translation_keys_and_arguments_resolve() {
        let node = message(
            ChatMessageKind::Translation,
            None,
            "§e%multiplayer.player.joined",
            &["Alex"],
        );
        let resolved = resolve_chat_line(&node, |key| {
            (key == "multiplayer.player.joined").then(|| Arc::from("%s joined the game"))
        });
        assert_eq!(resolved, "§eAlex joined the game");
        let node = message(
            ChatMessageKind::Translation,
            None,
            "test.key",
            &["%menu.play"],
        );
        let resolved = resolve_chat_line(&node, |key| match key {
            "test.key" => Some(Arc::from("Selected %s")),
            "menu.play" => Some(Arc::from("Play")),
            _ => None,
        });
        assert_eq!(resolved, "Selected Play");
    }

    #[test]
    fn translation_arguments_keep_unmarked_names_and_literal_percent_text() {
        let node = message(
            ChatMessageKind::Translation,
            None,
            "wrap",
            &[
                "menu.play",
                "100% literal %menu.play",
                "%missing",
                "%menu.play",
            ],
        );
        assert_eq!(
            resolve_chat_line(&node, |key| match key {
                "wrap" => Some(Arc::from("%s | %s | %s | %s")),
                "menu.play" => Some(Arc::from("Play")),
                _ => None,
            }),
            "menu.play | 100% literal %menu.play | %missing | Play"
        );
    }

    #[test]
    fn zero_argument_translations_format_percent_escapes_while_literal_rows_stay_literal() {
        let translated = message(ChatMessageKind::Translation, None, "progress", &[]);
        assert_eq!(
            resolve_chat_line(&translated, |key| {
                (key == "progress").then(|| Arc::from("100%% complete"))
            }),
            "100% complete"
        );
        for kind in [ChatMessageKind::Chat, ChatMessageKind::System] {
            let literal = message(kind, None, "100%% complete", &[]);
            assert_eq!(resolve_chat_line(&literal, |_| None), "100%% complete");
        }
    }

    #[test]
    fn translation_expansion_stops_lookup_after_output_is_full() {
        let expanded: Arc<str> = "a".repeat(protocol::MAX_RAW_TEXT_OUTPUT_BYTES * 2).into();
        let calls = std::cell::Cell::new(0);
        let node = message(ChatMessageKind::Translation, None, "%x %x %x", &[]);
        let resolved = resolve_chat_line(&node, |key| {
            calls.set(calls.get() + 1);
            assert_eq!(calls.get(), 1, "the first value fills the formatted output");
            (key == "x").then(|| Arc::clone(&expanded))
        });
        assert_eq!(resolved, protocol::format_translation(&expanded, &[]));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn translation_streams_formatting_across_localization_chunks() {
        for (text, value, arguments, expected) in [
            ("%x$s", "%1", vec!["🌍"], "🌍".to_owned()),
            ("%x%s", "%", vec!["unused"], "%s".to_owned()),
            ("%x!", "%.2f", vec!["1.25"], "1.25!".to_owned()),
            ("%x!", "%.2", vec![], "%.2!".to_owned()),
            ("%x!", "§a🌍%%", vec![], "§a🌍%!".to_owned()),
            ("%x!", "", vec![], "!".to_owned()),
            ("%x%1$s", "", vec!["🌍"], "🌍".to_owned()),
        ] {
            let node = message(ChatMessageKind::Translation, None, text, &arguments);
            assert_eq!(
                resolve_chat_line(&node, |key| (key == "x").then(|| Arc::from(value))),
                expected
            );
        }
    }

    #[test]
    fn translation_consumes_template_past_the_output_budget_when_formatting_shrinks_it() {
        for value in [
            format!("{}🌍", "%%".repeat(protocol::MAX_RAW_TEXT_OUTPUT_BYTES / 2)),
            format!("{}🌍", "%s".repeat(protocol::MAX_RAW_TEXT_OUTPUT_BYTES)),
        ] {
            let node = message(ChatMessageKind::Translation, None, "%x!", &[]);
            let expected = protocol::format_translation(&format!("{value}!"), &[]);
            assert!(expected.ends_with("🌍!"));
            assert_eq!(
                resolve_chat_line(&node, |key| (key == "x").then(|| Arc::from(value.as_str()))),
                expected
            );
        }
    }

    #[test]
    fn unknown_translation_key_presents_verbatim() {
        let node = message(ChatMessageKind::Translation, None, "death.attack.void", &[]);
        let resolved = resolve_chat_line(&node, |_| None);
        assert_eq!(resolved, "death.attack.void");
    }

    #[test]
    fn chat_row_prepends_the_source_name() {
        let node = message(ChatMessageKind::Chat, Some("Steve"), "hello", &[]);
        let resolved = resolve_chat_line(&node, |_| None);
        assert_eq!(resolved, "<Steve> hello");
    }

    #[test]
    fn chat_row_without_a_source_is_unchanged() {
        let node = message(ChatMessageKind::Chat, None, "server broadcast", &[]);
        let resolved = resolve_chat_line(&node, |_| None);
        assert_eq!(resolved, "server broadcast");
    }

    #[test]
    fn system_row_is_never_translated() {
        let node = message(ChatMessageKind::System, None, "chat.type.text", &["x"]);
        let resolved = resolve_chat_line(&node, |_| Some(Arc::from("<%s> %s")));
        assert_eq!(resolved, "chat.type.text");
    }
}
