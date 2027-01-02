use std::sync::Arc;

use protocol::{
    BossAction as ProtocolBossAction, BossColor as ProtocolBossColor, BossEvent,
    BossOverlay as ProtocolBossOverlay, BossStyle as ProtocolBossStyle, CommandOutputEvent,
    CommandOutputMessage, HudEvent, ObjectiveEvent, ScoreAction as ProtocolScoreAction,
    ScoreEntry as ProtocolScoreEntry, ScoreEvent, ScoreIdentity as ProtocolScoreIdentity, TextKind,
    TitleAction, TitleEvent, UiEvent, WorldEvent, decode_batch, into_world_event, parse_raw_text,
};
use semantic_input::{Action, DeviceFrame, InputContext, KeyboardMouseFrame, SemanticInputRouter};
use ui::BoundedStat;

use client_ui::ui_runtime::event_apply::ChatDecision;
use client_ui::ui_runtime::{SequencedLocalAttributes, UiApplyOutcome, UiRuntime, UiRuntimeError};

use super::fixtures::envelope;
use super::support::{literal_raw_text, text};

#[test]
fn protocol_1001_raw_text_reaches_chat_store_as_human_text_not_json() {
    let mut player_runtime = player_state::PlayerState::new(1);

    const FIXTURE: &[u8] = include_bytes!("../../../protocol/fixtures/text_object_rawtext.bin");
    let mut packets = decode_batch(FIXTURE.into()).unwrap();
    let event = match into_world_event(packets.pop().unwrap(), 0).unwrap() {
        Some(WorldEvent::Ui(event @ UiEvent::RawText(_))) => event,
        other => panic!("expected RawText UI event, got {other:?}"),
    };
    let mut runtime = UiRuntime::new(1);
    runtime
        .apply(&mut player_runtime, envelope(1, 1, event))
        .unwrap();

    let message = runtime.chat().messages().back().unwrap();
    assert_eq!(message.message.as_ref(), "\u{a7}aLBSG human chat");
    assert!(!message.message.contains('{'));
    assert!(!message.message.contains("rawtext"));
}

#[test]
fn server_hotbar_selection_retires_prediction_until_the_next_local_input() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    // Survival game mode defaults the highlight to slot 0.
    player_runtime
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    assert_eq!(player_runtime.selected_hotbar_slot(), Some(0));

    // A local selection (number key / scroll) is predicted immediately.
    player_runtime.inventory.set_local_selected_slot(4);
    assert_eq!(player_runtime.selected_hotbar_slot(), Some(4));

    // A later server equipment event for the local player overrides the local prediction.
    runtime.retain_local_selected_equipment(
        &mut player_runtime,
        7,
        protocol::EquipmentEvent {
            actor_runtime_id: 42,
            stack: protocol::NetworkItemStack::empty(),
            inventory_slot: 0,
            selected_slot: 2,
            window_id: 0,
            handedness: None,
        },
    );
    assert_eq!(player_runtime.selected_hotbar_slot(), Some(2));

    player_runtime.inventory.set_local_selected_slot(6);
    assert_eq!(player_runtime.selected_hotbar_slot(), Some(6));

    // A new session clears the local prediction (and every other per-session field).
    player_runtime.begin_session(2);
    runtime.begin_session(2);
    assert_eq!(player_runtime.selected_hotbar_slot(), None);
}

