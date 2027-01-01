use std::sync::Arc;

use bedrock_protocol_1_26_70::enums::{TextPacketType, TitleType};
use bedrock_protocol_1_26_70::packets::{SetTitle, Text};
use bedrock_protocol_1_26_70::types::TextData;
use protocol::{
    MAX_RAW_TEXT_COMPONENTS, MAX_RAW_TEXT_DEPTH, MAX_RAW_TEXT_INPUT_BYTES, MAX_RAW_TEXT_NODES,
    MAX_RAW_TEXT_OUTPUT_BYTES, RawTextComponent, RawTextResolution, TextKind, TitleAction, UiEvent,
    UiPacketError, WorldEvent, decode_batch, into_world_event, parse_raw_text,
};

const OBJECT_FIXTURE: &[u8] = include_bytes!("../../fixtures/text_object_rawtext.bin");
const WHISPER_FIXTURE: &[u8] = include_bytes!("../../fixtures/text_object_whisper_rawtext.bin");
const ANNOUNCEMENT_FIXTURE: &[u8] =
    include_bytes!("../../fixtures/text_object_announcement_rawtext.bin");

/// Builds a Text packet with one of the message-only union arms.
fn message_only(body: TextData) -> Text {
    Text {
        body,
        ..Default::default()
    }
}

fn message_only_body(kind: TextKind, message: String) -> TextData {
    let message_type = match kind {
        TextKind::Raw => TextPacketType::Raw,
        TextKind::Json => TextPacketType::TextObject,
        TextKind::JsonWhisper => TextPacketType::TextObjectWhisper,
        TextKind::JsonAnnouncement => TextPacketType::TextObjectAnnouncement,
        other => panic!("unsupported message-only text kind: {other:?}"),
    };
    TextData::MessageOnly {
        message_type,
        message: message.into(),
    }
}

fn normalize_json(
    kind: TextKind,
    message: String,
) -> Result<protocol::RawTextEvent, UiPacketError> {
    assert!(
        matches!(
            kind,
            TextKind::Json | TextKind::JsonWhisper | TextKind::JsonAnnouncement
        ),
        "test helper accepts only object text packet kinds"
    );
    let packet = message_only(message_only_body(kind, message));
    match into_world_event(protocol::Packet::new(packet), 0) {
        Ok(Some(WorldEvent::Ui(UiEvent::RawText(event)))) => Ok(event),
        Ok(other) => panic!("expected normalized text event, got {other:?}"),
        Err(protocol::WorldPacketError::Ui(error)) => Err(error),
        Err(other) => panic!("unexpected world error: {other}"),
    }
}

fn normalize_raw(message: String) -> Result<UiEvent, UiPacketError> {
    let packet = message_only(message_only_body(TextKind::Raw, message));
    match into_world_event(protocol::Packet::new(packet), 0) {
        Ok(Some(WorldEvent::Ui(event))) => Ok(event),
        Ok(other) => panic!("expected normalized UI event, got {other:?}"),
        Err(protocol::WorldPacketError::Ui(error)) => Err(error),
        Err(other) => panic!("unexpected world error: {other}"),
    }
}

fn decode_fixture(bytes: &'static [u8]) -> protocol::RawTextEvent {
    let mut packets = decode_batch(bytes.into()).unwrap();
    assert_eq!(packets.len(), 1);
    match into_world_event(packets.pop().unwrap(), 0).unwrap() {
        Some(WorldEvent::Ui(UiEvent::RawText(event))) => event,
        other => panic!("expected text fixture, got {other:?}"),
    }
}

fn normalize_title_object(
    action: TitleType,
    message: &str,
) -> Result<protocol::TitleEvent, UiPacketError> {
    let packet = SetTitle {
        title_type: action,
        title_text: message.into(),
        ..Default::default()
    };
    match into_world_event(protocol::Packet::new(packet), 0) {
        Ok(Some(WorldEvent::Ui(UiEvent::Title(event)))) => Ok(event),
        Ok(other) => panic!("expected normalized title event, got {other:?}"),
        Err(protocol::WorldPacketError::Ui(error)) => Err(error),
        Err(other) => panic!("unexpected world error: {other}"),
    }
}

#[test]
fn object_text_fixtures_emit_human_text_without_json_leakage() {
    let object = decode_fixture(OBJECT_FIXTURE);
    assert_eq!(object.text.kind, TextKind::Json);
    assert_eq!(object.text.message.as_ref(), "\u{a7}aLBSG human chat");
    assert_eq!(object.document.resolution(), RawTextResolution::LiteralOnly);
    assert!(!object.document.has_unresolved_components());

    let whisper = decode_fixture(WHISPER_FIXTURE);
    assert_eq!(whisper.text.kind, TextKind::JsonWhisper);
    assert_eq!(whisper.text.message.as_ref(), "private ");
    assert!(!whisper.text.message.contains("rawtext"));
    assert_eq!(
        whisper.document.resolution(),
        RawTextResolution::RequiresResolver
    );
    assert!(whisper.document.has_unresolved_components());

    let announcement = decode_fixture(ANNOUNCEMENT_FIXTURE);
    assert_eq!(announcement.text.kind, TextKind::JsonAnnouncement);
    assert_eq!(announcement.text.message.as_ref(), "Announcement");
    assert_eq!(
        announcement.document.resolution(),
        RawTextResolution::LiteralOnly
    );
}

