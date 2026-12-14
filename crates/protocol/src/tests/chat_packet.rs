use bedrock_protocol_1_26_70::{
    packets::Chat,
    types::{ChatFormatting, SignedChat},
};
use protocol::{
    Packet, TextCategory, TextKind, UiEvent, WorldEvent, decode_batch, encode, into_world_event,
};

/// Builds a Managed Chat packet with every signed field set except the ones a test overrides.
fn chat(scan_text: &str, redacted_text: &str, author_name: &str) -> Chat {
    Chat {
        signed_chat: SignedChat {
            key_id: "key-1".into(),
            sender_id: "2535501234".into(),
            message_id: "message-1".into(),
            scan_text: scan_text.into(),
            redacted_text: redacted_text.into(),
            author_name: author_name.into(),
            signature: "signature".into(),
        },
        room_id: None,
        formatting: None,
    }
}

/// Normalizes a packet through the world receive path and returns its Text event.
fn normalize(packet: Packet) -> protocol::TextEvent {
    match into_world_event(packet, 0).expect("normalize admitted Chat") {
        Some(WorldEvent::Ui(UiEvent::Text(event))) => event,
        other => panic!("expected literal Text, got {other:?}"),
    }
}

#[test]
fn managed_chat_reaches_the_chat_feed_as_an_authored_row() {
    let event = normalize(Packet::new(chat("hello server", "", "Steve")));
    assert_eq!(event.category, TextCategory::Authored);
    assert_eq!(event.kind, TextKind::Chat);
    assert!(!event.needs_translation);
    assert_eq!(event.source.as_deref(), Some("[Unverified] Steve"));
    assert_eq!(event.message.as_ref(), "hello server");
    assert!(event.parameters.is_empty());
    assert!(event.xuid.is_empty());
    assert!(event.platform_chat_id.is_empty());
    assert_eq!(event.filtered_message, None);
}

#[test]
fn managed_chat_preserves_both_decorated_forms() {
    let mut packet = chat("a bad hello", "a **** hello", "Steve");
    packet.formatting = Some(ChatFormatting {
        message_prefix: Some("§7".into()),
        ..ChatFormatting::default()
    });
    let event = normalize(Packet::new(packet));
    assert_eq!(event.message.as_ref(), "§7a bad hello");
    assert_eq!(event.filtered_message.as_deref(), Some("§7a **** hello"));
}

#[test]
fn managed_chat_renders_server_formatting_around_the_signed_name_and_message() {
    let mut packet = chat("hello", "", "Steve");
    packet.formatting = Some(ChatFormatting {
        name_prefix: Some("[VIP] ".into()),
        name_postfix: Some("§r".into()),
        message_prefix: Some("§7".into()),
        message_postfix: Some("!".into()),
    });
    let event = normalize(Packet::new(packet));
    assert_eq!(event.source.as_deref(), Some("[Unverified] [VIP] Steve§r"));
    assert_eq!(event.message.as_ref(), "§7hello!");
}

#[test]
fn managed_chat_without_an_author_name_omits_name_decorations() {
    let mut packet = chat("server announcement", "", "");
    packet.formatting = Some(ChatFormatting {
        name_prefix: Some("[VIP] ".into()),
        name_postfix: None,
        message_prefix: Some("§7".into()),
        message_postfix: None,
    });
    let event = normalize(Packet::new(packet));
    assert_eq!(event.source.as_deref(), Some("[Unverified]"));
    assert_eq!(event.message.as_ref(), "§7server announcement");
}

#[test]
fn managed_chat_survives_the_wire_receive_path() {
    let mut packet = chat("hello server", "", "Steve");
    packet.room_id = Some("room-1".into());
    let bytes = encode(&Packet::new(packet)).expect("encode Chat");
    let decoded = decode_batch(bytes)
        .expect("admit Chat")
        .pop()
        .expect("one packet");
    let event = normalize(decoded);
    assert_eq!(event.source.as_deref(), Some("[Unverified] Steve"));
    assert_eq!(event.message.as_ref(), "hello server");
}