#[test]
fn command_output_rows_from_one_packet_reach_chat_in_order() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                1,
                1,
                UiEvent::CommandOutput(CommandOutputEvent {
                    output_type: Arc::from("all_output"),
                    success_count: 1,
                    messages: Arc::from([
                        CommandOutputMessage {
                            message_id: Arc::from("commands.transfer.started"),
                            success: true,
                            parameters: Arc::from([Arc::from("sm3")]),
                        },
                        CommandOutputMessage {
                            message_id: Arc::from("commands.transfer.finished"),
                            success: true,
                            parameters: Arc::from([]),
                        },
                    ]),
                    data: None,
                }),
            ),
        )
        .unwrap();

    assert_eq!(runtime.chat().messages().len(), 2);
    assert_eq!(runtime.chat().messages()[0].fifo_sequence, 1);
    assert_eq!(
        runtime.chat().messages()[0].message.as_ref(),
        "commands.transfer.started"
    );
    assert_eq!(runtime.chat().messages()[1].fifo_sequence, 1);
    assert_eq!(
        runtime.chat().messages()[1].message.as_ref(),
        "commands.transfer.finished"
    );
    runtime
        .apply(&mut player_runtime, envelope(1, 2, text("later")))
        .unwrap();
}

#[test]
fn command_output_filters_resolved_rows_before_assigning_identities() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    let lang = b"test.output=result %s\n";
    runtime.set_server_lang(assets::ServerLangOverlay::read(lang.len(), |target| {
        target.copy_from_slice(lang);
        true
    }));
    let output = UiEvent::CommandOutput(CommandOutputEvent {
        output_type: "all_output".into(),
        success_count: 3,
        messages: ["first", "hide", "last"]
            .map(|value| CommandOutputMessage {
                message_id: "test.output".into(),
                success: true,
                parameters: Arc::from([Arc::from(value)]),
            })
            .into(),
        data: None,
    });
    let mut seen = Vec::new();
    let mut handler = |kind, source: Option<&str>, sender: Option<&_>, text: &str| {
        assert_eq!(kind, ui::ChatMessageKind::Translation);
        assert_eq!(source, None);
        assert!(sender.is_none());
        seen.push(text.to_owned());
        if text == "result hide" {
            ChatDecision::Cancel
        } else {
            ChatDecision::Replace(format!("§a+ {text}"))
        }
    };
    runtime
        .apply_with_chat(&mut player, envelope(1, 1, output), Some(&mut handler))
        .unwrap();
    assert_eq!(seen, ["result first", "result hide", "result last"]);
    let rows: Vec<_> = runtime.chat().observed_rows().collect();
    assert_eq!(rows.len(), 2);
    for ((id, row), (expected_id, expected)) in rows.into_iter().zip([(1, "first"), (2, "last")]) {
        assert_eq!(id, expected_id);
        assert_eq!(row.fifo_sequence, 1);
        assert_eq!(row.message.as_ref(), "test.output");
        assert_eq!(row.parameters[0].as_ref(), expected);
        assert_eq!(
            ui_screens::text::resolve_chat_line(row, |_| None),
            format!("§a+ result {expected}")
        );
    }
}

#[test]
fn client_warning_is_outside_the_rewrite_and_observations_keep_the_original() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    let original = "[Unverified] <Sam> first\nsecond";
    let UiEvent::Text(mut event) = text(original) else {
        unreachable!()
    };
    event.source = None;
    event.category = protocol::TextCategory::Authored;
    runtime
        .apply_with_chat(
            &mut player,
            envelope(1, 1, UiEvent::Text(event)),
            Some(&mut |kind, source, sender, line| {
                assert_eq!(kind, ui::ChatMessageKind::Chat);
                assert_eq!(source, None);
                assert!(sender.is_none());
                assert_eq!(line, "<Sam> first\nsecond");
                ChatDecision::Replace("§e[mod]\nnew".into())
            }),
        )
        .unwrap();
    let row = &runtime.chat().messages()[0];
    let shown = "[Unverified] §e[mod]\nnew";
    assert_eq!(row.message.as_ref(), original);
    assert_eq!(row.display_text.as_deref(), Some(shown));
    assert_eq!(
        runtime.chat().retained_bytes(),
        original.len() + shown.len()
    );
}

