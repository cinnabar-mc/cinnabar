use super::*;

#[test]
fn clearing_chat_messages_preserves_server_order_input_and_pending_sends() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    let received = || {
        UiEvent::Text(protocol::TextEvent {
            category: protocol::TextCategory::MessageOnly,
            kind: protocol::TextKind::Raw,
            needs_translation: false,
            source: None,
            author_name: None,
            message: Arc::from("Received"),
            parameters: Arc::from([]),
            xuid: Arc::from(""),
            platform_chat_id: Arc::from(""),
            filtered_message: None,
        })
    };
    runtime
        .apply(&mut player, envelope(1, 1, received()))
        .unwrap();
    runtime.push_local_chat_line(Arc::from("Local"), 10);
    runtime.queue_chat_message("Pending", 10).unwrap();
    runtime.insert_chat_text("Draft").unwrap();
    let pending = runtime.pending_chat_sends().clone();

    runtime.clear_chat_messages();

    assert!(runtime.chat().messages().is_empty());
    assert_eq!(runtime.chat().retained_bytes(), 0);
    assert_eq!(runtime.chat().last_sequence(), Some(1));
    assert_eq!(runtime.chat_editor().as_str(), "Draft");
    assert_eq!(runtime.pending_chat_sends(), &pending);
    runtime.push_local_chat_line(Arc::from("Cleared"), 20);
    assert_eq!(runtime.chat().last_sequence(), Some(1));
    assert!(matches!(
        runtime.apply(&mut player, envelope(1, 1, received())),
        Err(UiRuntimeError::StaleFifoSequence { .. })
    ));
    runtime
        .apply(&mut player, envelope(1, 2, received()))
        .unwrap();
    assert_eq!(runtime.chat().messages().len(), 2);
    assert_eq!(runtime.chat().last_sequence(), Some(2));
}

/// Chat and the other text boxes report that they take typed characters; an idle HUD does not.
#[test]
fn text_entry_is_focused_in_chat_and_in_each_screen_text_box() {
    let mut player_runtime = player_state::PlayerState::new(2);
    let mut runtime = UiRuntime::new(2);
    assert!(!runtime.text_entry_focused());

    runtime.open_chat(&mut player_runtime);
    assert!(runtime.text_entry_focused());

    let mut runtime = UiRuntime::new(2);
    runtime.screen_state_mut().search_focused = true;
    assert!(runtime.text_entry_focused());

    let mut runtime = UiRuntime::new(2);
    runtime.screen_state_mut().anvil_focused = true;
    assert!(runtime.text_entry_focused());
}

/// Closing the window takes the keyboard back from its name box, so a letter bound to Screenshot
/// works again in gameplay.
#[test]
fn closing_the_inventory_releases_the_anvil_name_box() {
    let mut player_runtime = player_state::PlayerState::new(2);
    let mut runtime = UiRuntime::new(2);
    runtime.screen_state_mut().anvil_focused = true;

    runtime.close_inventory(&mut player_runtime);

    assert!(!runtime.text_entry_focused());
}

/// A window the server closed leaves no name box focused once the screen is next observed.
#[test]
fn observing_a_closed_inventory_releases_the_anvil_name_box() {
    let player_runtime = player_state::PlayerState::new(2);
    let mut runtime = UiRuntime::new(2);
    runtime.screen_state_mut().anvil_focused = true;
    assert!(!runtime.inventory_open());

    runtime.observe_inventory_window(&player_runtime);

    assert!(!runtime.text_entry_focused());
}

#[test]
fn tab_cycles_whitespace_suggestions_as_complete_replacements() {
    let mut player_runtime = player_state::PlayerState::new(2);
    let mut runtime = UiRuntime::new(2);
    runtime.open_chat(&mut player_runtime);
    runtime.insert_chat_text("/tell A").unwrap();
    let request = runtime.take_chat_autocomplete_request().unwrap();
    runtime
        .session
        .chat_autocomplete
        .apply(
            request,
            ui::ChatAutocompleteDelta {
                enum_name: Arc::from("players"),
                action: ui::ChatAutocompleteAction::Replace,
                suggestions: Arc::from([Arc::from("Alice One"), Arc::from("Alice Two")]),
            },
        )
        .unwrap();
    assert!(runtime.handle_chat_ui_action(UiAction::TabNext));
    assert_eq!(runtime.chat_editor().as_str(), "/tell Alice One");
    assert!(runtime.handle_chat_ui_action(UiAction::TabNext));
    assert_eq!(runtime.chat_editor().as_str(), "/tell Alice Two");
}

