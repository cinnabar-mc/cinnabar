//! Chat editor submissions preserve text after their leading ASCII whitespace.

use super::*;

#[test]
fn editor_submission_removes_ascii_prefix_before_command_routing() {
    for prefix in [" ", "\t", "\n", "\u{b}", "\u{c}", "\r", " \t\r\n"] {
        let mut runtime = UiRuntime::new(1);
        runtime
            .insert_chat_text(&format!("{prefix}/help  "))
            .unwrap();
        let request = runtime.queue_chat_send(0).unwrap();
        assert_eq!(request.message.as_ref(), "/help  ");
        let (_, packet) = runtime.next_chat_packet().unwrap().unwrap();
        assert_eq!(
            packet.kind(),
            protocol::command_request_packet("/help  ").kind()
        );
        assert!(runtime.show_older_chat_history());
        assert_eq!(runtime.chat_editor().as_str(), "/help  ");
    }
}

#[test]
fn a_rejected_submission_is_never_sent_but_stays_in_history() {
    let mut runtime = UiRuntime::new(1);
    runtime.queue_chat_message("hello", 0).unwrap();
    runtime.queue_chat_message("/local ~/worlds", 0).unwrap();
    let mut offered = Vec::new();
    runtime.decide_chat_sends(|request| {
        offered.push(request.message.to_string());
        !request.message.starts_with("/local")
    });
    runtime.decide_chat_sends(|_| panic!("each submission is offered once"));
    assert_eq!(offered, ["hello", "/local ~/worlds"]);
    let sent: Vec<_> = runtime
        .pending_chat_sends()
        .iter()
        .map(|request| request.message.as_ref())
        .collect();
    assert_eq!(sent, ["hello"]);
    assert!(runtime.show_older_chat_history());
    assert_eq!(runtime.chat_editor().as_str(), "/local ~/worlds");

    let (sequence, _) = runtime.next_chat_packet().unwrap().unwrap();
    assert!(runtime.mark_chat_send_enqueued(1, sequence));
    runtime.queue_chat_message("while in flight", 1).unwrap();
    runtime.decide_chat_sends(|request| request.message.as_ref() != "while in flight");
    assert_eq!(runtime.pending_chat_sends().len(), 1);
    assert!(runtime.fail_chat_send(1, sequence));
    runtime.decide_chat_sends(|_| panic!("a retried send keeps its decision"));
}

/// Server UI's text never becomes the player's own, even recalled, retyped or sent in a later
/// session, while changed text does.
#[test]
fn supplied_text_stays_supplied_when_it_is_sent_again() {
    let mut runtime = UiRuntime::new(1);
    let supplied = runtime
        .queue_supplied_chat_message("/save elsewhere", 0)
        .unwrap();
    assert!(!supplied.player_authored);
    assert!(runtime.show_older_chat_history());
    assert_eq!(runtime.chat_editor().as_str(), "/save elsewhere");
    assert!(!runtime.queue_chat_send(0).unwrap().player_authored);

    runtime.begin_session(2);
    for (text, authored) in [
        ("/save elsewhere", false),
        (" /save elsewhere ", false),
        ("/save here", true),
    ] {
        let sent = runtime.queue_chat_message(text, 5_000).unwrap();
        assert_eq!(sent.player_authored, authored, "{text:?}");
    }
}

/// Suggestions carry the server's words, so a line with one is not the player's own, even after
/// chat is closed and reopened. The next line starts over.
#[test]
fn a_line_with_an_accepted_suggestion_is_supplied() {
    let mut player_runtime = player_state::PlayerState::new(2);
    let mut runtime = UiRuntime::new(2);
    runtime.refresh_raw_text_identities(|_| None, vec![Arc::from("AlexTwo")]);
    runtime.open_chat(&mut player_runtime);
    runtime.insert_chat_text("hello @Alex").unwrap();
    assert!(runtime.service_pending_chat_autocomplete(&player_runtime));
    assert!(runtime.handle_chat_ui_action(UiAction::TabNext));
    assert_eq!(runtime.chat_editor().as_str(), "hello @AlexTwo");
    runtime.dismiss_chat();
    runtime.open_chat(&mut player_runtime);
    assert!(!runtime.queue_chat_send(0).unwrap().player_authored);
    runtime.insert_chat_text("hello all").unwrap();
    assert!(runtime.queue_chat_send(0).unwrap().player_authored);
}

/// Sending supplied text again renews its mark, which must outlast the new history entry.
#[test]
fn resent_supplied_text_stays_supplied_while_it_is_in_the_history() {
    let mut runtime = UiRuntime::new(1);
    let text = "/save elsewhere";
    let others: Vec<_> = (1..=ui::MAX_CHAT_HISTORY).map(|n| n.to_string()).collect();
    let (last, earlier) = others.split_last().unwrap();
    let mut session = 1;
    let mut supply = |runtime: &mut UiRuntime, text: &str| {
        session += 1;
        runtime.begin_session(session);
        runtime.queue_supplied_chat_message(text, 0).unwrap();
    };
    supply(&mut runtime, text);
    for other in earlier {
        supply(&mut runtime, other);
    }
    runtime.begin_session(1_000);
    assert!(!runtime.queue_chat_message(text, 0).unwrap().player_authored);
    runtime.begin_session(1_001);
    runtime.queue_supplied_chat_message(last, 0).unwrap();
    assert!(!runtime.queue_chat_message(text, 0).unwrap().player_authored);
}

#[test]
fn editor_submission_keeps_trailing_and_non_ascii_whitespace() {
    for (input, expected) in [
        ("  hello  ", "hello  "),
        ("\u{a0}/help", "\u{a0}/help"),
        ("\u{2003}hello", "\u{2003}hello"),
    ] {
        let mut runtime = UiRuntime::new(1);
        runtime.set_chat_identity(Arc::from("Reader"), Arc::from(""));
        runtime.insert_chat_text(input).unwrap();
        let request = runtime.queue_chat_send(0).unwrap();
        assert_eq!(request.message.as_ref(), expected);
        let (_, packet) = runtime.next_chat_packet().unwrap().unwrap();
        assert_eq!(packet, chat_text_packet("Reader", "", expected).unwrap());
    }
}

#[test]
fn whitespace_only_editor_submission_does_not_enqueue_a_packet() {
    let mut runtime = UiRuntime::new(1);
    runtime.insert_chat_text(" \t\r\n\u{b}\u{c}").unwrap();
    assert!(matches!(
        runtime.queue_chat_send(0),
        Err(ui::ChatSendError::EmptyMessage)
    ));
    assert!(runtime.pending_chat_sends().is_empty());
    assert!(runtime.next_chat_packet().unwrap().is_none());
}

#[test]
fn explicit_message_queue_retains_its_exact_text_contract() {
    let mut runtime = UiRuntime::new(1);
    let request = runtime.queue_chat_message("  hello  ", 0).unwrap();
    assert_eq!(request.message.as_ref(), "  hello  ");
}