#[test]
fn cancelled_raw_text_advances_fifo_and_no_handler_keeps_normal_chat() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    let raw = literal_raw_text(TextKind::Json, r#"{"rawtext":[{"text":"raw"}]}"#);
    let outcome = runtime
        .apply_with_chat(
            &mut player,
            envelope(1, 1, raw),
            Some(&mut |_, _, sender, line| {
                assert!(sender.is_none());
                assert_eq!(line, "raw");
                ChatDecision::Cancel
            }),
        )
        .unwrap();
    assert_eq!(outcome, UiApplyOutcome::IgnoredByReceiveStore);
    assert!(runtime.chat().messages().is_empty());
    assert!(matches!(
        runtime.apply(&mut player, envelope(1, 1, text("stale"))),
        Err(UiRuntimeError::StaleFifoSequence { .. })
    ));
    runtime
        .apply_with_chat(&mut player, envelope(1, 2, text("unchanged")), None)
        .unwrap();
    let row = &runtime.chat().messages()[0];
    assert_eq!(row.message.as_ref(), "unchanged");
    assert_eq!(row.display_text, None);
}

#[test]
fn resolver_backed_raw_text_presents_human_text_instead_of_dropping_messages() {
    let mut player_runtime = player_state::PlayerState::new(1);

    const FIXTURE: &[u8] =
        include_bytes!("../../../protocol/fixtures/text_object_whisper_rawtext.bin");
    let mut packets = decode_batch(FIXTURE.into()).unwrap();
    let event = match into_world_event(packets.pop().unwrap(), 0).unwrap() {
        Some(WorldEvent::Ui(event @ UiEvent::RawText(_))) => event,
        other => panic!("expected RawText UI event, got {other:?}"),
    };
    let mut runtime = UiRuntime::new(1);

    // The captured whisper carries resolver-dependent components; they now
    // degrade per the vanilla rules and present as human text, never JSON and
    // never a silently dropped message.
    assert_eq!(
        runtime
            .apply(&mut player_runtime, envelope(1, 1, event))
            .unwrap(),
        UiApplyOutcome::Applied
    );
    let message = runtime.chat().messages().back().unwrap();
    assert!(!message.message.contains('{'));
    assert!(!message.message.contains("rawtext"));
}

#[test]
fn typed_rawtext_routes_by_packet_surface_without_cross_presenting() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);

    runtime
        .apply(
            &mut player_runtime,
            envelope(
                1,
                1,
                literal_raw_text(
                    TextKind::Raw,
                    r#"{"rawtext":[{"text":"Transfer accepted"}]}"#,
                ),
            ),
        )
        .unwrap();
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                1,
                2,
                literal_raw_text(TextKind::Tip, r#"{"rawtext":[{"text":"Action prompt"}]}"#),
            ),
        )
        .unwrap();

    assert_eq!(runtime.chat().messages().len(), 1);
    assert_eq!(
        runtime.chat().messages()[0].message.as_ref(),
        "Transfer accepted"
    );
    assert_eq!(runtime.hud().tip().unwrap().text.as_ref(), "Action prompt");
    assert!(runtime.hud().title().is_none());
    assert!(runtime.scoreboards().sidebar().is_none());
    assert!(runtime.boss_bars().stacked().is_empty());
}

#[test]
fn literal_title_object_actions_apply_human_text_without_json_leakage() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let json = r#"{"rawtext":[{"text":"Human title"}]}"#;
    let mut runtime = UiRuntime::new(1);

    runtime
        .apply(
            &mut player_runtime,
            envelope(1, 1, title_object(TitleAction::SetTitleJson, json)),
        )
        .unwrap();
    runtime
        .apply(
            &mut player_runtime,
            envelope(1, 2, title_object(TitleAction::SetSubtitleJson, json)),
        )
        .unwrap();
    runtime
        .apply(
            &mut player_runtime,
            envelope(1, 3, title_object(TitleAction::ActionBarJson, json)),
        )
        .unwrap();

    for presented in [
        runtime.hud().title().unwrap(),
        runtime.hud().subtitle().unwrap(),
        runtime.hud().actionbar().unwrap(),
    ] {
        assert_eq!(presented.text.as_ref(), "Human title");
        assert!(!presented.text.contains("rawtext"));
        assert!(!presented.text.contains('{'));
    }
    assert!(runtime.chat().messages().is_empty());
    assert!(runtime.scoreboards().sidebar().is_none());
    assert!(runtime.boss_bars().stacked().is_empty());
}

