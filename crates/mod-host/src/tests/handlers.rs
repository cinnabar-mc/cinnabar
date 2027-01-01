use super::*;

/// Loads a fixture after substituting each `(placeholder, code)` pair.
fn load(
    fixture: &str,
    substitutions: &[(&str, &str)],
    grants: ModGrants,
) -> (tempfile::TempDir, ModHost) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("handler.wat");
    let source = substitutions
        .iter()
        .fold(fixture.to_owned(), |source, (from, to)| {
            source.replace(from, to)
        });
    std::fs::write(&path, source).unwrap();
    let host = ModHost::load_with_grants(&path, grants).unwrap();
    (directory, host)
}

/// A sound handler whose body runs first and that returns `cancelled` as computed.
fn sound_handler(body: &str, cancelled: &str, audio: bool) -> (tempfile::TempDir, ModHost) {
    load(
        include_str!("sound.wat"),
        &[
            ("$BODY", body),
            ("$LOOPING", "local.get 6"),
            ("$CANCELLED", cancelled),
        ],
        ModGrants {
            audio,
            ..Default::default()
        },
    )
}

/// One positional, non-looping request with the given incoming cancellation.
fn sound(cancelled: bool) -> SoundContext {
    SoundContext {
        name: "fixture.sound".into(),
        position: Some(SoundPosition {
            x: 1.,
            y: 64.,
            z: 0.,
        }),
        looping: false,
        cancelled,
    }
}

#[test]
fn sound_handler_requires_explicit_export_and_grant() {
    let (_dir, mut host) = sound_handler("", "i32.const 1", false);
    assert!(!host.has_sound_handler());
    assert!(host.handle_sound(sound(false)).is_err());
    assert!(host.is_active());
}

#[test]
fn sound_handler_cancels_and_cancellation_is_sticky() {
    let (_dir, mut cancel) = sound_handler("", "i32.const 1", true);
    assert!(cancel.has_sound_handler());
    assert_eq!(cancel.handle_sound(sound(false)).unwrap(), sound(true));
    let (_dir, mut restore) = sound_handler("", "i32.const 0", true);
    assert_eq!(restore.handle_sound(sound(false)).unwrap(), sound(false));
    assert_eq!(restore.handle_sound(sound(true)).unwrap(), sound(true));
}

#[test]
fn sound_handler_changes_only_cancellation() {
    let (_dir, mut host) = load(
        include_str!("sound.wat"),
        &[
            ("$BODY", ""),
            ("$LOOPING", "i32.const 1"),
            ("$CANCELLED", "local.get 7"),
        ],
        ModGrants {
            audio: true,
            ..Default::default()
        },
    );
    assert_eq!(host.handle_sound(sound(false)).unwrap(), sound(false));
}

#[test]
fn sound_handler_quarantines_traps_imports_and_runaway_calls() {
    for body in [
        "unreachable",
        "call $fuel drop",
        "(loop $forever br $forever)",
    ] {
        let (_dir, mut host) = sound_handler(body, "i32.const 1", true);
        assert!(host.handle_sound(sound(false)).is_err());
        assert!(!host.has_sound_handler());
        assert!(!host.is_active());
    }
}

#[test]
fn sound_handler_bounds_inputs_before_entering_guest() {
    let (_dir, mut host) = sound_handler("", "i32.const 1", true);
    let mut oversized = sound(false);
    oversized.name = "a".repeat(mod_api::MAX_SOUND_NAME_BYTES + 1);
    assert!(host.handle_sound(oversized).is_err());
    let mut invalid = sound(false);
    invalid.position.as_mut().unwrap().x = f32::NAN;
    assert!(host.handle_sound(invalid).is_err());
    assert!(host.has_sound_handler());
    assert!(host.handle_sound(sound(false)).unwrap().cancelled);
}

/// A teleport handler returning the given rotation and server yaw after running its body.
fn teleport_handler(
    body: &str,
    [yaw, pitch]: [&str; 2],
    camera: bool,
) -> (tempfile::TempDir, ModHost) {
    load(
        include_str!("teleport.wat"),
        &[
            ("$BODY", body),
            ("$SERVER_YAW", "f32.const 7"),
            ("$YAW", yaw),
            ("$PITCH", pitch),
        ],
        ModGrants {
            camera,
            ..Default::default()
        },
    )
}