#[test]
fn legacy_raw_packet_with_exact_rawtext_envelope_emits_human_text() {
    let event =
        normalize_raw(r#"  { "rawtext" : [{"text":"Transferring to SM3"}]}  "#.to_owned()).unwrap();
    let UiEvent::RawText(event) = event else {
        panic!("expected legacy RawText envelope to retain typed semantics")
    };

    assert_eq!(event.text.kind, TextKind::Raw);
    assert_eq!(event.text.message.as_ref(), "Transferring to SM3");
    assert!(!event.text.message.contains("rawtext"));
    assert_eq!(event.document.resolution(), RawTextResolution::LiteralOnly);
}

#[test]
fn ordinary_raw_json_text_is_not_reclassified_as_rawtext() {
    let UiEvent::Text(event) = normalize_raw(r#"{"status":"ok"}"#.to_owned()).unwrap() else {
        panic!("ordinary JSON text must remain an ordinary raw message")
    };

    assert_eq!(event.kind, TextKind::Raw);
    assert_eq!(event.message.as_ref(), r#"{"status":"ok"}"#);
}

#[test]
fn malformed_legacy_rawtext_envelope_fails_closed() {
    assert!(matches!(
        normalize_raw(r#"{"rawtext":[{"text":"unterminated}]}"#.to_owned()),
        Err(UiPacketError::InvalidRawText)
    ));
}

#[test]
fn escaped_legacy_rawtext_key_is_classified_semantically() {
    let UiEvent::RawText(event) =
        normalize_raw(r#"{"raw\u0074ext":[{"text":"Escaped key"}]}"#.to_owned()).unwrap()
    else {
        panic!("escaped rawtext key must retain typed semantics")
    };

    assert_eq!(event.text.message.as_ref(), "Escaped key");
    assert!(!event.text.message.contains("rawtext"));
}

#[test]
fn later_rawtext_member_fails_closed_instead_of_leaking_json() {
    for value in [
        r#"{"metadata":true,"rawtext":[{"text":"later"}]}"#,
        r#"{"metadata":true,"raw\u0074ext":[{"text":"escaped later"}]}"#,
        r#"{"metadata":true,"rawtext":[{"text":"unterminated}]}"#,
        r#"{"metadata":true,"rawtext":[{"text":"ok"}],"extra":false}"#,
        r#"{"rawtext":[{"text":"ok"}],"extra":"unterminated}"#,
    ] {
        assert!(
            matches!(
                normalize_raw(value.to_owned()),
                Err(UiPacketError::InvalidRawText)
            ),
            "rawtext intent leaked as ordinary JSON: {value}"
        );
    }
}

#[test]
fn malformed_earlier_member_cannot_hide_later_rawtext_intent() {
    for value in [
        r#"{"metadata":truX,"rawtext":[{"text":"later"}]}"#,
        r#"{"metadata":truX,"raw\u0074ext":[{"text":"escaped later"}]}"#,
    ] {
        assert!(
            matches!(
                normalize_raw(value.to_owned()),
                Err(UiPacketError::InvalidRawText)
            ),
            "rawtext intent after malformed syntax leaked as ordinary JSON: {value}"
        );
    }
}

#[test]
fn duplicate_rawtext_members_fail_closed() {
    assert!(matches!(
        normalize_raw(
            r#"{"rawtext":[{"text":"first"}],"raw\u0074ext":[{"text":"second"}]}"#.to_owned()
        ),
        Err(UiPacketError::InvalidRawText)
    ));
}

#[test]
fn unrelated_json_with_similar_or_escaped_keys_remains_literal() {
    for value in [
        r#"{"raw\u0074extish":[{"text":"ordinary"}]}"#,
        r#"{"metadata":{"label":"rawtext"}}"#,
        r#"{"status":"unterminated}"#,
        r#"{"metadata":truX,"note":"rawtext"}"#,
        r#"{"metadata":truX,"note":"\"rawtext\":[]"}"#,
        r#"{"metadata":truX,"nested":{"rawtext":[]}}"#,
        r#"{"metadata":truX,"nested":[{"raw\u0074ext":[]}]}"#,
    ] {
        let UiEvent::Text(event) = normalize_raw(value.to_owned()).unwrap() else {
            panic!("unrelated JSON must remain ordinary text: {value}")
        };
        assert_eq!(event.message.as_ref(), value);
    }
}

#[test]
fn raw_text_preserves_nested_translation_and_unresolved_components_without_guessing() {
    let document = parse_raw_text(
        r#"{"rawtext":[{"text":"\u00a76Round "},{"rawtext":[{"text":"one"}]},{"translate":"chat.type.text","with":["Alice",{"rawtext":[{"text":"hello"}]}]},{"score":{"name":"*","objective":"kills"}},{"selector":"@a"}]}"#,
    )
    .unwrap();

    assert_eq!(document.literal_text(), "\u{a7}6Round one");
    assert_eq!(document.resolution(), RawTextResolution::RequiresResolver);
    assert!(document.has_unresolved_components());
    assert_eq!(document.components().len(), 5);
    let RawTextComponent::Translate { key, with } = &document.components()[2] else {
        panic!("expected typed translation component")
    };
    assert_eq!(key.as_ref(), "chat.type.text");
    assert_eq!(with.len(), 2);
    assert!(matches!(&with[0], RawTextComponent::Text(value) if value.as_ref() == "Alice"));
    assert!(
        matches!(&with[1], RawTextComponent::Sequence(values) if matches!(&values[0], RawTextComponent::Text(value) if value.as_ref() == "hello"))
    );
    assert!(
        matches!(&document.components()[3], RawTextComponent::Score { name, objective } if name.as_ref() == "*" && objective.as_ref() == "kills")
    );
    assert!(
        matches!(&document.components()[4], RawTextComponent::Selector(value) if value.as_ref() == "@a")
    );
}

#[test]
fn malformed_ambiguous_and_unknown_raw_text_fail_closed() {
    for value in [
        r#"{"rawtext":[{"text":"unterminated}]}"#,
        r#"{"rawtext":[{"text":"ok","selector":"@a"}]}"#,
        r#"{"rawtext":[{"text":"ok","clickEvent":{"action":"run_command"}}]}"#,
        r#"{"rawtext":[42]}"#,
        r#"{"rawtext":"not-an-array"}"#,
    ] {
        assert!(parse_raw_text(value).is_err(), "accepted {value}");
        assert!(normalize_json(TextKind::Json, value.to_owned()).is_err());
    }
}

#[test]
fn raw_text_input_depth_component_and_output_limits_are_explicit() {
    let minimal = r#"{"rawtext":[]}"#;
    let exact_input = format!(
        "{minimal}{}",
        " ".repeat(MAX_RAW_TEXT_INPUT_BYTES - minimal.len())
    );
    assert_eq!(exact_input.len(), MAX_RAW_TEXT_INPUT_BYTES);
    parse_raw_text(&exact_input).unwrap();
    assert!(matches!(
        parse_raw_text(&(exact_input + " ")),
        Err(UiPacketError::RawTextInputTooLarge {
            bytes,
            max: MAX_RAW_TEXT_INPUT_BYTES,
        }) if bytes == MAX_RAW_TEXT_INPUT_BYTES + 1
    ));

    let oversized = format!(
        "{{\"rawtext\":[{{\"text\":\"{}\"}}]}}",
        "x".repeat(MAX_RAW_TEXT_INPUT_BYTES)
    );
    assert!(matches!(
        parse_raw_text(&oversized),
        Err(UiPacketError::RawTextInputTooLarge { .. })
    ));

    let mut nested = r#"{"rawtext":[{"text":"leaf"}]}"#.to_owned();
    for _ in 1..MAX_RAW_TEXT_DEPTH {
        nested = format!(r#"{{"rawtext":[{nested}]}}"#);
    }
    parse_raw_text(&nested).unwrap();
    nested = format!(r#"{{"rawtext":[{nested}]}}"#);
    assert!(matches!(
        parse_raw_text(&nested),
        Err(UiPacketError::RawTextDepthExceeded {
            depth,
            max: MAX_RAW_TEXT_DEPTH,
        }) if depth == MAX_RAW_TEXT_DEPTH + 1
    ));

    let components = std::iter::repeat_n(r#"{"text":"x"}"#, MAX_RAW_TEXT_COMPONENTS + 1)
        .collect::<Vec<_>>()
        .join(",");
    assert!(matches!(
        parse_raw_text(&format!(r#"{{"rawtext":[{components}]}}"#)),
        Err(UiPacketError::RawTextComponentLimitExceeded { .. })
    ));

    let scores = std::iter::repeat_n(
        r#"{"score":{"name":"*","objective":"kills"}}"#,
        MAX_RAW_TEXT_NODES / 4 + 1,
    )
    .collect::<Vec<_>>()
    .join(",");
    assert!(matches!(
        parse_raw_text(&format!(r#"{{"rawtext":[{scores}]}}"#)),
        Err(UiPacketError::RawTextNodeLimitExceeded { .. })
    ));

    let exact_output = format!(
        "{{\"rawtext\":[{{\"text\":\"{}\"}}]}}",
        "x".repeat(MAX_RAW_TEXT_OUTPUT_BYTES)
    );
    assert_eq!(
        parse_raw_text(&exact_output).unwrap().literal_text().len(),
        MAX_RAW_TEXT_OUTPUT_BYTES
    );
    let output = format!(
        "{{\"rawtext\":[{{\"text\":\"{}\"}}]}}",
        "x".repeat(MAX_RAW_TEXT_OUTPUT_BYTES + 1)
    );
    assert!(matches!(
        parse_raw_text(&output),
        Err(UiPacketError::RawTextOutputTooLarge { .. })
    ));
}

#[test]
fn raw_text_with_document_counts_every_retained_component() {
    // A with-document retains one component per child (each child is its
    // own placeholder argument), so a document with N children costs N
    // components on top of the translate itself.
    let wide = |children: usize| {
        format!(
            r#"{{"rawtext":[{{"translate":"key","with":{{"rawtext":[{}]}}}}]}}"#,
            std::iter::repeat_n(r#"{"text":"x"}"#, children)
                .collect::<Vec<_>>()
                .join(",")
        )
    };

    let exact = parse_raw_text(&wide(MAX_RAW_TEXT_COMPONENTS - 1)).unwrap();
    assert_eq!(exact.components().len(), 1);
    let [RawTextComponent::Translate { with, .. }] = exact.components() else {
        panic!("one translate component with the document children as arguments");
    };
    assert_eq!(with.len(), MAX_RAW_TEXT_COMPONENTS - 1);

    assert!(matches!(
        parse_raw_text(&wide(MAX_RAW_TEXT_COMPONENTS)),
        Err(UiPacketError::RawTextComponentLimitExceeded {
            count,
            max: MAX_RAW_TEXT_COMPONENTS,
        }) if count == MAX_RAW_TEXT_COMPONENTS + 1
    ));
}

#[test]
fn raw_text_with_document_obeys_the_exact_node_boundary() {
    let scores = std::iter::repeat_n(r#"{"score":{"name":"*","objective":"kills"}}"#, 190)
        .collect::<Vec<_>>()
        .join(",");
    let value = format!(
        r#"{{"rawtext":[{scores},{{"translate":"key","with":{{"rawtext":[]}}}},{{"selector":"@a"}}]}}"#
    );

    parse_raw_text(&value).unwrap();
}

#[test]
fn nested_sequence_objects_are_counted_once_at_the_component_boundary() {
    let sequences = std::iter::repeat_n(r#"{"rawtext":[]}"#, MAX_RAW_TEXT_COMPONENTS)
        .collect::<Vec<_>>()
        .join(",");
    let document = parse_raw_text(&format!(r#"{{"rawtext":[{sequences}]}}"#)).unwrap();

    assert_eq!(document.components().len(), MAX_RAW_TEXT_COMPONENTS);
    assert_eq!(document.resolution(), RawTextResolution::LiteralOnly);
}

#[test]
fn raw_text_rejects_explicit_null_translation_arguments() {
    assert!(matches!(
        parse_raw_text(r#"{"rawtext":[{"translate":"key","with":null}]}"#),
        Err(UiPacketError::InvalidRawText)
    ));
}

#[test]
fn json_packet_translation_remains_typed_and_never_becomes_source_json() {
    let event = normalize_json(
        TextKind::Json,
        r#"{"rawtext":[{"translate":"multiplayer.player.joined","with":["Alice"]}]}"#.to_owned(),
    )
    .unwrap();
    assert_eq!(event.text.message, Arc::<str>::from(""));
    assert_eq!(
        event.document.resolution(),
        RawTextResolution::RequiresResolver
    );
    assert!(event.document.has_unresolved_components());
    assert!(matches!(
        &event.document.components()[0],
        RawTextComponent::Translate { key, .. } if key.as_ref() == "multiplayer.player.joined"
    ));
}

#[test]
fn title_object_actions_retain_typed_raw_text_without_json_leakage() {
    for (wire, expected) in [
        (TitleType::TitleTextObject, TitleAction::SetTitleJson),
        (TitleType::SubtitleTextObject, TitleAction::SetSubtitleJson),
        (TitleType::ActionbarTextObject, TitleAction::ActionBarJson),
    ] {
        let literal =
            normalize_title_object(wire, r#"{"rawtext":[{"text":"Human title"}]}"#).unwrap();
        assert_eq!(literal.action, expected);
        assert_eq!(literal.text.as_ref(), "Human title");
        assert!(!literal.text.contains("rawtext"));
        assert_eq!(
            literal
                .document
                .as_ref()
                .expect("object action retains RawText")
                .resolution(),
            RawTextResolution::LiteralOnly
        );

        let unresolved = normalize_title_object(
            wire,
            r#"{"rawtext":[{"text":"Human title"},{"selector":"@a"}]}"#,
        )
        .unwrap();
        assert_eq!(unresolved.action, expected);
        assert_eq!(unresolved.text.as_ref(), "Human title");
        assert!(!unresolved.text.contains("rawtext"));
        let document = unresolved
            .document
            .as_ref()
            .expect("object action retains RawText");
        assert_eq!(document.resolution(), RawTextResolution::RequiresResolver);
    }
}

#[test]
fn malformed_title_object_raw_text_fails_closed() {
    assert!(matches!(
        normalize_title_object(
            TitleType::TitleTextObject,
            r#"{"rawtext":[{"text":"ok","selector":"@a"}]}"#,
        ),
        Err(UiPacketError::InvalidRawText)
    ));
}

#[test]
fn resolver_substitutes_scores_translations_and_skips_selectors() {
    use std::sync::Arc;

    let document = parse_raw_text(
        r#"{"rawtext":[{"text":"= "},{"translate":"greet.pair","with":[{"text":"Hashim"},{"score":{"name":"*","objective":"coins"}}]},{"selector":"@a"},{"translate":"missing.key"}]}"#,
    )
    .unwrap();
    assert!(document.has_unresolved_components());

    let translate = |key: &str| -> Option<Arc<str>> {
        (key == "greet.pair").then(|| Arc::from("hello %s, you hold %1 coins (%%)"))
    };
    let score = |owner: &str, objective: &str| -> Option<i32> {
        (owner == "Reader" && objective == "coins").then_some(41)
    };
    let selector = |_: &str| -> Option<Arc<str>> { None };
    let resolved = document.resolve(&protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &score,
        selector: &selector,
    });

    assert_eq!(
        resolved.text,
        "= hello Hashim, you hold 41 coins (%)missing.key"
    );
    assert_eq!(resolved.unknown_translations, 1);
    assert_eq!(resolved.skipped_selectors, 1);
    assert_eq!(resolved.unresolved_scores, 0);
    assert!(!resolved.truncated);
}

#[test]
fn marked_rawtext_translation_keys_localize_formatting_and_arguments() {
    use std::sync::Arc;

    let translate =
        |key: &str| (key == "multiplayer.player.joined").then(|| Arc::from("%s joined the game"));
    let resolver = protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &|_, _| None,
        selector: &|_| None,
    };
    let document = parse_raw_text(
        r#"{"rawtext":[{"translate":"§e%multiplayer.player.joined","with":{"rawtext":[{"text":"ThirteenALJ"}]}}]}"#,
    )
    .unwrap();
    let resolved = document.resolve(&resolver);
    assert_eq!(resolved.text, "§eThirteenALJ joined the game");
    assert_eq!(resolved.unknown_translations, 0);

    let unknown =
        parse_raw_text(r#"{"rawtext":[{"translate":"§e%missing.player.joined"}]}"#).unwrap();
    let resolved = unknown.resolve(&resolver);
    assert_eq!(resolved.text, "§e%missing.player.joined");
    assert_eq!(resolved.unknown_translations, 1);
}

#[test]
fn marked_rawtext_translation_keys_stream_within_the_output_budget() {
    use std::sync::Arc;

    let document = parse_raw_text(&format!(
        r#"{{"rawtext":[{{"translate":"{}"}}]}}"#,
        "%k ".repeat(5_000)
    ))
    .unwrap();
    let expanded: Arc<str> = "a".repeat(1024 * 1024).into();
    let translate = |key: &str| (key == "k").then(|| Arc::clone(&expanded));
    let resolver = protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &|_, _| None,
        selector: &|_| None,
    };
    let (resolved, allocations) = test_alloc::measure(|| document.resolve(&resolver));
    assert_eq!(resolved.text.len(), MAX_RAW_TEXT_OUTPUT_BYTES);
    assert!(resolved.truncated);
    assert_eq!(resolved.unknown_translations, 0);
    assert!(
        allocations.bytes <= MAX_RAW_TEXT_OUTPUT_BYTES * 8,
        "{allocations:?}"
    );
}

#[test]
fn marked_rawtext_translation_keys_keep_output_within_the_expansion_budget() {
    use std::sync::Arc;

    let document = parse_raw_text(&format!(
        r#"{{"rawtext":[{{"translate":"{}"}}]}}"#,
        "%k ".repeat(5_000)
    ))
    .unwrap();
    let template: Arc<str> = "%s".repeat(512).into();
    let translate = |key: &str| (key == "k").then(|| Arc::clone(&template));
    let resolved = document.resolve(&protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &|_, _| None,
        selector: &|_| None,
    });
    assert_eq!(resolved.text, " ".repeat(5_000));
    assert!(!resolved.truncated);
    assert_eq!(resolved.unknown_translations, 0);
}

#[test]
fn marked_rawtext_translation_keys_bound_empty_substitution_work() {
    use std::cell::Cell;
    use std::sync::Arc;

    let document = parse_raw_text(&format!(
        r#"{{"rawtext":[{{"translate":"{}"}}]}}"#,
        "%k ".repeat(5_000)
    ))
    .unwrap();
    let template: Arc<str> = "%s".repeat(4_096).into();
    let lookups = Cell::new(0);
    let translate = |key: &str| {
        (key == "k").then(|| {
            lookups.set(lookups.get() + 1);
            Arc::clone(&template)
        })
    };
    let resolved = document.resolve(&protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &|_, _| None,
        selector: &|_| None,
    });
    let allowance = 2 * protocol::MAX_FORM_TEXT_EXPANSION_BYTES;
    let max_tokens = allowance.div_ceil(8_193) + 3;
    assert!(lookups.get() <= max_tokens, "{} lookups", lookups.get());
    assert!(resolved.truncated);
    assert_eq!(resolved.text, " ".repeat(allowance / 8_193));
    assert_eq!(resolved.unknown_translations, 0);
}

#[test]
fn marked_rawtext_translation_keeps_literals_when_lookahead_truncates() {
    use std::sync::Arc;

    let key = format!("%head {}", "%k ".repeat(4_200));
    let document = parse_raw_text(&format!(
        r#"{{"rawtext":[{{"translate":"{key}","with":[""]}}]}}"#
    ))
    .unwrap();
    let head: Arc<str> = "%.xf %1".into();
    let k: Arc<str> = "%1".repeat(4_096).into();
    let translate = |key: &str| match key {
        "head" => Some(Arc::clone(&head)),
        "k" => Some(Arc::clone(&k)),
        _ => None,
    };
    let resolved = document.resolve(&protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &|_, _| None,
        selector: &|_| None,
    });
    assert_eq!(resolved.text, "%.xf ");
    assert!(resolved.truncated);
    assert_eq!(resolved.unknown_translations, 0);
}

#[test]
fn marked_rawtext_translation_reserves_arguments_seen_by_lookahead() {
    use std::sync::Arc;

    let key = format!("{}%tail", "%k ".repeat(2_049));
    let document = parse_raw_text(&format!(
        r#"{{"rawtext":[{{"translate":"{key}","with":["","B"]}}]}}"#
    ))
    .unwrap();
    let k: Arc<str> = "%1".repeat(4_096).into();
    let tail: Arc<str> = "%s".into();
    let translate = |key: &str| match key {
        "k" => Some(Arc::clone(&k)),
        "tail" => Some(Arc::clone(&tail)),
        _ => None,
    };
    let resolved = document.resolve(&protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &|_, _| None,
        selector: &|_| None,
    });
    assert!(
        resolved.text.starts_with('B'),
        "{}",
        &resolved.text[..16.min(resolved.text.len())]
    );
    assert!(resolved.truncated);
    assert_eq!(resolved.unknown_translations, 0);
}

#[test]
fn resolver_output_is_bounded_and_missing_scores_degrade_to_empty_counted_text() {
    use std::sync::Arc;

    let document = parse_raw_text(
        r#"{"rawtext":[{"score":{"name":"Nobody","objective":"none"}},{"text":"tail"}]}"#,
    )
    .unwrap();
    let translate = |_: &str| -> Option<Arc<str>> { None };
    let score = |_: &str, _: &str| -> Option<i32> { None };
    let selector = |_: &str| -> Option<Arc<str>> { None };
    let resolver = protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &score,
        selector: &selector,
    };
    let resolved = document.resolve(&resolver);
    assert_eq!(resolved.text, "tail");
    assert_eq!(resolved.unresolved_scores, 1);

    // A pathological translation expansion cannot exceed the output budget.
    let long = parse_raw_text(&format!(
        r#"{{"rawtext":[{{"text":"{}"}},{{"translate":"big"}}]}}"#,
        "a".repeat(protocol::MAX_RAW_TEXT_OUTPUT_BYTES - 16)
    ))
    .unwrap();
    let expand = |_: &str| -> Option<Arc<str>> { Some(Arc::from("b".repeat(64).as_str())) };
    let resolved = long.resolve(&protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &expand,
        score: &score,
        selector: &selector,
    });
    assert!(resolved.text.len() <= protocol::MAX_RAW_TEXT_OUTPUT_BYTES);
    assert!(resolved.truncated);
}

#[test]
fn with_document_children_each_become_their_own_placeholder_argument() {
    use std::sync::Arc;

    // The nested-document `with` form is positionally identical to the list
    // form: every child component fills its own %N slot.
    let document = parse_raw_text(
        r#"{"rawtext":[{"translate":"pair.order","with":{"rawtext":[{"text":"first"},{"text":"second"}]}}]}"#,
    )
    .unwrap();
    let translate =
        |key: &str| -> Option<Arc<str>> { (key == "pair.order").then(|| Arc::from("%2 then %1")) };
    let score = |_: &str, _: &str| -> Option<i32> { None };
    let selector = |_: &str| -> Option<Arc<str>> { None };
    let resolved = document.resolve(&protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &score,
        selector: &selector,
    });
    assert_eq!(resolved.text, "second then first");
    assert_eq!(resolved.unknown_translations, 0);
}

#[test]
fn fixed_precision_forms_format_numeric_arguments_exactly() {
    use std::sync::Arc;

    let document = parse_raw_text(
        r#"{"rawtext":[{"translate":"stat.precise","with":[{"text":"3.14159"},{"text":"not a number"}]}]}"#,
    )
    .unwrap();
    let translate = |key: &str| -> Option<Arc<str>> {
        (key == "stat.precise").then(|| Arc::from("%.2f and %.2f and %.f"))
    };
    let score = |_: &str, _: &str| -> Option<i32> { None };
    let selector = |_: &str| -> Option<Arc<str>> { None };
    let resolved = document.resolve(&protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &score,
        selector: &selector,
    });
    // The numeric argument rounds to two decimals, the non-numeric argument
    // presents verbatim, and a malformed precision keeps its literal form.
    assert_eq!(resolved.text, "3.14 and not a number and %.f");
}

#[test]
fn selectors_resolve_from_lent_authority_and_otherwise_count_as_skipped() {
    use std::sync::Arc;

    let document = parse_raw_text(
        r#"{"rawtext":[{"selector":"@s"},{"text":" | "},{"selector":"@a"},{"text":" | "},{"selector":"@e[type=cow]"}]}"#,
    )
    .unwrap();
    let translate = |_: &str| -> Option<Arc<str>> { None };
    let score = |_: &str, _: &str| -> Option<i32> { None };
    let selector = |selector: &str| -> Option<Arc<str>> {
        match selector {
            "@s" => Some(Arc::from("Reader")),
            "@a" => Some(Arc::from("Reader, Steve")),
            _ => None,
        }
    };
    let resolved = document.resolve(&protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &score,
        selector: &selector,
    });
    assert_eq!(resolved.text, "Reader | Reader, Steve | ");
    assert_eq!(resolved.skipped_selectors, 1);
}

fn resolve_translation_template(
    template: &str,
    arguments: &[&str],
    prefix: &str,
) -> protocol::ResolvedRawText {
    let arguments: Vec<_> = arguments
        .iter()
        .map(|text| serde_json::json!({"text": text}))
        .collect();
    let json = serde_json::json!({"rawtext": [
        {"text": prefix},
        {"translate": "test.template", "with": arguments}
    ]});
    let document = parse_raw_text(&json.to_string()).unwrap();
    let translate = |key: &str| (key == "test.template").then(|| Arc::from(template));
    document.resolve(&protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &|_, _| None,
        selector: &|_| None,
    })
}

#[test]
fn bounded_translation_keeps_ordinary_placeholder_and_malformed_semantics() {
    let cases = [
        ("%s:%d:%s", "first:second:"),
        ("%2 %1 %1$s %2$d", "second first first second"),
        ("%% %10 %0 %9$s", "% first0 %0 %9"),
        ("%1$x %3$d", "firstx %3"),
        ("%.f %.12f %.xf %", "%.f %.12f %.xf %"),
    ];
    for (template, expected) in cases {
        let result = resolve_translation_template(template, &["first", "second"], "");
        assert_eq!(result.text, expected);
        assert!(!result.truncated);
        assert_eq!(result.unknown_translations, 0);
    }
}

#[test]
fn bounded_translation_preserves_complete_prefix_and_exact_truncation() {
    for length in [8191, 8192, 8193] {
        let template = "a".repeat(length);
        let result = resolve_translation_template(&template, &[], "");
        assert_eq!(
            result.text,
            "a".repeat(length.min(MAX_RAW_TEXT_OUTPUT_BYTES))
        );
        assert_eq!(result.truncated, length > MAX_RAW_TEXT_OUTPUT_BYTES);
    }
    for scalar in ["é", "世", "🌍"] {
        for remaining in 0..scalar.len() {
            let prefix = "p".repeat(MAX_RAW_TEXT_OUTPUT_BYTES - remaining);
            let template = format!("{scalar}Z");
            let result = resolve_translation_template(&template, &[], &prefix);
            assert_eq!(result.text, prefix);
            assert!(result.truncated);
        }
    }
    let argument = "a".repeat(MAX_RAW_TEXT_OUTPUT_BYTES);
    let result = resolve_translation_template(&"%1".repeat(128), &[&argument], "");
    assert_eq!(result.text, argument);
    assert!(result.truncated);
}

#[test]
fn bounded_translation_still_resolves_unused_nested_arguments_and_counters() {
    let document = parse_raw_text(r#"{"rawtext":[{"translate":"test.template","with":[{"text":"first"},{"translate":"unknown"},{"score":{"name":"Reader","objective":"missing"}},{"selector":"@e"}]}]}"#).unwrap();
    let translate = |key: &str| (key == "test.template").then(|| Arc::from("%1"));
    let result = document.resolve(&protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &|_, _| None,
        selector: &|_| None,
    });
    assert_eq!(result.text, "first");
    assert_eq!(result.unknown_translations, 1);
    assert_eq!(result.unresolved_scores, 1);
    assert_eq!(result.skipped_selectors, 1);
    assert!(!result.truncated);
}

#[test]
fn bounded_translation_keeps_parent_text_after_an_unused_argument_is_truncated() {
    let document =
        parse_raw_text(r#"{"rawtext":[{"translate":"outer","with":["%large"]},{"text":"tail"}]}"#)
            .unwrap();
    let large: Arc<str> = "x".repeat(MAX_RAW_TEXT_OUTPUT_BYTES + 1).into();
    let translate = |key: &str| match key {
        "outer" => Some(Arc::from("OK")),
        "large" => Some(Arc::clone(&large)),
        _ => None,
    };
    let resolved = document.resolve(&protocol::RawTextResolver {
        reader_name: "Reader",
        translate: &translate,
        score: &|_, _| None,
        selector: &|_| None,
    });
    assert_eq!(resolved.text, "OKtail");
    assert!(resolved.truncated);
}

#[test]
fn clipped_numeric_translation_arguments_keep_the_template_and_following_suffixes() {
    let number: Arc<str> = format!("0.{}", "0".repeat(MAX_RAW_TEXT_OUTPUT_BYTES)).into();
    for template in ["%.2f coins", "%.2f coins %1"] {
        let document = parse_raw_text(
            r#"{"rawtext":[{"translate":"coins","with":["%number","%number"]},{"text":" afterwards"}]}"#,
        )
        .unwrap();
        let result = document.resolve(&protocol::RawTextResolver {
            reader_name: "Player",
            translate: &|key| match key {
                "coins" => Some(Arc::from(template)),
                "number" => Some(Arc::clone(&number)),
                _ => None,
            },
            score: &|_, _| None,
            selector: &|_| None,
        });
        if template.ends_with("%1") {
            assert!(result.text.starts_with("0.00 coins 0."));
            assert!(!result.text.ends_with(" afterwards"));
        } else {
            assert_eq!(result.text, "0.00 coins afterwards");
        }
        assert!(result.truncated);
    }
}

#[test]
fn form_text_budget_charges_nested_arguments_and_later_literals_and_formats() {
    let budget = protocol::FormTextBudget::default();
    let padding = "p".repeat(protocol::MAX_FORM_TEXT_EXPANSION_BYTES - 64);
    assert_eq!(budget.copy(&padding), padding);
    let document = protocol::parse_raw_text(
        r#"{"rawtext":[{"translate":"outer","with":[{"translate":"inner"}]}]}"#,
    )
    .unwrap();
    let calls = std::cell::Cell::new(0);
    let translate = |key: &str| {
        calls.set(calls.get() + 1);
        Some(Arc::from(if key == "outer" {
            "%1"
        } else {
            "yyyyyyyyyyyyyyyyyyyy"
        }))
    };
    let resolver = protocol::RawTextResolver {
        reader_name: "",
        translate: &translate,
        score: &|_, _| None,
        selector: &|_| None,
    };
    let text = protocol::FormText::Raw(document);
    assert_eq!(budget.resolve(&text, &resolver), "y".repeat(20));
    // Both the nested argument and its parent output consumed twenty bytes.
    assert_eq!(
        budget.format_translation("%1", &["z".repeat(100)]),
        "z".repeat(24)
    );
    assert!(budget.copy("later literal").is_empty());
    assert!(budget.format_translation("later format", &[]).is_empty());
    assert!(budget.resolve(&text, &resolver).is_empty());
    assert_eq!(calls.get(), 2);
}

#[test]
fn form_translation_does_not_reserve_unused_template_bytes() {
    let template = "%s".repeat(protocol::MAX_FORM_JSON_BYTES / 2);
    let formatted = protocol::FormTextBudget::default().format_translation(&template, &[]);
    assert!(formatted.is_empty());
    assert_eq!(formatted.capacity(), 0);
}

#[test]
fn form_translation_formatting_keeps_long_labels_and_bounds_substitution_growth() {
    let long = "界".repeat(10_000);
    let arguments = [long.clone(), "5".into()];
    assert_eq!(
        protocol::FormTextBudget::default().format_translation("%1: %2", &arguments),
        format!("{long}: 5")
    );
    assert!(protocol::format_translation("%1: %2", &arguments).len() < long.len());
    let template = "%1".repeat(1_000);
    let (formatted, allocations) = test_alloc::measure(|| {
        protocol::FormTextBudget::default().format_translation(&template, &arguments)
    });
    let budget = protocol::MAX_FORM_TEXT_EXPANSION_BYTES;
    assert_eq!(formatted.len(), budget - budget % "界".len());
    assert!(formatted.chars().all(|character| character == '界'));
    assert!(formatted.capacity() <= budget);
    assert!(allocations.bytes <= budget * 4, "{allocations:?}");
}

#[test]
fn death_translation_resolves_marked_entity_parameters_once() {
    let translate = |key: &str| match key {
        "death.attack.mob" => Some(Arc::from("%1$s was slain by %2$s")),
        "entity.zombie.name" => Some(Arc::from("§aZombie§r")),
        "alias" => Some(Arc::from("%entity.zombie.name")),
        "wrap" => Some(Arc::from("[%1$s]")),
        _ => None,
    };
    for (argument, expected) in [
        ("%entity.zombie.name", "§aZombie§r"),
        ("%ENTITY.ZOMBIE.NAME", "§aZombie§r"),
        ("entity.zombie.name", "entity.zombie.name"),
        (
            "100% literal %entity.zombie.name",
            "100% literal %entity.zombie.name",
        ),
        ("%unknown.entity.name", "%unknown.entity.name"),
        ("%entity.zombie.name!", "%entity.zombie.name!"),
        ("%alias", "%entity.zombie.name"),
    ] {
        let document = parse_raw_text(
            &serde_json::json!({"rawtext": [{
                "translate": "death.attack.mob", "with": ["notchyves", argument]
            }]})
            .to_string(),
        )
        .unwrap();
        let resolved = document.resolve(&protocol::RawTextResolver {
            reader_name: "notchyves",
            translate: &translate,
            score: &|_, _| None,
            selector: &|_| None,
        });
        assert_eq!(resolved.text, format!("notchyves was slain by {expected}"));
    }
    let document = parse_raw_text(r#"{"rawtext":[{"translate":"wrap","with":[{"translate":"death.attack.mob","with":["notchyves","%entity.zombie.name"]}]}]}"#).unwrap();
    assert_eq!(
        document
            .resolve(&protocol::RawTextResolver {
                reader_name: "notchyves",
                translate: &translate,
                score: &|_, _| None,
                selector: &|_| None,
            })
            .text,
        "[notchyves was slain by §aZombie§r]"
    );
}

#[test]
fn localized_argument_expansion_bounds_catalog_work_and_output() {
    let document = parse_raw_text(r#"{"rawtext":[{"translate":"wrap","with":["%x"]}]}"#).unwrap();
    let expanded: Arc<str> = "x".repeat(MAX_RAW_TEXT_OUTPUT_BYTES + 1).into();
    let lookups = std::cell::Cell::new(0);
    let translate = |key: &str| match key {
        "wrap" => Some(Arc::from("%s")),
        "x" => {
            lookups.set(lookups.get() + 1);
            Some(Arc::clone(&expanded))
        }
        _ => None,
    };
    let resolved = document.resolve(&protocol::RawTextResolver {
        reader_name: "",
        translate: &translate,
        score: &|_, _| None,
        selector: &|_| None,
    });
    assert_eq!(lookups.get(), 1);
    assert_eq!(resolved.text.len(), MAX_RAW_TEXT_OUTPUT_BYTES);
    assert!(resolved.truncated);
    assert!(resolved.text.bytes().all(|byte| byte == b'x'));
}

#[test]
fn localized_arguments_preserve_omitted_scalar_truncation() {
    let document = parse_raw_text(r#"{"rawtext":[{"translate":"wrap","with":["%x"]}]}"#).unwrap();
    for scalar in ["é", "世", "🌍"] {
        for remaining in 0..scalar.len() {
            let initial = "a".repeat(MAX_RAW_TEXT_OUTPUT_BYTES - remaining);
            let translated: Arc<str> = format!("{initial}{scalar}Z").into();
            let translate = |key: &str| match key {
                "wrap" => Some(Arc::from("%s")),
                "x" => Some(Arc::clone(&translated)),
                _ => None,
            };
            let resolved = document.resolve(&protocol::RawTextResolver {
                reader_name: "",
                translate: &translate,
                score: &|_, _| None,
                selector: &|_| None,
            });
            assert_eq!(resolved.text, initial);
            assert!(resolved.truncated);
        }
    }
}
