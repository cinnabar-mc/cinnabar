use std::sync::Arc;

use ui::{
    ChatAutocompleteAction, ChatAutocompleteApply, ChatAutocompleteDelta, ChatAutocompleteResponse,
    ChatAutocompleteState, ChatClipboard, ChatEditor, ChatEditorError, ChatHistory, ChatPasteError,
    ChatRateLimit, ChatSendError, ChatSendQueue, MAX_CHAT_AUTOCOMPLETE,
    MAX_CHAT_AUTOCOMPLETE_BYTES, MAX_CHAT_HISTORY, MAX_CHAT_INPUT_BYTES, UiAction,
};

#[derive(Default)]
struct ClipboardFixture {
    requested_maximum: Option<usize>,
    value: Option<Arc<str>>,
}

impl ChatClipboard for ClipboardFixture {
    type Error = ();

    fn read_text_bounded(&mut self, maximum_bytes: usize) -> Result<Option<Arc<str>>, Self::Error> {
        self.requested_maximum = Some(maximum_bytes);
        Ok(self.value.take())
    }
}

#[test]
fn editor_never_splits_utf8_and_caps_clipboard_before_commit() {
    let mut editor = ChatEditor::new(16).unwrap();
    editor.insert("a🙂bc").unwrap();
    editor.move_left();
    editor.backspace();
    assert_eq!(editor.as_str(), "a🙂c");
    assert!(core::str::from_utf8(editor.bytes()).is_ok());

    let before = editor.clone();
    assert_eq!(
        editor.insert("0123456789abcdef"),
        Err(ChatEditorError::InputTooLong { maximum: 16 })
    );
    assert_eq!(editor, before);
}

#[test]
fn selection_replacement_and_deletion_use_character_boundaries() {
    let mut editor = ChatEditor::new(MAX_CHAT_INPUT_BYTES).unwrap();
    editor.insert("one🙂two").unwrap();
    editor.select_left();
    editor.select_left();
    editor.select_left();
    editor.insert("2").unwrap();
    assert_eq!(editor.as_str(), "one🙂2");

    editor.select_left();
    editor.select_left();
    editor.backspace();
    assert_eq!(editor.as_str(), "one");
    assert!(editor.selection().is_none());
}

#[test]
fn word_moves_jump_whole_words_and_extend_selections() {
    let mut editor = ChatEditor::new(MAX_CHAT_INPUT_BYTES).unwrap();
    editor.insert("/tp  🙂me there").unwrap();
    editor.move_word_left(false);
    assert_eq!(&editor.as_str()[editor.cursor_byte()..], "there");
    editor.move_word_left(false);
    assert_eq!(&editor.as_str()[editor.cursor_byte()..], "🙂me there");
    editor.move_word_left(false);
    editor.move_word_left(false);
    assert_eq!(editor.cursor_byte(), 0);

    editor.move_word_right(false);
    assert_eq!(&editor.as_str()[editor.cursor_byte()..], "🙂me there");
    editor.move_word_right(true);
    assert_eq!(&editor.as_str()[editor.selection().unwrap()], "🙂me ");
    editor.move_word_right(true);
    editor.move_word_right(true);
    assert_eq!(editor.cursor_byte(), editor.len_bytes());
    assert_eq!(&editor.as_str()[editor.selection().unwrap()], "🙂me there");

    editor.move_word_left(false);
    assert!(editor.selection().is_none());
    assert_eq!(&editor.as_str()[editor.cursor_byte()..], "there");
}

#[test]
fn word_deletes_remove_whole_words_or_the_selection() {
    let mut editor = ChatEditor::new(MAX_CHAT_INPUT_BYTES).unwrap();
    editor.insert("/tp  🙂me there").unwrap();
    editor.backspace_word();
    assert_eq!(editor.as_str(), "/tp  🙂me ");
    editor.backspace_word();
    assert_eq!(editor.as_str(), "/tp  ");

    editor.insert("a b").unwrap();
    editor.move_home(false);
    editor.delete_word();
    assert_eq!(editor.as_str(), "a b");
    assert_eq!(editor.cursor_byte(), 0);

    editor.move_end(true);
    editor.backspace_word();
    assert_eq!(editor.as_str(), "");
    editor.delete_word();
    editor.backspace_word();
    assert_eq!(editor.as_str(), "");
}