#[test]
fn resolver_title_object_actions_present_degraded_components_without_json() {
    let mut player_runtime = player_state::PlayerState::new(1);

    // An unknown translation key presents its raw key (the vanilla unknown-key
    // behavior) beside the literal text, never JSON and never a dropped title.
    let json = r#"{"rawtext":[{"text":"partial "},{"translate":"key"}]}"#;
    type ReadTitle = fn(&UiRuntime) -> Option<Arc<str>>;
    let cases: [(TitleAction, ReadTitle); 3] = [
        (TitleAction::SetTitleJson, |runtime| {
            runtime.hud().title().map(|title| Arc::clone(&title.text))
        }),
        (TitleAction::SetSubtitleJson, |runtime| {
            runtime
                .hud()
                .subtitle()
                .map(|subtitle| Arc::clone(&subtitle.text))
        }),
        (TitleAction::ActionBarJson, |runtime| {
            runtime
                .hud()
                .actionbar()
                .map(|actionbar| Arc::clone(&actionbar.text))
        }),
    ];
    for (action, read) in cases {
        let mut runtime = UiRuntime::new(1);
        assert_eq!(
            runtime
                .apply(
                    &mut player_runtime,
                    envelope(1, 1, title_object(action, json))
                )
                .unwrap(),
            UiApplyOutcome::Applied
        );
        // A subtitle waits for the title it is shown with.
        if action == TitleAction::SetSubtitleJson {
            runtime
                .apply(&mut player_runtime, envelope(1, 2, title("Shown title")))
                .unwrap();
        }
        let presented = read(&runtime).expect("resolved title text is presented");
        assert_eq!(presented.as_ref(), "partial key");
        assert!(!presented.contains('{'));
    }
}

#[test]
fn rawtext_scores_resolve_from_the_retained_scoreboard_and_reader_identity() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    runtime.set_chat_identity(Arc::from("Hashim"), Arc::from("1"));
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                1,
                1,
                UiEvent::Objective(ObjectiveEvent::Display {
                    display_slot: Arc::from("sidebar"),
                    objective_name: Arc::from("coins"),
                    display_name: Arc::from("Coins"),
                    criteria_name: Arc::from("dummy"),
                    sort_order: 1,
                }),
            ),
        )
        .unwrap();
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                1,
                2,
                UiEvent::Score(ScoreEvent {
                    entries: Arc::from([
                        ProtocolScoreEntry {
                            action: ProtocolScoreAction::Change,
                            scoreboard_id: 1,
                            objective_name: Arc::from("coins"),
                            score: 250,
                            identity: ProtocolScoreIdentity::FakePlayer(Arc::from("Hashim")),
                        },
                        ProtocolScoreEntry {
                            action: ProtocolScoreAction::Change,
                            scoreboard_id: 2,
                            objective_name: Arc::from("coins"),
                            score: 9,
                            identity: ProtocolScoreIdentity::FakePlayer(Arc::from("Steve")),
                        },
                    ]),
                }),
            ),
        )
        .unwrap();

    // `*` resolves to the reader; a named owner resolves to its row; a
    // selector degrades to empty rather than exposing the component.
    let json = r#"{"rawtext":[{"text":"You: "},{"score":{"name":"*","objective":"coins"}},{"text":" Steve: "},{"score":{"name":"Steve","objective":"coins"}},{"selector":"@a"}]}"#;
    runtime
        .apply(
            &mut player_runtime,
            envelope(1, 3, literal_raw_text(TextKind::Raw, json)),
        )
        .unwrap();
    let message = runtime.chat().messages().back().unwrap();
    assert_eq!(message.message.as_ref(), "You: 250 Steve: 9");

    // An unknown owner or objective degrades to empty text, keeping the rest.
    let missing = r#"{"rawtext":[{"text":"Alex: "},{"score":{"name":"Alex","objective":"coins"}},{"text":"!"}]}"#;
    runtime
        .apply(
            &mut player_runtime,
            envelope(1, 4, literal_raw_text(TextKind::Raw, missing)),
        )
        .unwrap();
    assert_eq!(
        runtime.chat().messages().back().unwrap().message.as_ref(),
        "Alex: !"
    );
}