#[test]
fn chat_background_dismissal_returns_gameplay_without_sending_the_draft() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    runtime.open_chat(&mut player);
    runtime.insert_chat_text("unfinished").unwrap();
    let editor = runtime.chat_editor().clone();
    let transition = runtime.dismiss_chat();
    assert!(!transition.consumes_text);
    assert!(!runtime.ui_focused(&player));
    assert!(!runtime.text_entry_focused());
    assert!(runtime.pending_chat_sends().is_empty());
    runtime.open_chat(&mut player);
    assert_eq!(runtime.chat_editor(), &editor);
    runtime.close_chat();
    assert!(runtime.chat_editor().as_str().is_empty());
}

/// A finished head portrait drawn from a minimal valid skin.
fn head_portrait() -> render_model::actor::skin_portrait::PendingPortrait {
    let side = 64u32;
    let mut rgba = vec![0u8; (side * side * 4) as usize];
    for y in 8..16 {
        for x in 8..16 {
            let offset = ((y * side + x) * 4) as usize;
            rgba[offset..offset + 4].copy_from_slice(&[x as u8, y as u8, 40, 255]);
        }
    }
    let portrait = render_model::actor::skin_portrait::PendingPortrait::default();
    portrait.finish(&render_api::StandardSkin {
        width: side,
        height: side,
        rgba8: rgba.into(),
        cape: None,
        geometry: None,
    });
    portrait
}

/// A chat or whisper row offers its claimed author and the roster head's raster key; rows
/// without an author claim offer no sender.
#[test]
fn chat_handler_receives_the_claimed_sender_and_roster_head() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    let portrait = head_portrait();
    runtime
        .session
        .player_roster
        .set_entries(vec![("Alex".into(), "11".into(), [1; 16])]);
    runtime
        .session
        .player_roster
        .set_portraits(|uuid| (*uuid == [1; 16]).then_some(&portrait));

    let chat = |source: Option<&str>, author: Option<&str>, message: &str| {
        UiEvent::Text(protocol::TextEvent {
            category: protocol::TextCategory::MessageOnly,
            kind: protocol::TextKind::Chat,
            needs_translation: false,
            source: source.map(Arc::from),
            author_name: author.map(Arc::from),
            message: Arc::from(message),
            parameters: Arc::from([]),
            xuid: Arc::from(""),
            platform_chat_id: Arc::from(""),
            filtered_message: None,
        })
    };
    let mut offered = Vec::new();
    for (index, event) in [
        chat(Some("Alex"), None, "<Alex> hi"),
        chat(None, Some("Alex"), "<Alex> signed"),
        chat(None, None, "unsigned"),
    ]
    .into_iter()
    .enumerate()
    {
        runtime
            .apply_with_chat(
                &mut player,
                envelope(1, (index + 1) as u64, event),
                Some(&mut |kind, _, sender, _| {
                    offered.push((
                        kind,
                        sender.map(|sender| {
                            (
                                sender.name.to_string(),
                                sender.head.as_deref().map(str::to_owned),
                            )
                        }),
                    ));
                    crate::ui_runtime::event_apply::ChatDecision::Keep
                }),
            )
            .unwrap();
    }
    let head = Some("client-raster:player-heads/Alex".to_owned());
    assert_eq!(
        offered,
        [
            (
                ui::ChatMessageKind::Chat,
                Some(("Alex".to_owned(), head.clone()))
            ),
            (ui::ChatMessageKind::Chat, Some(("Alex".to_owned(), head))),
            (ui::ChatMessageKind::Chat, None),
        ]
    );
}
