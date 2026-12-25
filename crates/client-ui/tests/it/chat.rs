use std::sync::Arc;

use client_ui::ui_runtime::interaction::{dispatch_chat_ui_action, paste_chat_shortcut};
use client_ui::ui_runtime::{ChatFlushError, UiRuntime, flush_chat_sends};
use protocol::{
    ChatAutocompleteAction as ProtocolAutocompleteAction, ChatAutocompleteEvent, UiEvent,
    chat_text_packet,
};
use semantic_input::KeyboardKey;
use ui::{ChatClipboard, PointerPhase, UiAction, UiPoint};

use super::fixtures::{envelope, warp_tree};
use super::support::text;

mod mentions;
mod submission;

#[test]
fn actor_display_names_leave_login_chat_identity_intact() {
    let mut runtime = UiRuntime::new(1);
    runtime.set_chat_identity("Account Player".into(), "2535".into());
    for name in ["Ranked Nickname", "Renamed Player"] {
        runtime.set_local_player_display_name(name.into());
        assert_eq!(runtime.credits_player_name(), name);
        runtime.queue_chat_message("hello", 0).unwrap();
        let (sequence, packet) = runtime.next_chat_packet().unwrap().unwrap();
        assert_eq!(
            protocol::encode(&packet).unwrap(),
            protocol::encode(
                &protocol::chat_text_packet("Account Player", "2535", "hello").unwrap()
            )
            .unwrap()
        );
        assert!(runtime.confirm_chat_send(sequence));
    }
    runtime.begin_session(2);
    runtime.set_chat_identity("Next Account".into(), "".into());
    runtime.queue_chat_message("next", 1).unwrap();
    let (_, packet) = runtime.next_chat_packet().unwrap().unwrap();
    assert_eq!(
        protocol::encode(&packet).unwrap(),
        protocol::encode(&protocol::chat_text_packet("Next Account", "", "next").unwrap()).unwrap()
    );
}

#[test]
fn accepted_chat_send_clears_editor_and_session_replacement_attributes_drops() {
    let mut player_runtime = player_state::PlayerState::new(11);

    let mut runtime = UiRuntime::new(11);
    runtime.set_chat_identity(Arc::from("Player"), Arc::from("1234"));
    runtime.open_chat(&mut player_runtime);
    runtime.insert_chat_text("hello").unwrap();

    let request = runtime.queue_chat_send(100).unwrap();
    assert_eq!(request.session, 11);
    assert_eq!(request.sequence, 0);
    assert_eq!(request.message.as_ref(), "hello");
    assert!(runtime.chat_editor().as_str().is_empty());
    assert_eq!(runtime.pending_chat_sends().len(), 1);

    player_runtime.begin_session(12);
    runtime.begin_session(12);
    assert!(runtime.pending_chat_sends().is_empty());
    assert_eq!(runtime.dropped_unsent_chat_messages(), 1);
}

#[test]
fn chat_packet_build_preserves_pending_request_until_transport_ack() {
    let mut runtime = UiRuntime::new(3);
    runtime.set_chat_identity(Arc::from("Alex"), Arc::from("xuid"));
    runtime.insert_chat_text("ordered").unwrap();
    runtime.queue_chat_send(0).unwrap();

    let (sequence, _packet) = runtime.next_chat_packet().unwrap().unwrap();
    assert_eq!(sequence, 0);
    assert_eq!(runtime.pending_chat_sends().len(), 1);
    assert!(!runtime.confirm_chat_send(1));
    assert!(runtime.confirm_chat_send(sequence));
    assert!(runtime.pending_chat_sends().is_empty());
}

#[test]
fn slash_chat_submission_uses_command_transport_without_consuming_the_request() {
    let mut runtime = UiRuntime::new(3);
    runtime.set_chat_identity(Arc::from("Alex"), Arc::from("xuid"));
    runtime.insert_chat_text("/kill @s").unwrap();
    runtime.queue_chat_send(0).unwrap();

    let (sequence, packet) = runtime.next_chat_packet().unwrap().unwrap();

    assert_eq!(sequence, 0);
    assert_eq!(packet.kind().id(), 77);
    assert_eq!(runtime.pending_chat_sends().len(), 1);
}