#[test]
fn session_replacement_clears_receive_side_ui_atomically() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    runtime
        .apply(&mut player_runtime, envelope(1, 1, text("old chat")))
        .unwrap();
    runtime
        .apply(&mut player_runtime, envelope(1, 2, title("old title")))
        .unwrap();
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                1,
                3,
                UiEvent::Hud(HudEvent::Toast {
                    title: Arc::from("old toast"),
                    message: Arc::from("message"),
                }),
            ),
        )
        .unwrap();
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                1,
                4,
                UiEvent::Objective(ObjectiveEvent::Display {
                    display_slot: Arc::from("sidebar"),
                    objective_name: Arc::from("kills"),
                    display_name: Arc::from("Kills"),
                    criteria_name: Arc::from("dummy"),
                    sort_order: 1,
                }),
            ),
        )
        .unwrap();
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                1,
                5,
                UiEvent::Boss(BossEvent {
                    target_entity_id: 99,
                    action: ProtocolBossAction::Show,
                    title: Arc::from("Old boss"),
                    filtered_title: Arc::from(""),
                    progress: 0.5,
                    style: ProtocolBossStyle {
                        color: ProtocolBossColor::Red,
                        overlay: ProtocolBossOverlay::Notched10,
                        darken_sky: None,
                        create_world_fog: None,
                    },
                }),
            ),
        )
        .unwrap();

    assert!(runtime.hud().title().is_some());
    assert_eq!(runtime.boss_bars().stacked().len(), 1);

    player_runtime.begin_session(2);
    runtime.begin_session(2);

    assert!(runtime.chat().messages().is_empty());
    assert!(runtime.hud().title().is_none());
    assert!(runtime.hud().toasts().is_empty());
    assert!(runtime.scoreboards().sidebar().is_none());
    assert!(runtime.boss_bars().stacked().is_empty());
    assert_eq!(runtime.session_id(), 2);
}