/// A server teleport facing south-west while the player looks north.
fn teleport() -> TeleportContext {
    let server = TeleportRotation {
        yaw: 45.,
        pitch: 10.,
    };
    TeleportContext {
        mode: TeleportMode::Teleport,
        server,
        presented: TeleportRotation {
            yaw: 180.,
            pitch: -20.,
        },
        rotation: server,
    }
}

#[test]
fn teleport_handler_requires_explicit_export_and_camera_grant() {
    let (_dir, mut host) = teleport_handler("", ["local.get 3", "local.get 4"], false);
    assert!(!host.has_teleport_handler());
    assert!(host.handle_teleport(teleport()).is_err());
    assert!(host.is_active());
}

#[test]
fn teleport_handler_replaces_only_the_rotation() {
    let (_dir, mut host) = teleport_handler("", ["local.get 3", "local.get 4"], true);
    assert!(host.has_teleport_handler());
    let handled = host.handle_teleport(teleport()).unwrap();
    assert_eq!(
        handled,
        TeleportContext {
            rotation: teleport().presented,
            ..teleport()
        }
    );
    let (_dir, mut unchanged) = teleport_handler("", ["local.get 5", "local.get 6"], true);
    assert_eq!(unchanged.handle_teleport(teleport()).unwrap(), teleport());
}

#[test]
fn teleport_handler_quarantines_traps_and_invalid_rotations() {
    for (body, rotation) in [
        ("unreachable", ["local.get 3", "local.get 4"]),
        (
            "(loop $forever br $forever)",
            ["local.get 3", "local.get 4"],
        ),
        ("", ["f32.const nan", "local.get 4"]),
        ("", ["local.get 3", "f32.const 90.5"]),
        ("", ["local.get 3", "f32.const inf"]),
    ] {
        let (_dir, mut host) = teleport_handler(body, rotation, true);
        assert!(host.handle_teleport(teleport()).is_err());
        assert!(!host.has_teleport_handler());
        assert!(!host.is_active());
    }
}

#[test]
fn teleport_handler_may_pass_through_an_out_of_range_server_rotation() {
    let (_dir, mut host) = teleport_handler("", ["local.get 5", "local.get 6"], true);
    let server = TeleportRotation {
        yaw: 45.,
        pitch: 270.,
    };
    let incoming = TeleportContext {
        server,
        rotation: server,
        ..teleport()
    };
    assert_eq!(host.handle_teleport(incoming).unwrap(), incoming);
    assert!(host.is_active());
}

/// A chat-send handler whose body runs first and that returns `length` bytes of the text and
/// `cancelled` as computed.
fn chat_send_handler(
    body: &str,
    length: &str,
    cancelled: &str,
    chat: bool,
) -> (tempfile::TempDir, ModHost) {
    load(
        include_str!("chat_send.wat"),
        &[
            ("$BODY", body),
            ("$LENGTH", length),
            ("$CANCELLED", cancelled),
        ],
        ModGrants {
            chat,
            ..Default::default()
        },
    )
}

/// One submitted command with the given incoming cancellation.
fn chat_line(cancelled: bool) -> ChatSendContext {
    ChatSendContext {
        text: "/fixture argument".into(),
        cancelled,
    }
}

#[test]
fn chat_send_handler_requires_explicit_export_and_chat_grant() {
    let (_dir, mut host) = chat_send_handler("", "local.get 1", "i32.const 1", false);
    assert!(!host.has_chat_send_handler());
    assert!(host.handle_chat_send(chat_line(false), true).is_err());
    assert!(host.is_active());
    let (_dir, sound) = sound_handler("", "i32.const 1", true);
    assert!(!sound.has_chat_send_handler());
    // Neither Controls nor Commands, granted before handlers existed, covers sent chat.
    let mut grants = ModGrants {
        controls: true,
        commands: vec!["fixture".into()],
        ..Default::default()
    };
    for authorized in [false, true] {
        grants.chat = authorized;
        let substitutions = [
            ("$BODY", ""),
            ("$LENGTH", "local.get 1"),
            ("$CANCELLED", "local.get 2"),
        ];
        let (_dir, host) = load(
            include_str!("chat_send.wat"),
            &substitutions,
            grants.clone(),
        );
        assert_eq!(host.has_chat_send_handler(), authorized);
    }
}