struct ClipboardFixture(Option<Arc<str>>);

impl ChatClipboard for ClipboardFixture {
    type Error = ();

    /// Returns the fixture text once.
    fn read_text_bounded(
        &mut self,
        _maximum_bytes: usize,
    ) -> Result<Option<Arc<str>>, Self::Error> {
        Ok(self.0.take())
    }
}

#[test]
fn changed_editor_state_issues_one_complete_autocomplete_request_per_revision() {
    let mut player_runtime = player_state::PlayerState::new(5);

    let mut runtime = UiRuntime::new(5);
    runtime.open_chat(&mut player_runtime);

    runtime.insert_chat_text("").unwrap();
    assert!(runtime.take_chat_autocomplete_request().is_none());
    runtime.insert_chat_text("/gi").unwrap();
    let first = runtime.take_chat_autocomplete_request().unwrap();
    assert_eq!(first.session, 5);
    assert_eq!(first.input_revision, 1);
    assert_eq!(first.cursor_byte, 3);
    assert_eq!(first.input.as_ref(), "/gi");
    assert!(runtime.take_chat_autocomplete_request().is_none());

    runtime.move_chat_cursor_left();
    let second = runtime.take_chat_autocomplete_request().unwrap();
    assert_eq!(second.input_revision, 2);
    assert_eq!(second.cursor_byte, 2);
    assert_eq!(second.input.as_ref(), "/gi");
}

#[test]
fn autocomplete_response_and_ui_action_complete_the_editor_then_clear_on_close() {
    let mut player_runtime = player_state::PlayerState::new(2);

    let mut runtime = UiRuntime::new(2);
    runtime.open_chat(&mut player_runtime);
    runtime.insert_chat_text("/g").unwrap();
    let request = runtime.take_chat_autocomplete_request().unwrap();
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                2,
                1,
                UiEvent::ChatAutocomplete(ChatAutocompleteEvent {
                    enum_name: Arc::from("commands"),
                    action: ProtocolAutocompleteAction::Replace,
                    suggestions: Arc::from([Arc::from("/give"), Arc::from("/gamemode")]),
                }),
            ),
        )
        .unwrap();

    assert!(runtime.chat_suggestions().is_empty());
    assert!(runtime.complete_chat_autocomplete(&player_runtime, request));
    assert_eq!(runtime.chat_suggestions().len(), 2);
    runtime.handle_chat_ui_action(UiAction::Navigate([0, 1]));
    runtime.handle_chat_ui_action(UiAction::Accept);
    assert_eq!(runtime.chat_editor().as_str(), "/gamemode");

    runtime.close_chat();
    assert!(runtime.chat_suggestions().is_empty());
    assert!(runtime.take_chat_autocomplete_request().is_none());
}

#[test]
fn stale_autocomplete_request_cannot_apply_to_a_new_editor_revision() {
    let mut player_runtime = player_state::PlayerState::new(2);

    let mut runtime = UiRuntime::new(2);
    runtime.open_chat(&mut player_runtime);
    runtime.insert_chat_text("/g").unwrap();
    let stale = runtime.take_chat_autocomplete_request().unwrap();
    runtime.insert_chat_text("i").unwrap();
    runtime.take_chat_autocomplete_request().unwrap();
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                2,
                1,
                UiEvent::ChatAutocomplete(ChatAutocompleteEvent {
                    enum_name: Arc::from("commands"),
                    action: ProtocolAutocompleteAction::Replace,
                    suggestions: Arc::from([Arc::from("/give")]),
                }),
            ),
        )
        .unwrap();

    assert!(!runtime.complete_chat_autocomplete(&player_runtime, stale));
    assert!(runtime.chat_suggestions().is_empty());
}