#[test]
fn protocol_scoreboard_and_boss_events_route_into_ui_owned_state() {
    let mut player_runtime = player_state::PlayerState::new(3);

    let mut runtime = UiRuntime::new(3);
    assert_eq!(
        runtime
            .apply(
                &mut player_runtime,
                envelope(
                    3,
                    1,
                    UiEvent::Objective(ObjectiveEvent::Display {
                        display_slot: Arc::from("sidebar"),
                        objective_name: Arc::from("wins"),
                        display_name: Arc::from("Wins"),
                        criteria_name: Arc::from("dummy"),
                        sort_order: 1,
                    }),
                )
            )
            .unwrap(),
        UiApplyOutcome::Applied
    );
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                3,
                2,
                UiEvent::Score(ScoreEvent {
                    entries: Arc::from([ProtocolScoreEntry {
                        action: ProtocolScoreAction::Change,
                        scoreboard_id: 8,
                        objective_name: Arc::from("wins"),
                        score: 12,
                        identity: ProtocolScoreIdentity::FakePlayer(Arc::from("player")),
                    }]),
                }),
            ),
        )
        .unwrap();
    runtime
        .apply(
            &mut player_runtime,
            envelope(
                3,
                3,
                UiEvent::Boss(BossEvent {
                    target_entity_id: 44,
                    action: ProtocolBossAction::Show,
                    title: Arc::from("Boss"),
                    filtered_title: Arc::from(""),
                    progress: 0.25,
                    style: ProtocolBossStyle {
                        color: ProtocolBossColor::Green,
                        overlay: ProtocolBossOverlay::Progress,
                        darken_sky: Some(false),
                        create_world_fog: Some(true),
                    },
                }),
            ),
        )
        .unwrap();

    let sidebar = runtime.scoreboards().sidebar().unwrap();
    assert_eq!(sidebar.rows.len(), 1);
    assert_eq!(sidebar.rows[0].identity.entry_id, 8);
    assert_eq!(sidebar.rows[0].score, 12);
    let bosses = runtime.boss_bars().stacked();
    assert_eq!(bosses.len(), 1);
    assert_eq!(bosses[0].target_entity_id, 44);
    assert_eq!(bosses[0].style.color, ui::BossColor::Green);
    assert!(runtime.chat().messages().is_empty());
    assert!(runtime.hud().title().is_none());
    assert!(runtime.hud().actionbar().is_none());

    let before_scoreboard = runtime.scoreboards().sidebar();
    let before_bosses = runtime.boss_bars().stacked();
    assert!(matches!(
        runtime.apply(
            &mut player_runtime,
            envelope(
                3,
                3,
                UiEvent::Objective(ObjectiveEvent::Remove {
                    objective_name: Arc::from("wins"),
                })
            )
        ),
        Err(UiRuntimeError::StaleFifoSequence { .. })
    ));
    assert_eq!(runtime.scoreboards().sidebar(), before_scoreboard);
    assert_eq!(runtime.boss_bars().stacked(), before_bosses);
}

#[test]
fn stale_session_sequence_and_clock_fail_without_mutation() {
    let mut player_runtime = player_state::PlayerState::new(7);

    let mut runtime = UiRuntime::new(7);
    runtime
        .apply(&mut player_runtime, envelope(7, 10, text("accepted")))
        .unwrap();

    assert!(matches!(
        runtime.apply(&mut player_runtime, envelope(6, 11, text("wrong session"))),
        Err(UiRuntimeError::WrongSession { .. })
    ));
    assert!(matches!(
        runtime.apply(&mut player_runtime, envelope(7, 10, text("duplicate"))),
        Err(UiRuntimeError::StaleFifoSequence { .. })
    ));
    let mut backwards = envelope(7, 11, text("backwards"));
    backwards.local_millis = 1;
    assert!(matches!(
        runtime.apply(&mut player_runtime, backwards),
        Err(UiRuntimeError::NonMonotonicLocalTime { .. })
    ));
    assert_eq!(runtime.chat().messages().len(), 1);
    assert_eq!(runtime.chat().messages()[0].message.as_ref(), "accepted");
}

#[test]
fn chat_focus_requests_context_and_router_releases_gameplay_actions() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut router = SemanticInputRouter::default();
    let held = KeyboardMouseFrame {
        activity_sequence: 1,
        keys: vec![0x1a],
        mouse_buttons: vec![1],
        ..KeyboardMouseFrame::default()
    };
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(held),
            ..DeviceFrame::default()
        })
        .unwrap();
    let pressed = router.finalize().unwrap();
    assert!(pressed.phases[Action::MoveForward as usize].held);
    assert!(pressed.phases[Action::Attack as usize].held);

    let mut runtime = UiRuntime::new(1);
    let transition = runtime.open_chat(&mut player_runtime);
    assert!(transition.ui_consumed_text());
    assert_eq!(
        transition.requested_input_context(),
        InputContext::UiFocused
    );
    router.set_context(transition.requested_input_context());
    router.route(DeviceFrame::default()).unwrap();
    let released = router.finalize().unwrap();
    assert!(released.phases[Action::MoveForward as usize].released);
    assert!(released.phases[Action::Attack as usize].released);
}