#[test]
fn chat_send_handler_changes_only_sticky_cancellation() {
    let (_dir, mut cancel) = chat_send_handler("", "i32.const 1", "i32.const 1", true);
    assert!(cancel.has_chat_send_handler());
    assert_eq!(
        cancel.handle_chat_send(chat_line(false), true).unwrap(),
        chat_line(true)
    );
    let (_dir, mut restore) = chat_send_handler("", "local.get 1", "i32.const 0", true);
    for cancelled in [false, true] {
        assert_eq!(
            restore
                .handle_chat_send(chat_line(cancelled), true)
                .unwrap(),
            chat_line(cancelled)
        );
    }
}

#[test]
fn chat_send_handler_quarantines_traps_imports_and_runaway_calls() {
    for body in [
        "unreachable",
        "call $fuel drop",
        "(loop $forever br $forever)",
    ] {
        let (_dir, mut host) = chat_send_handler(body, "local.get 1", "i32.const 1", true);
        assert!(host.handle_chat_send(chat_line(false), true).is_err());
        assert!(!host.has_chat_send_handler());
        assert!(!host.is_active());
        assert!(host.take_handler_error().is_some());
        assert!(host.take_handler_error().is_none());
    }
}

/// Copying a returned context costs no guest fuel, so its size is bounded instead.
#[test]
fn oversized_handler_results_quarantine_before_the_host_copies_them() {
    let limit = mod_api::MAX_HANDLER_RESULT_BYTES;
    for (length, accepted) in [(limit / 2, true), (limit + 1, false)] {
        let length = format!("i32.const {length}");
        let (_dir, mut host) = chat_send_handler("", &length, "i32.const 1", true);
        assert_eq!(
            host.handle_chat_send(chat_line(false), true).is_ok(),
            accepted
        );
        assert_eq!(host.is_active(), accepted);
    }
}

/// Reading a line, or leaving one another mod cancelled, never authorizes its folder. Neither
/// does cancelling a line that no granted command starts or that server UI supplied.
#[test]
fn only_cancelling_the_players_own_granted_command_authorizes_its_folder() {
    for (command, incoming, returned, authored, authorized) in [
        ("fixture", false, "i32.const 1", true, true),
        ("fixture", false, "i32.const 0", true, false),
        ("fixture", true, "i32.const 1", true, false),
        ("another", false, "i32.const 1", true, false),
        ("fixture", false, "i32.const 1", false, false),
    ] {
        let (_dir, mut host) = load(
            include_str!("chat_send.wat"),
            &[
                ("$BODY", ""),
                ("$LENGTH", "local.get 1"),
                ("$CANCELLED", returned),
            ],
            ModGrants {
                chat: true,
                files: vec![command.into()],
                ..Default::default()
            },
        );
        host.handle_chat_send(chat_line(incoming), authored)
            .unwrap();
        assert_eq!(host.instance.names_folder("argument"), authorized);
    }
}

/// A guest that always attempts to replace the read-only facts.
fn chat_message_handler(body: &str, chat: bool) -> (tempfile::TempDir, ModHost) {
    load(
        include_str!("chat_message.wat"),
        &[("$BODY", body)],
        ModGrants {
            chat,
            hud: true,
            ..Default::default()
        },
    )
}

/// A multiline whisper exercises every string field of the component ABI.
fn whisper() -> ChatMessageContext {
    ChatMessageContext {
        kind: ChatLineKind::Whisper,
        source: Some("Alex".into()),
        sender: Some(ChatSender {
            name: "Alex".into(),
            head: Some("client-raster:player-heads/Alex".into()),
        }),
        text: "first\nsecond §a✓".into(),
        cancelled: false,
    }
}

#[test]
fn hud_grant_alone_cannot_read_or_change_chat() {
    let (_dir, mut host) = chat_message_handler("unreachable", false);
    assert!(!host.has_chat_message_handler());
    assert!(host.handle_chat_message(whisper()).is_err());
    assert!(host.is_active());
    assert_eq!(host.last_fuel_used(), 0);
}