#[test]
fn placed_cursor_snaps_back_to_a_character_boundary_inside_the_text() {
    let mut editor = ChatEditor::new(16).unwrap();
    editor.insert("a🙂b").unwrap();
    editor.move_home(false);
    editor.move_end(true);
    editor.place_cursor(3);
    assert_eq!(editor.cursor_byte(), 1, "inside the emoji lands before it");
    assert!(editor.selection().is_none());
    editor.place_cursor(usize::MAX);
    assert_eq!(editor.cursor_byte(), editor.len_bytes());
}

#[test]
fn loaded_text_past_the_maximum_stays_whole_and_only_refuses_growth() {
    let mut editor = ChatEditor::new(4).unwrap();
    editor.set_text("abcdef");
    assert_eq!((editor.as_str(), editor.cursor_byte()), ("abcdef", 6));
    assert_eq!(editor.remaining_insert_capacity(), 0);
    assert!(editor.insert("g").is_err());
    editor.backspace();
    assert_eq!(editor.as_str(), "abcde");
    editor.move_home(false);
    editor.move_end(true);
    assert_eq!(editor.remaining_insert_capacity(), 4);
    editor.insert("xy").unwrap();
    assert_eq!(editor.as_str(), "xy");
}

#[test]
fn clipboard_is_bounded_by_remaining_capacity_before_read() {
    let mut editor = ChatEditor::new(8).unwrap();
    editor.insert("abc").unwrap();
    let mut clipboard = ClipboardFixture {
        value: Some(Arc::from("12345")),
        ..ClipboardFixture::default()
    };

    editor.paste_from(&mut clipboard).unwrap();

    assert_eq!(clipboard.requested_maximum, Some(5));
    assert_eq!(editor.as_str(), "abc12345");

    let mut invalid = ClipboardFixture {
        value: Some(Arc::from("x")),
        ..ClipboardFixture::default()
    };
    assert_eq!(
        editor.paste_from(&mut invalid),
        Err(ChatPasteError::AdapterExceededBound {
            maximum: 0,
            actual: 1,
        })
    );
    assert_eq!(editor.as_str(), "abc12345");
}

#[test]
fn history_is_bounded_and_consecutive_duplicates_coalesce() {
    let mut history = ChatHistory::default();
    history.push(Arc::from("same"));
    history.push(Arc::from("same"));
    for index in 0..MAX_CHAT_HISTORY + 5 {
        history.push(Arc::from(format!("message-{index}")));
    }
    assert_eq!(history.entries().len(), MAX_CHAT_HISTORY);
    assert_eq!(history.entries().back().unwrap().as_ref(), "message-132");
    assert_eq!(history.older().unwrap().as_ref(), "message-132");
    assert_eq!(history.newer(), None);
}

#[test]
fn sends_preserve_fifo_rate_limit_and_backpressure() {
    let mut queue = ChatSendQueue::new(4, ChatRateLimit::new(2, 1_000).unwrap()).unwrap();
    assert_eq!(queue.push(7, "one", 100).unwrap().sequence, 0);
    assert_eq!(queue.push(7, "two", 100).unwrap().sequence, 1);
    assert_eq!(queue.push(7, "three", 100), Err(ChatSendError::RateLimited));
    assert_eq!(queue.pending().len(), 2);
    assert_eq!(queue.pending()[0].message.as_ref(), "one");

    assert!(!queue.confirm_front(1));
    assert_eq!(queue.pending()[0].sequence, 0);
    assert!(queue.confirm_front(0));
    assert_eq!(queue.pending()[0].sequence, 1);

    assert_eq!(queue.push(7, "three", 1_100).unwrap().sequence, 2);
}

#[test]
fn each_unsent_message_is_decided_once_and_rejected_ones_are_dropped() {
    let mut queue = ChatSendQueue::new(4, ChatRateLimit::new(4, 1_000).unwrap()).unwrap();
    for message in ["flying", "kept", "dropped"] {
        queue.push(7, message, 0).unwrap();
    }
    assert_eq!(queue.undecided(1).unwrap().message.as_ref(), "kept");
    queue.decide(1, true);
    assert_eq!(queue.undecided(1).unwrap().message.as_ref(), "dropped");
    queue.decide(2, false);
    assert!(queue.undecided(1).is_none());
    assert!(
        queue.undecided(0).is_none(),
        "a failed send is retried without another decision"
    );
    let pending: Vec<_> = queue.pending().iter().map(|r| r.sequence).collect();
    assert_eq!(pending, [0, 1]);

    queue.begin_session(8);
    queue.push(8, "next session", 0).unwrap();
    assert_eq!(queue.undecided(0).unwrap().sequence, 0);
}

