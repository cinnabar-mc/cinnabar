use super::*;

/// One handler fixture: its source, placeholder substitutions and grants.
type HandlerSpec<'a> = (&'a str, Vec<(&'a str, &'a str)>, ModGrants);

/// Loads one handler per spec against the host's ABI fixtures.
fn handlers(specs: Vec<HandlerSpec>) -> ModHosts {
    let directory = tempfile::tempdir().unwrap();
    let mods = specs
        .into_iter()
        .enumerate()
        .map(|(index, (fixture, substitutions, grants))| {
            let source = substitutions
                .iter()
                .fold(fixture.to_owned(), |source, (from, to)| {
                    source.replace(from, to)
                });
            let path = directory.path().join(format!("handler-{index}.wat"));
            std::fs::write(&path, source).unwrap();
            (path, grants)
        })
        .collect();
    load_set(mods)
}

/// Sound handlers running `body` and then returning `cancelled`, in load order.
fn sound_handlers(bodies: &[(&str, &str)]) -> ModHosts {
    handlers(
        bodies
            .iter()
            .map(|&(body, cancelled)| {
                (
                    include_str!("../../../mod-host/src/tests/sound.wat"),
                    vec![
                        ("$BODY", body),
                        ("$LOOPING", "local.get 6"),
                        ("$CANCELLED", cancelled),
                    ],
                    ModGrants {
                        audio: true,
                        ..Default::default()
                    },
                )
            })
            .collect(),
    )
}

/// Two identical non-positional requests.
fn sounds() -> Vec<mod_host::SoundContext> {
    vec![
        mod_host::SoundContext {
            name: "fixture.sound".into(),
            position: None,
            looping: false,
            cancelled: false,
        };
        2
    ]
}