#[test]
fn pending_autocomplete_request_is_serviced_once_against_catalog_revision() {
    let mut player_runtime = player_state::PlayerState::new(2);

    let mut runtime = UiRuntime::new(2);
    runtime.open_chat(&mut player_runtime);
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                2,
                1,
                UiEvent::ChatAutocomplete(ChatAutocompleteEvent {
                    enum_name: Arc::from("commands"),
                    action: ProtocolAutocompleteAction::Replace,
                    suggestions: Arc::from([Arc::from("/give")]),
                }),
            ),
        )
        .unwrap();
    runtime.insert_chat_text("/g").unwrap();

    assert!(runtime.service_pending_chat_autocomplete(&player_runtime));
    assert_eq!(runtime.chat_suggestions(), [Arc::from("/give")]);
    assert!(!runtime.service_pending_chat_autocomplete(&player_runtime));
}

#[test]
fn session_replacement_discards_the_prior_autocomplete_catalog() {
    let mut player_runtime = player_state::PlayerState::new(2);

    let mut runtime = UiRuntime::new(2);
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                2,
                1,
                UiEvent::ChatAutocomplete(ChatAutocompleteEvent {
                    enum_name: Arc::from("commands"),
                    action: ProtocolAutocompleteAction::Replace,
                    suggestions: Arc::from([Arc::from("/give")]),
                }),
            ),
        )
        .unwrap();
    player_runtime.begin_session(3);
    runtime.begin_session(3);
    runtime.open_chat(&mut player_runtime);
    runtime.insert_chat_text("/g").unwrap();

    assert!(runtime.service_pending_chat_autocomplete(&player_runtime));
    assert!(runtime.chat_suggestions().is_empty());
}

#[test]
fn history_navigation_replaces_the_presented_editor_text() {
    let mut player_runtime = player_state::PlayerState::new(4);

    let mut runtime = UiRuntime::new(4);
    runtime.open_chat(&mut player_runtime);
    runtime.insert_chat_text("first").unwrap();
    runtime.queue_chat_send(0).unwrap();
    runtime.insert_chat_text("second").unwrap();
    runtime.queue_chat_send(500).unwrap();

    assert!(runtime.show_older_chat_history());
    assert_eq!(runtime.chat_editor().as_str(), "second");
    assert!(runtime.show_older_chat_history());
    assert_eq!(runtime.chat_editor().as_str(), "first");
    assert!(runtime.show_newer_chat_history());
    assert_eq!(runtime.chat_editor().as_str(), "second");
}

#[test]
fn fifo_flush_retries_backpressure_and_confirms_only_accepted_packets() {
    let mut runtime = UiRuntime::new(9);
    runtime.set_chat_identity(Arc::from("Alex"), Arc::from("xuid"));
    runtime.insert_chat_text("one").unwrap();
    runtime.queue_chat_send(0).unwrap();
    runtime.insert_chat_text("two").unwrap();
    runtime.queue_chat_send(500).unwrap();

    let error = flush_chat_sends(&mut runtime, 8, |_session, _sequence, _action, _packet| {
        Err("full")
    })
    .unwrap_err();
    assert_eq!(error, ChatFlushError::Transport("full"));
    assert_eq!(runtime.pending_chat_sends().len(), 2);
    assert_eq!(runtime.in_flight_chat_sends(), 0);

    // The transport refuses the second message; only the first is in flight.
    let mut attempts = 0;
    assert_eq!(
        flush_chat_sends(&mut runtime, 8, |_session, sequence, _action, _packet| {
            attempts += 1;
            if sequence == 0 { Ok(()) } else { Err("full") }
        }),
        Err(ChatFlushError::Transport("full"))
    );
    assert_eq!(attempts, 2);
    assert_eq!(runtime.in_flight_chat_sends(), 1);

    assert_eq!(
        flush_chat_sends(&mut runtime, 8, |session, sequence, action, packet| {
            assert_eq!((session, sequence), (9, 1));
            assert_eq!(action, None);
            assert_eq!(packet, chat_text_packet("Alex", "xuid", "two").unwrap());
            Ok::<_, &str>(())
        })
        .unwrap(),
        1
    );
    assert_eq!(
        flush_chat_sends(
            &mut runtime,
            8,
            |_session, _sequence, _action, _packet| -> Result<(), &str> {
                panic!("an in-flight chat packet cannot be enqueued twice")
            }
        )
        .unwrap(),
        0
    );
    assert!(!runtime.acknowledge_chat_send(8, 0));
    assert!(
        !runtime.acknowledge_chat_send(9, 1),
        "acknowledgements arrive in send order"
    );
    assert!(runtime.acknowledge_chat_send(9, 0));
    assert!(runtime.acknowledge_chat_send(9, 1));
    assert!(runtime.pending_chat_sends().is_empty());
    assert_eq!(runtime.in_flight_chat_sends(), 0);
}