/// Only messages that are sent use up the rate limit.
#[test]
fn rejected_messages_do_not_count_toward_the_rate_limit() {
    let mut queue = ChatSendQueue::new(4, ChatRateLimit::new(2, 1_000).unwrap()).unwrap();
    for now in 0..8 {
        let local = queue.push(7, "/local", now).unwrap();
        queue.decide(local.sequence, false);
    }
    for message in ["first", "second"] {
        let sent = queue.push(7, message, 8).unwrap();
        queue.decide(sent.sequence, true);
    }
    assert_eq!(queue.push(7, "third", 9), Err(ChatSendError::RateLimited));
}

/// Editing around a suggestion keeps the mark; replacing all of the text drops it.
#[test]
fn an_accepted_suggestion_marks_the_text_until_none_is_left() {
    let mut editor = ChatEditor::new(64).unwrap();
    editor.insert("/save ").unwrap();
    assert!(!editor.has_completion());
    editor.insert_completion("world").unwrap();
    editor.backspace();
    editor.insert("x").unwrap();
    assert!(editor.has_completion());
    editor.move_home(true);
    editor.insert("/save here").unwrap();
    assert!(!editor.has_completion());
    editor.insert_completion("!").unwrap();
    editor.clear();
    assert!(!editor.has_completion());
}

#[test]
fn messages_server_ui_supplies_are_not_player_authored() {
    let mut queue = ChatSendQueue::new(4, ChatRateLimit::new(4, 1_000).unwrap()).unwrap();
    assert!(queue.push(7, "typed", 0).unwrap().player_authored);
    let supplied = queue.push_supplied(7, "supplied", 0).unwrap();
    assert!(!supplied.player_authored);
    let authored: Vec<_> = queue.pending().iter().map(|r| r.player_authored).collect();
    assert_eq!(authored, [true, false]);
}

#[test]
fn session_change_drops_old_unsent_messages_and_resets_sequence() {
    let mut queue = ChatSendQueue::new(4, ChatRateLimit::new(4, 1_000).unwrap()).unwrap();
    queue.push(1, "old-a", 0).unwrap();
    queue.push(1, "old-b", 0).unwrap();

    assert_eq!(queue.begin_session(2), 2);
    assert!(queue.pending().is_empty());
    assert_eq!(queue.push(2, "new", 0).unwrap().sequence, 0);
}

#[test]
fn autocomplete_applies_only_current_input_and_stays_bounded() {
    let mut state = ChatAutocompleteState::default();
    let stale = state.begin_input(3, 1, "/gi", 3).unwrap().unwrap();
    let current = state.begin_input(3, 2, "/give", 5).unwrap().unwrap();
    assert_eq!(current.input.as_ref(), "/give");
    assert_eq!(state.begin_input(3, 2, "/give", 5).unwrap(), None);
    let update = ChatAutocompleteDelta {
        enum_name: Arc::from("commands"),
        action: ChatAutocompleteAction::Replace,
        suggestions: Arc::from([Arc::from("/give"), Arc::from("/gamerule")]),
    };

    assert_eq!(
        state.apply(stale, update.clone()).unwrap(),
        ChatAutocompleteApply::IgnoredStaleInput
    );
    assert_eq!(
        state.apply(current, update).unwrap(),
        ChatAutocompleteApply::Applied
    );
    assert_eq!(
        state
            .suggestions()
            .iter()
            .map(AsRef::as_ref)
            .collect::<Vec<&str>>(),
        ["/give", "/gamerule"]
    );
    assert!(state.suggestions().len() <= MAX_CHAT_AUTOCOMPLETE);
    assert!(state.retained_bytes() <= MAX_CHAT_AUTOCOMPLETE_BYTES);
}