#[test]
fn an_audio_only_guest_can_play_from_frame_but_not_init() {
    let directory = tempfile::tempdir().unwrap();
    let probe = Probe {
        init: "call $play",
        extra: "call $play",
        ..Probe::new("random.orb", 1000, 0.5)
    };
    let mut host = ModHost::load_with_grants(
        &probe.write(directory.path()),
        ModGrants {
            audio: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(host.take_sounds().is_empty());
    host.frame(false).unwrap();
    assert_eq!(host.take_sounds().len(), 1);
    assert!(host.take_sounds().is_empty());
}

#[test]
fn sound_requests_cross_the_component_boundary_only_once_after_success() {
    let failed = Probe {
        extra: "call $play unreachable",
        ..Probe::new("failed", 1000, 0.5)
    };
    let played = Probe {
        extra: "call $play",
        ..Probe::new("random.orb", 6000, -0.5)
    };
    let (mut hosts, _, failures) = run(&[failed, played], 1);
    assert_eq!(failures, [0]);
    assert!(!hosts.has_sound_handlers());
    assert_eq!(
        hosts.take_sounds().collect::<Vec<_>>(),
        [mod_host::ModSound {
            name: "random.orb".into(),
            volume: 0.5,
            pitch: 1.25,
        }]
    );
    assert!(hosts.take_sounds().next().is_none());
}

#[test]
fn a_burst_from_earlier_mods_cannot_crowd_out_another_mods_first_sound() {
    let burst = "call $play ".repeat(mod_api::MAX_SOUNDS_PER_FRAME);
    let count = mod_api::TOTAL_SOUNDS_PER_FRAME.div_ceil(mod_api::MAX_SOUNDS_PER_FRAME);
    let labels: Vec<_> = (0..count).map(|i| format!("burst.{i}")).collect();
    let mut probes: Vec<_> = labels
        .iter()
        .map(|label| Probe {
            extra: &burst,
            ..Probe::new(label, 1000, 0.5)
        })
        .collect();
    probes.push(Probe {
        extra: "call $play",
        ..Probe::new("last", 6000, -0.5)
    });
    let (mut hosts, _, failures) = run(&probes, 1);
    assert!(failures.is_empty());
    let sounds: Vec<_> = hosts.take_sounds().collect();
    assert_eq!(sounds.len(), mod_api::TOTAL_SOUNDS_PER_FRAME);
    for probe in &probes {
        assert!(sounds[..probes.len()].iter().any(|s| s.name == probe.label));
    }
    assert!(hosts.take_sounds().next().is_none());
}

/// A later handler sees an earlier cancellation and cannot undo it.
#[test]
fn sound_cancellation_is_sticky_across_components() {
    let mut hosts = sound_handlers(&[("", "i32.const 1"), ("", "i32.const 0")]);
    assert_eq!(hosts.handle_sounds(sounds()), [false, false]);
    let mut hosts = sound_handlers(&[("", "local.get 7"), ("", "local.get 7")]);
    assert_eq!(hosts.handle_sounds(sounds()), [true, true]);
}

/// Runaway handlers consume the frame's pool; skipped handlers stay active and run next frame.
#[test]
fn sound_handler_budget_bounds_fanout_without_trapping_skipped_components() {
    let runaway_count = (mod_api::TOTAL_SOUND_HANDLER_FUEL / mod_api::HANDLER_CALL_FUEL) as usize;
    let mut bodies = vec![("(loop $forever br $forever)", "i32.const 1"); runaway_count];
    bodies.push(("", "i32.const 1"));
    let mut hosts = sound_handlers(&bodies);
    assert_eq!(hosts.handle_sounds(sounds()), [true, true]);
    assert!((0..runaway_count).all(|index| !hosts.host(index).is_active()));
    assert!(hosts.host(runaway_count).has_sound_handler());
    assert_eq!(hosts.handle_sounds(sounds()), [false, false]);
}

/// Teleport handlers returning `[yaw, pitch]` expressions over the incoming context.
fn teleport_handlers(rotations: &[[&str; 2]]) -> ModHosts {
    handlers(
        rotations
            .iter()
            .map(|&[yaw, pitch]| {
                (
                    include_str!("../../../mod-host/src/tests/teleport.wat"),
                    vec![
                        ("$BODY", ""),
                        ("$SERVER_YAW", "local.get 1"),
                        ("$YAW", yaw),
                        ("$PITCH", pitch),
                    ],
                    ModGrants {
                        camera: true,
                        ..Default::default()
                    },
                )
            })
            .collect(),
    )
}

/// Bedrock degrees as a teleport rotation.
fn rotation(yaw: f32, pitch: f32) -> mod_host::TeleportRotation {
    mod_host::TeleportRotation { yaw, pitch }
}

/// A server teleport while the player looks elsewhere.
fn teleport() -> mod_host::TeleportContext {
    mod_host::TeleportContext {
        mode: mod_host::TeleportMode::Teleport,
        server: rotation(45., 10.),
        presented: rotation(180., -20.),
        rotation: rotation(45., 10.),
    }
}

/// Each teleport handler receives the previous handler's rotation; a failure keeps it.
#[test]
fn teleport_handlers_chain_rotations_in_load_order() {
    let mut hosts = teleport_handlers(&[
        ["local.get 3", "local.get 4"],
        ["local.get 5 f32.const 1 f32.add", "local.get 6"],
        ["f32.const nan", "local.get 6"],
    ]);
    let handled = hosts.handle_teleport(teleport());
    assert_eq!(handled.rotation, rotation(181., -20.));
    assert_eq!(handled.server, teleport().server);
    assert!(!hosts.host(2).is_active());
    assert!(hosts.host(1).has_teleport_handler());
}

/// Chat handlers running `body` and then returning `cancelled`, in load order.
fn chat_send_handlers(bodies: &[(&str, &str)]) -> ModHosts {
    handlers(
        bodies
            .iter()
            .map(|&(body, cancelled)| {
                (
                    include_str!("../../../mod-host/src/tests/chat_send.wat"),
                    vec![
                        ("$BODY", body),
                        ("$LENGTH", "local.get 1"),
                        ("$CANCELLED", cancelled),
                    ],
                    ModGrants {
                        chat: true,
                        ..Default::default()
                    },
                )
            })
            .collect(),
    )
}

/// A later handler sees an earlier cancellation and cannot undo it.
#[test]
fn chat_cancellation_is_sticky_across_components() {
    let mut hosts = chat_send_handlers(&[("", "i32.const 1"), ("", "i32.const 0")]);
    assert!(hosts.has_chat_send_handlers());
    assert!(!hosts.handle_chat_send("/fixture", true));
    let mut hosts = chat_send_handlers(&[("unreachable", "i32.const 1"), ("", "local.get 2")]);
    assert!(hosts.handle_chat_send("/fixture", true));
    assert!(!hosts.host(0).is_active());
}

/// Runaway handlers spend one line's allowance; skipped handlers still see the next line.
#[test]
fn chat_send_handler_budget_is_renewed_for_each_line() {
    let runaway_count =
        (mod_api::TOTAL_CHAT_SEND_HANDLER_FUEL / mod_api::HANDLER_CALL_FUEL) as usize;
    let mut bodies = vec![("(loop $forever br $forever)", "i32.const 1"); runaway_count];
    bodies.push(("", "i32.const 1"));
    let mut hosts = chat_send_handlers(&bodies);
    assert!(hosts.handle_chat_send("first", true));
    assert!((0..runaway_count).all(|index| !hosts.host(index).is_active()));
    assert!(hosts.host(runaway_count).has_chat_send_handler());
    assert!(!hosts.handle_chat_send("second", true));
}

/// Runs one frame without observations and returns the mods it reports as failed.
fn frame_failures(hosts: &mut ModHosts) -> Vec<usize> {
    let mut failures = Vec::new();
    hosts.begin_frame();
    run_frame(
        hosts,
        FrameInput {
            native_editing: None,
            modules: None,
            pressed: false,
            controls: &mod_host::empty_controls(),
            previous_cues: &[],
            player_state: None,
            world_observation: None,
            fps: None,
            sidebar: None,
            chat: &[],
            chat_events: &[],
            gameplay_facts: Default::default(),
        },
        |_| (None, None),
        |index, _| failures.push(index),
    );
    failures
}

/// Handlers run between frames, so a stopped mod would otherwise still be listed as running.
#[test]
fn the_next_frame_reports_a_mod_its_handler_stopped_once() {
    let mut hosts = chat_send_handlers(&[("", "local.get 2"), ("unreachable", "i32.const 1")]);
    assert!(hosts.handle_chat_send("/fixture", true));
    assert_eq!(frame_failures(&mut hosts), [1]);
    assert!(frame_failures(&mut hosts).is_empty());

    let mut hosts = teleport_handlers(&[["f32.const nan", "f32.const 0"]]);
    hosts.handle_teleport(teleport());
    assert_eq!(frame_failures(&mut hosts), [0]);
}

/// Chat-message handlers whose bodies may edit the text bytes and the cancellation flag.
fn chat_message_handlers(bodies: &[&str]) -> ModHosts {
    handlers(
        bodies
            .iter()
            .map(|&body| {
                (
                    include_str!("../../../mod-host/src/tests/chat_message.wat"),
                    vec![("$BODY", body)],
                    ModGrants {
                        chat: true,
                        ..Default::default()
                    },
                )
            })
            .collect(),
    )
}

/// One received row before any handler runs.
fn incoming_chat() -> mod_host::ChatMessageContext {
    mod_host::ChatMessageContext {
        kind: mod_host::ChatLineKind::Whisper,
        source: Some("Alex".into()),
        sender: Some(mod_host::ChatSender {
            name: "Alex".into(),
            head: Some("client-raster:player-heads/Alex".into()),
        }),
        text: "a\nb".into(),
        cancelled: false,
    }
}

#[test]
fn chat_message_handlers_chain_rewrites_and_cannot_undo_cancellation() {
    let mut hosts = chat_message_handlers(&[
        "local.get $text i32.const 65 i32.store8 i32.const 1 local.set $cancelled",
        "unreachable",
        "local.get $cancelled i32.eqz if unreachable end
         local.get $text local.get $text i32.load8_u i32.const 1 i32.add i32.store8
         i32.const 0 local.set $cancelled",
    ]);
    let handled = hosts.handle_chat_message(incoming_chat());
    assert_eq!(handled.text, "B\nb");
    assert!(handled.cancelled);
    assert_eq!(handled.kind, incoming_chat().kind);
    assert_eq!(handled.source, incoming_chat().source);
    assert!(hosts.host(2).has_chat_message_handler());
    assert_eq!(frame_failures(&mut hosts), [1]);
}

#[test]
fn exhausted_chat_message_budget_keeps_prior_rewrites_and_skips_until_next_frame() {
    let calls = (mod_api::TOTAL_CHAT_MESSAGE_HANDLER_FUEL / mod_api::CHAT_MESSAGE_HANDLER_CALL_FUEL)
        as usize;
    let mut bodies = vec!["(loop $forever br $forever)"; calls];
    bodies[0] = "local.get $text i32.const 65 i32.store8";
    bodies.push("i32.const 1 local.set $cancelled");
    let mut hosts = chat_message_handlers(&bodies);
    let handled = hosts.handle_chat_message(incoming_chat());
    assert_eq!(handled.text, "A\nb");
    assert!(!handled.cancelled);
    assert!((1..calls).all(|i| !hosts.host(i).is_active()));
    assert!(hosts.host(calls).has_chat_message_handler());
    assert!(!hosts.has_chat_message_handlers());
    assert_eq!(hosts.handle_chat_message(incoming_chat()), incoming_chat());
    hosts.begin_frame();
    assert!(hosts.handle_chat_message(incoming_chat()).cancelled);
}