/// A burst of ordinary messages must not trickle out one per acknowledgement.
#[test]
fn queued_messages_all_leave_in_the_frame_they_are_submitted() {
    let mut runtime = UiRuntime::new(4);
    runtime.set_chat_identity(Arc::from("Alex"), Arc::from("xuid"));
    for (message, at) in [("one", 0), ("/spawn", 1), ("three", 2)] {
        runtime.insert_chat_text(message).unwrap();
        runtime.queue_chat_send(at).unwrap();
    }

    let mut sent = Vec::new();
    assert_eq!(
        flush_chat_sends(&mut runtime, 8, |session, sequence, action, packet| {
            assert_eq!((session, action), (4, None));
            sent.push((sequence, packet));
            Ok::<_, &str>(())
        })
        .unwrap(),
        3
    );
    assert_eq!(
        sent.iter()
            .map(|(sequence, _)| *sequence)
            .collect::<Vec<_>>(),
        [0, 1, 2]
    );
    assert_eq!(sent[1].1.kind().id(), 77, "the command keeps its transport");
    for sequence in 0..3 {
        assert!(runtime.acknowledge_chat_send(4, sequence));
    }
    assert!(runtime.pending_chat_sends().is_empty());
}

/// The transfer barrier needs its command alone on the wire until acknowledged.
#[test]
fn fast_transfer_messages_stay_serialized() {
    let mut runtime = UiRuntime::new(5);
    runtime.set_chat_identity(Arc::from("Alex"), Arc::from("xuid"));
    for (message, at) in [("before", 0), ("/transfer sm3", 1), ("after", 2)] {
        runtime.insert_chat_text(message).unwrap();
        runtime.queue_chat_send(at).unwrap();
    }
    let flush = |runtime: &mut UiRuntime| {
        let mut sent = Vec::new();
        flush_chat_sends(runtime, 8, |_session, sequence, action, _packet| {
            sent.push((sequence, action.is_some()));
            Ok::<_, &str>(())
        })
        .unwrap();
        sent
    };

    assert_eq!(flush(&mut runtime), [(0, false)]);
    assert!(
        flush(&mut runtime).is_empty(),
        "the transfer waits for earlier sends"
    );
    assert!(runtime.acknowledge_chat_send(5, 0));
    assert_eq!(flush(&mut runtime), [(1, true)]);
    assert!(
        flush(&mut runtime).is_empty(),
        "later messages wait for the transfer"
    );
    assert!(runtime.acknowledge_chat_send(5, 1));
    assert_eq!(flush(&mut runtime), [(2, false)]);
}

#[test]
fn fast_transfer_action_is_exact_and_carries_session_ordinal_identity() {
    let mut runtime = UiRuntime::new(7);
    runtime.set_chat_identity(Arc::from("Alex"), Arc::from("xuid"));
    runtime.insert_chat_text("/transfer sm3").unwrap();
    runtime.queue_chat_send(0).unwrap();

    let mut observed = None;
    flush_chat_sends(&mut runtime, 1, |session, sequence, action, packet| {
        assert_eq!(packet.kind().id(), 77, "expected CommandRequest packet ID");
        observed = action.map(|action| {
            action.marker(
                client_ui::diagnostic_markers::FAST_TRANSFER_ACTION,
                session,
                sequence,
                1_000_000,
            )
        });
        Ok::<_, &str>(())
    })
    .unwrap();
    assert_eq!(
        observed,
        Some(format!(
            "{}={{\"action_ordinal\":0,\"command\":\"/transfer sm3\",\"kind\":\"command_sent\",\"schema\":\"rust-mcbe-fast-transfer-action-v1\",\"sent_unix_ms\":1000000,\"session_generation\":7}}",
            client_ui::diagnostic_markers::FAST_TRANSFER_ACTION,
        ))
    );
}