#[test]
fn autocomplete_selection_is_driven_by_semantic_ui_actions() {
    let mut state = ChatAutocompleteState::default();
    let request = state.begin_input(7, 1, "/g", 2).unwrap().unwrap();
    state
        .apply(
            request,
            ChatAutocompleteDelta {
                enum_name: Arc::from("commands"),
                action: ChatAutocompleteAction::Replace,
                suggestions: Arc::from([Arc::from("/give"), Arc::from("/gamemode")]),
            },
        )
        .unwrap();

    assert_eq!(state.selected_index(), Some(0));
    assert_eq!(state.handle_action(UiAction::Navigate([0, 1])), None);
    assert_eq!(state.selected_index(), Some(1));
    assert_eq!(
        state.handle_action(UiAction::Accept).as_deref(),
        Some("/gamemode")
    );
    assert_eq!(state.handle_action(UiAction::TabNext), None);
    assert_eq!(state.selected_index(), Some(0));
}

#[test]
fn autocomplete_session_replacement_clears_request_and_suggestions() {
    let mut state = ChatAutocompleteState::default();
    let request = state.begin_input(7, 1, "/g", 2).unwrap().unwrap();
    state
        .apply(
            request,
            ChatAutocompleteDelta {
                enum_name: Arc::from("commands"),
                action: ChatAutocompleteAction::Replace,
                suggestions: Arc::from([Arc::from("/give")]),
            },
        )
        .unwrap();

    state.begin_session(8);

    assert!(state.active_request().is_none());
    assert!(state.suggestions().is_empty());
    assert!(state.begin_input(8, 1, "/help", 5).unwrap().is_some());
}

#[test]
fn autocomplete_response_requires_exact_request_and_input_revision() {
    let mut state = ChatAutocompleteState::default();
    let request = state.begin_input(7, 4, "/g", 2).unwrap().unwrap();
    let response = ChatAutocompleteResponse {
        session: request.session,
        input_revision: request.input_revision,
        request_id: request.request_id,
        catalog_revision: 9,
        suggestions: Arc::from([Arc::from("/give")]),
    };
    let mut stale = response.clone();
    stale.request_id += 1;

    assert_eq!(
        state.apply_response(stale).unwrap(),
        ChatAutocompleteApply::IgnoredStaleInput
    );
    assert!(state.suggestions().is_empty());
    assert_eq!(
        state.apply_response(response).unwrap(),
        ChatAutocompleteApply::Applied
    );
    assert_eq!(state.suggestions(), [Arc::from("/give")]);
}

#[test]
fn command_macro_validation_reports_the_same_text_limits_as_chat() {
    for text in [
        String::new(),
        "x".repeat(ui::MAX_CHAT_INPUT_BYTES),
        "x".repeat(ui::MAX_CHAT_INPUT_BYTES + 1),
        "é".repeat(ui::MAX_CHAT_INPUT_BYTES / 2 + 1),
    ] {
        let mut queue =
            ui::ChatSendQueue::new(1, ui::ChatRateLimit::new(1, 1000).unwrap()).unwrap();
        assert_eq!(
            ui::validate_chat_message(&text),
            queue.push(1, &text, 0).map(|_| ())
        );
    }
}

// Desktop editing keys move by character or word, extend the selection with Shift, and
// a cut takes exactly the selection.
#[test]
fn edit_keys_select_all_and_cut_follow_the_selection() {
    use semantic_input::KeyboardKey;

    let mut editor = ChatEditor::new(MAX_CHAT_INPUT_BYTES).unwrap();
    editor.insert("iron ingot").unwrap();
    assert!(editor.edit_key(KeyboardKey::Home, false, false, None));
    assert!(editor.edit_key(KeyboardKey::ArrowRight, true, true, None));
    assert_eq!(editor.selected_text(), Some("iron "));
    assert_eq!(editor.cut_selection().as_deref(), Some("iron "));
    assert_eq!(editor.as_str(), "ingot");
    assert_eq!(editor.cut_selection(), None);

    assert!(editor.edit_key(KeyboardKey::End, false, false, None));
    assert!(editor.edit_key(KeyboardKey::ArrowLeft, true, false, None));
    assert_eq!(editor.selected_text(), Some("t"));
    assert!(editor.edit_key(KeyboardKey::Delete, false, false, None));
    assert_eq!(editor.as_str(), "ingo");
    assert!(editor.edit_key(KeyboardKey::Backspace, false, true, None));
    assert_eq!(editor.as_str(), "");
    assert!(!editor.edit_key(KeyboardKey::KeyA, false, true, None));

    editor.insert("gold").unwrap();
    editor.select_all();
    assert_eq!(editor.selected_text(), Some("gold"));
    editor.insert("x").unwrap();
    assert_eq!(editor.as_str(), "x");
}