#[test]
fn timed_title_event_with_server_tick_is_rejected_instead_of_clock_mixing() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    let mut event = envelope(1, 1, title("server clock"));
    event.server_tick = Some(20);

    let result = runtime.apply(&mut player_runtime, event);

    assert_eq!(
        result,
        Err(UiRuntimeError::TimedEventRequiresLocalClock { fifo_sequence: 1 })
    );
    assert!(runtime.hud().title().is_none());
}

#[test]
fn timed_text_event_with_server_tick_is_rejected_instead_of_clock_mixing() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    let mut event = envelope(1, 1, text("server clock"));
    event.server_tick = Some(4);

    assert_eq!(
        runtime.apply(&mut player_runtime, event),
        Err(UiRuntimeError::TimedEventRequiresLocalClock { fifo_sequence: 1 })
    );
    assert!(runtime.chat().messages().is_empty());
}

#[test]
fn timed_toast_event_with_server_tick_is_rejected_instead_of_clock_mixing() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    let mut event = envelope(
        1,
        1,
        UiEvent::Hud(HudEvent::Toast {
            title: Arc::from("t"),
            message: Arc::from("m"),
        }),
    );
    event.server_tick = Some(7);

    assert_eq!(
        runtime.apply(&mut player_runtime, event),
        Err(UiRuntimeError::TimedEventRequiresLocalClock { fifo_sequence: 1 })
    );
}

#[test]
fn objective_events_apply_in_arrival_order_whatever_their_server_tick() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    let display = |name: &'static str| {
        UiEvent::Objective(ObjectiveEvent::Display {
            display_slot: Arc::from("sidebar"),
            objective_name: Arc::from(name),
            display_name: Arc::from(name),
            criteria_name: Arc::from("dummy"),
            sort_order: 1,
        })
    };
    let mut first = envelope(1, 1, display("kills"));
    first.server_tick = Some(20);
    runtime.apply(&mut player_runtime, first).unwrap();

    let mut unspecified = envelope(1, 2, display("points"));
    unspecified.server_tick = Some(0);
    runtime.apply(&mut player_runtime, unspecified).unwrap();

    let mut stale = envelope(1, 3, display("kills"));
    stale.server_tick = Some(19);
    runtime.apply(&mut player_runtime, stale).unwrap();
    let shown = runtime.scoreboards().sidebar().unwrap();
    assert_eq!(&*shown.display_name, "kills");
}

#[test]
fn timed_command_output_and_raw_text_events_reject_server_ticks() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    let mut output = envelope(
        1,
        1,
        UiEvent::CommandOutput(CommandOutputEvent {
            output_type: Arc::from(""),
            success_count: 1,
            messages: Arc::from([]),
            data: None,
        }),
    );
    output.local_millis = 10;
    output.server_tick = Some(2);
    assert_eq!(
        runtime.apply(&mut player_runtime, output),
        Err(UiRuntimeError::TimedEventRequiresLocalClock { fifo_sequence: 1 })
    );

    let mut raw = envelope(
        1,
        2,
        literal_raw_text(TextKind::Chat, "{\"rawtext\":[{\"text\":\"hi\"}]}"),
    );
    raw.server_tick = Some(3);
    assert_eq!(
        runtime.apply(&mut player_runtime, raw),
        Err(UiRuntimeError::TimedEventRequiresLocalClock { fifo_sequence: 2 })
    );
}

#[test]
fn rejected_timed_event_leaves_fifo_and_server_tick_state_unadvanced() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    let mut rejected = envelope(1, 5, title("rejected"));
    rejected.server_tick = Some(9);
    assert!(runtime.apply(&mut player_runtime, rejected).is_err());
    assert_eq!(runtime.estimated_server_tick(1_000_000), None);

    let earlier = envelope(1, 4, title("still fresh"));
    runtime.apply(&mut player_runtime, earlier).unwrap();
}