#[test]
fn session_replacement_clears_editor_autocomplete_and_old_outbox() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    runtime.open_chat(&mut player_runtime);
    runtime.insert_chat_text("/old").unwrap();
    runtime.queue_chat_send(0).unwrap();
    runtime.insert_chat_text("/draft").unwrap();
    assert!(runtime.take_chat_autocomplete_request().is_some());

    player_runtime.begin_session(2);
    runtime.begin_session(2);

    assert!(!runtime.chat_focused());
    assert!(runtime.chat_editor().as_str().is_empty());
    assert!(runtime.chat_suggestions().is_empty());
    assert!(runtime.pending_chat_sends().is_empty());
    assert_eq!(runtime.dropped_unsent_chat_messages(), 1);
}

#[test]
fn control_or_command_v_uses_the_bounded_clipboard_adapter() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    runtime.open_chat(&mut player_runtime);
    let mut clipboard = ClipboardFixture(Some(Arc::from("bounded paste")));

    assert!(paste_chat_shortcut(
        &mut runtime,
        KeyboardKey::KeyV,
        &[KeyboardKey::ControlLeft],
        &mut clipboard,
    ));
    assert_eq!(runtime.chat_editor().as_str(), "bounded paste");

    assert!(!paste_chat_shortcut(
        &mut runtime,
        KeyboardKey::KeyV,
        &[],
        &mut ClipboardFixture(None),
    ));
}

#[test]
fn accept_and_cancel_actions_close_chat_and_restore_gameplay_authority() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    runtime.open_chat(&mut player_runtime);
    runtime.insert_chat_text("hello").unwrap();
    assert!(dispatch_chat_ui_action(
        &mut runtime,
        UiAction::Accept,
        None,
        0,
    ));
    assert!(!runtime.chat_focused());
    assert_eq!(runtime.pending_chat_sends().len(), 1);

    runtime.open_chat(&mut player_runtime);
    assert!(dispatch_chat_ui_action(
        &mut runtime,
        UiAction::Cancel,
        None,
        1,
    ));
    assert!(!runtime.chat_focused());
}

#[test]
fn provided_suggestion_hit_selects_the_matching_scrolled_row() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    runtime.open_chat(&mut player_runtime);
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                1,
                1,
                UiEvent::ChatAutocomplete(ChatAutocompleteEvent {
                    enum_name: Arc::from("commands"),
                    action: ProtocolAutocompleteAction::Replace,
                    suggestions: (0..12)
                        .map(|index| Arc::from(format!("/s{index}")))
                        .collect::<Vec<_>>()
                        .into(),
                }),
            ),
        )
        .unwrap();
    runtime.insert_chat_text("/").unwrap();
    assert!(runtime.service_pending_chat_autocomplete(&player_runtime));
    for _ in 0..10 {
        runtime.handle_chat_ui_action(UiAction::Navigate([0, 1]));
    }
    assert_eq!(runtime.chat_selected_suggestion(), Some(10));

    assert!(runtime.handle_chat_ui_action_with_suggestion_hit(
        UiAction::PointerPrimary {
            position: UiPoint::new(20.0, 533.0).unwrap(),
            phase: PointerPhase::Pressed,
        },
        Some(4),
    ));
    assert_eq!(runtime.chat_editor().as_str(), "/s4");
}