#[test]
fn multiline_chat_preserves_facts_and_rejected_input_costs_no_fuel() {
    let (_dir, mut host) = chat_message_handler("", true);
    assert_eq!(host.handle_chat_message(whisper()).unwrap(), whisper());
    assert!(host.last_fuel_used() > 0);
    let oversized = "a".repeat(mod_api::MAX_CHAT_MESSAGE_BYTES + 1);
    for row in [
        ChatMessageContext {
            text: oversized.clone(),
            ..whisper()
        },
        ChatMessageContext {
            source: Some(oversized.clone()),
            ..whisper()
        },
        ChatMessageContext {
            sender: Some(ChatSender {
                name: oversized.clone(),
                head: None,
            }),
            ..whisper()
        },
        ChatMessageContext {
            sender: Some(ChatSender {
                name: "Alex".into(),
                head: Some(oversized),
            }),
            ..whisper()
        },
    ] {
        assert!(host.handle_chat_message(row).is_err());
        assert_eq!(host.last_fuel_used(), 0);
    }
    assert!(host.has_chat_message_handler());
}

/// A server must not be able to stop a mod with the longest row the mod is offered.
#[test]
fn the_largest_chat_row_can_be_scanned_and_returned_whole() {
    let scan_and_return_sender = "
        local.get 1 local.set $sender
        i32.const 0 local.set 0
        (loop $scan
          local.get $text local.get 0 i32.add
          local.get $text local.get 0 i32.add i32.load8_u
          i32.store8
          local.get 0 i32.const 1 i32.add local.tee 0
          local.get $length i32.lt_u br_if $scan)";
    let (_dir, mut host) = chat_message_handler(scan_and_return_sender, true);
    let row = ChatMessageContext {
        source: Some("a".repeat(mod_api::MAX_CHAT_MESSAGE_BYTES)),
        sender: Some(ChatSender {
            name: "b".repeat(mod_api::MAX_CHAT_MESSAGE_BYTES),
            head: Some("c".repeat(mod_api::MAX_CHAT_MESSAGE_BYTES)),
        }),
        text: "é".repeat(mod_api::MAX_CHAT_MESSAGE_BYTES / 2),
        ..whisper()
    };
    assert_eq!(host.handle_chat_message(row.clone()).unwrap(), row);
    assert!(host.last_fuel_used() > mod_api::HANDLER_CALL_FUEL);
    assert!(host.has_chat_message_handler());
}

/// Non-BMP sender fields at the byte cap round-trip through the component ABI unchanged.
#[test]
fn a_max_size_utf16_sender_round_trips() {
    let (_dir, mut host) = chat_message_handler("", true);
    // Each character is a UTF-16 surrogate pair and four UTF-8 bytes.
    let fill = "🦀".repeat(mod_api::MAX_CHAT_MESSAGE_BYTES / "🦀".len());
    assert_eq!(fill.len(), mod_api::MAX_CHAT_MESSAGE_BYTES);
    let row = ChatMessageContext {
        sender: Some(ChatSender {
            name: fill.clone(),
            head: Some(fill),
        }),
        ..whisper()
    };
    assert_eq!(host.handle_chat_message(row.clone()).unwrap(), row);
}

#[test]
fn invalid_chat_results_and_imports_quarantine_and_report_the_component() {
    let [oversized, uncopied] = [
        mod_api::MAX_CHAT_MESSAGE_BYTES,
        mod_api::MAX_CHAT_MESSAGE_RESULT_BYTES,
    ]
    .map(|limit| format!("i32.const {} local.set $length", limit + 1));
    for body in [
        oversized.as_str(),
        uncopied.as_str(),
        "local.get $text i32.const 255 i32.store8",
        "call $fuel drop",
        "unreachable",
        "(loop $forever br $forever)",
    ] {
        let (_dir, mut host) = chat_message_handler(body, true);
        assert!(host.handle_chat_message(whisper()).is_err());
        assert!(!host.is_active());
        assert!(host.last_fuel_used() > 0);
        assert!(host.take_handler_error().is_some());
    }
}