#[test]
fn local_actor_health_and_hunger_attributes_fan_into_hud_state() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    let attributes = Arc::from(
        [
            ("minecraft:health", 17.5, 20.0),
            ("minecraft:player.hunger", 14.0, 20.0),
        ]
        .map(|(name, current, max)| protocol::ActorAttribute {
            name: Arc::from(name),
            min: 0.0,
            max,
            current,
            default: Some(max),
            modifiers: Arc::from([]),
        }),
    );

    runtime
        .apply_local_attributes(
            &mut player_runtime,
            SequencedLocalAttributes {
                session_id: 1,
                fifo_sequence: 1,
                local_millis: 100,
                server_tick: 2,
                attributes,
            },
        )
        .unwrap();

    assert_eq!(
        runtime.hud().health(),
        BoundedStat::new_scaled(1_750, 2_000, 100)
    );
    assert_eq!(
        runtime.hud().hunger(),
        BoundedStat::new_scaled(1_400, 2_000, 100)
    );
    assert_eq!(runtime.hud().view_nodes(100)[0].text.as_ref(), "17.5/20");
}

#[test]
fn local_experience_attributes_populate_the_hud_xp_bar() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    let attributes = Arc::from(
        [
            ("minecraft:player.experience", 0.42, 1.0),
            ("minecraft:player.level", 7.0, 24791.0),
        ]
        .map(|(name, current, max)| protocol::ActorAttribute {
            name: Arc::from(name),
            min: 0.0,
            max,
            current,
            default: Some(0.0),
            modifiers: Arc::from([]),
        }),
    );

    runtime
        .apply_local_attributes(
            &mut player_runtime,
            SequencedLocalAttributes {
                session_id: 1,
                fifo_sequence: 1,
                local_millis: 100,
                server_tick: 2,
                attributes,
            },
        )
        .unwrap();

    let xp = runtime
        .hud()
        .experience()
        .expect("experience attributes populate the HUD XP state");
    assert_eq!(xp.level, 7);
    assert!((xp.progress - 0.42).abs() < 1e-6);
}

#[test]
fn partial_local_attributes_patch_without_clearing_authoritative_health() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut runtime = UiRuntime::new(1);
    runtime
        .apply(
            &mut player_runtime,
            envelope(1, 1, UiEvent::Hud(HudEvent::Health { health: 19 })),
        )
        .unwrap();
    runtime
        .apply_local_attributes(
            &mut player_runtime,
            SequencedLocalAttributes {
                session_id: 1,
                fifo_sequence: 2,
                local_millis: 20,
                server_tick: 1,
                attributes: Arc::from([protocol::ActorAttribute {
                    name: Arc::from("minecraft:player.hunger"),
                    min: 0.0,
                    max: 20.0,
                    current: 12.0,
                    default: Some(20.0),
                    modifiers: Arc::from([]),
                }]),
            },
        )
        .unwrap();

    assert_eq!(runtime.hud().health(), BoundedStat::new(19, 20));
    assert_eq!(
        runtime.hud().hunger(),
        BoundedStat::new_scaled(1_200, 2_000, 100)
    );
}

/// Builds a title action from a typed raw-text document.
fn title_object(action: TitleAction, json: &str) -> UiEvent {
    let document = parse_raw_text(json).unwrap();
    UiEvent::Title(TitleEvent {
        action,
        text: Arc::from(document.literal_text()),
        document: Some(document),
        fade_in_ticks: 10,
        stay_ticks: 70,
        fade_out_ticks: 20,
        xuid: Arc::from(""),
        platform_online_id: Arc::from(""),
        filtered_message: Arc::from(""),
    })
}
/// Builds a title with the standard fixture durations.
fn title(message: &str) -> UiEvent {
    UiEvent::Title(TitleEvent {
        action: TitleAction::SetTitle,
        text: Arc::from(message),
        document: None,
        fade_in_ticks: 10,
        stay_ticks: 70,
        fade_out_ticks: 20,
        xuid: Arc::from(""),
        platform_online_id: Arc::from(""),
        filtered_message: Arc::from(""),
    })
}