#[test]
fn command_tree_drives_suggestions_usage_and_mid_line_token_replacement() {
    let mut player_runtime = player_state::PlayerState::new(2);

    let mut runtime = UiRuntime::new(2);
    runtime.open_chat(&mut player_runtime);
    runtime
        .apply(
            &mut player_runtime,
            envelope(2, 1, UiEvent::AvailableCommands(warp_tree())),
        )
        .unwrap();
    runtime.insert_chat_text("/warp fa").unwrap();
    assert!(runtime.service_pending_chat_autocomplete(&player_runtime));
    assert_eq!(
        runtime.chat_suggestions(),
        [Arc::from("far"), Arc::from("fast")]
    );
    assert_eq!(
        runtime.chat_usage_hint(),
        Some("/warp <fast|far|slow> <who>")
    );

    runtime.handle_chat_ui_action(UiAction::Navigate([0, 1]));
    runtime.handle_chat_ui_action(UiAction::Accept);
    assert_eq!(runtime.chat_editor().as_str(), "/warp fast");
}

#[test]
fn sending_a_command_clears_the_usage_hint_for_the_next_chat_message() {
    let mut player = player_state::PlayerState::new(2);
    let mut runtime = UiRuntime::new(2);
    runtime.open_chat(&mut player);
    runtime
        .apply(
            &mut player,
            envelope(2, 1, UiEvent::AvailableCommands(warp_tree())),
        )
        .unwrap();
    runtime.insert_chat_text("/warp f").unwrap();
    assert!(runtime.service_pending_chat_autocomplete(&player));
    assert!(runtime.chat_usage_hint().is_some());

    runtime.queue_chat_send(0).unwrap();
    assert!(runtime.chat_focused());
    assert!(runtime.chat_usage_hint().is_none());
    assert!(runtime.chat_suggestions().is_empty());
    assert!(!runtime.chat_autocomplete_requested());
}

#[test]
fn tab_inserts_then_cycles_the_same_suggestion_list() {
    let mut player_runtime = player_state::PlayerState::new(2);

    let mut runtime = UiRuntime::new(2);
    runtime.open_chat(&mut player_runtime);
    runtime
        .apply(
            &mut player_runtime,
            envelope(2, 1, UiEvent::AvailableCommands(warp_tree())),
        )
        .unwrap();
    runtime.insert_chat_text("/warp f").unwrap();
    assert!(runtime.service_pending_chat_autocomplete(&player_runtime));

    assert!(runtime.handle_chat_ui_action(UiAction::TabNext));
    assert_eq!(runtime.chat_editor().as_str(), "/warp far");
    assert!(runtime.handle_chat_ui_action(UiAction::TabNext));
    assert_eq!(runtime.chat_editor().as_str(), "/warp fast");
    assert!(runtime.handle_chat_ui_action(UiAction::TabNext));
    assert_eq!(runtime.chat_editor().as_str(), "/warp far");
    assert_eq!(runtime.chat_suggestions().len(), 2);
    assert!(runtime.take_chat_autocomplete_request().is_none());
}

#[test]
fn typing_after_tab_restarts_completion() {
    let mut player_runtime = player_state::PlayerState::new(2);

    let mut runtime = UiRuntime::new(2);
    runtime.open_chat(&mut player_runtime);
    runtime
        .apply(
            &mut player_runtime,
            envelope(2, 1, UiEvent::AvailableCommands(warp_tree())),
        )
        .unwrap();
    runtime.insert_chat_text("/warp f").unwrap();
    assert!(runtime.service_pending_chat_autocomplete(&player_runtime));
    runtime.handle_chat_ui_action(UiAction::TabNext);
    runtime.insert_chat_text(" ").unwrap();
    assert!(runtime.take_chat_autocomplete_request().is_some());
    assert!(runtime.chat_suggestions().is_empty());
}

#[test]
fn local_chat_line_does_not_consume_the_next_server_sequence() {
    let mut player_runtime = player_state::PlayerState::new(2);

    let mut runtime = UiRuntime::new(2);
    runtime.push_local_chat_line(Arc::from("Saved screenshot as a.png"), 5);
    runtime.push_local_chat_line(Arc::from("Saved screenshot as b.png"), 6);
    runtime
        .apply(&mut player_runtime, envelope(2, 0, text("server")))
        .unwrap();
    assert_eq!(runtime.chat().messages().len(), 3);
}
