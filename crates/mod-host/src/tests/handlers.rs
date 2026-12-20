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

/// Guest code for `set-holding`, trapping unless the host answers as expected.
fn set_holding(delay_ms: u32, denied: bool) -> String {
    format!(
        "i32.const 1 i32.const {delay_ms} i32.const 1 i32.const 256 call $set \
         i32.const 256 i32.load8_u i32.const {} i32.ne if unreachable end",
        u8::from(denied)
    )
}

/// An inbound handler running `frame` each frame and returning `hold` and `release`.
fn inbound_handler(
    frame: &str,
    body: &str,
    [hold, release]: [&str; 2],
    packet_delay: bool,
) -> (tempfile::TempDir, ModHost) {
    load(
        include_str!("inbound.wat"),
        &[
            ("$FRAME", frame),
            ("$BODY", body),
            ("$HOLD", hold),
            ("$RELEASE", release),
        ],
        ModGrants {
            packet_delay,
            ..Default::default()
        },
    )
}

/// A partial move of one actor, arriving while three events are held.
fn inbound() -> InboundContext {
    InboundContext {
        kind: InboundKind::ActorMove,
        actor: Some(9),
        movement: Some(InboundMovement {
            x: Some(1.),
            y: None,
            z: Some(3.),
            yaw: None,
        }),
        presented: None,
        elapsed_ms: 0,
        held: 3,
        hold: false,
        release: false,
    }
}

#[test]
fn inbound_holding_requires_the_grant_and_a_bounded_delay() {
    let keep = ["i32.const 1", "i32.const 0"];
    for (delay, granted) in [
        (50, false),
        (0, true),
        (mod_api::MAX_INBOUND_HOLD_MS + 1, true),
    ] {
        let (_dir, mut host) = inbound_handler(&set_holding(delay, true), "", keep, granted);
        host.frame(false).unwrap();
        assert!(host.inbound_holding().is_none());
        assert!(host.handle_inbound(inbound()).is_err());
        assert!(host.is_active());
    }
    let frame = set_holding(mod_api::MAX_INBOUND_HOLD_MS, false);
    let (_dir, mut host) = inbound_handler(&frame, "", keep, true);
    assert!(host.inbound_holding().is_none());
    host.frame(false).unwrap();
    let holding = host.inbound_holding().unwrap();
    assert_eq!(holding.delay_ms, mod_api::MAX_INBOUND_HOLD_MS);
    assert_eq!(holding.expiry, InboundExpiry::All);
}

#[test]
fn inbound_handler_decides_only_hold_and_release_from_fresh_values() {
    let frame = set_holding(50, false);
    let (_dir, mut host) = inbound_handler(
        &frame,
        "",
        [
            "local.get 0 i32.load offset=104",
            "local.get 0 i32.load8_u offset=108",
        ],
        true,
    );
    host.frame(false).unwrap();
    let incoming = InboundContext {
        held: 1,
        hold: true,
        ..inbound()
    };
    let handled = host.handle_inbound(incoming).unwrap();
    assert!(handled.hold, "the handler reads the held count");
    assert!(!handled.release, "a hold is never carried into a handler");
    assert_eq!(
        (handled.kind, handled.actor),
        (incoming.kind, incoming.actor)
    );
    assert_eq!(handled.movement, incoming.movement);
}

#[test]
fn inbound_release_is_consumed_once_and_dropped_with_the_component() {
    let frame = format!("{} i32.const 256 call $release", set_holding(50, false));
    let (_dir, mut host) = inbound_handler(&frame, "", ["i32.const 0"; 2], true);
    assert!(!host.take_inbound_release());
    host.frame(false).unwrap();
    assert!(host.take_inbound_release());
    assert!(!host.take_inbound_release());

    let (_dir, mut trap) = inbound_handler(&frame, "unreachable", ["i32.const 1"; 2], true);
    trap.frame(false).unwrap();
    assert!(trap.handle_inbound(inbound()).is_err());
    assert!(!trap.is_active());
    assert!(trap.inbound_holding().is_none());
    assert!(!trap.take_inbound_release());
}

#[test]
fn inbound_handler_sees_its_actor_as_the_last_frame_observed_it() {
    let frame = set_holding(50, false);
    let hold = [
        "local.get 0 i32.load8_u offset=60 local.get 0 f32.load offset=92 f32.const 2 f32.eq i32.and",
        "local.get 0 i32.load8_u offset=64",
    ];
    let (_dir, mut host) = inbound_handler(&frame, "", hold, true);
    host.frame(false).unwrap();
    let unseen = host.handle_inbound(inbound()).unwrap();
    assert!(!unseen.hold && !unseen.release);

    host.observe_modules(observed_player(9)).unwrap();
    host.frame(false).unwrap();
    let seen = host.handle_inbound(inbound()).unwrap();
    assert!(seen.hold && seen.release);
    let other = InboundContext {
        actor: Some(8),
        ..inbound()
    };
    assert!(!host.handle_inbound(other).unwrap().hold);
}

/// One hurt-free player two blocks tall, as a frame observes it.
fn observed_player(runtime_id: u64) -> crate::module_observations::ModuleObservations {
    crate::module_observations::ModuleObservations {
        actors: vec![crate::ObservedActor {
            actor: crate::ActorObservation {
                session: 1,
                dimension: 0,
                runtime_id,
                player: true,
                position: (1., 64., 3.),
                boxes: vec![crate::ActorObservationBounds {
                    min: (0., 64., 2.),
                    max: (2., 66., 4.),
                }],
                name: String::new(),
                identifier: "minecraft:player".into(),
                yaw: 0.,
                pitch: 0.,
                pickable: true,
                hittable: None,
                look_origin: None,
                look_direction: None,
                invisible: false,
                sneaking: false,
                hurt: false,
                health: None,
            },
            max_health: None,
            unique_id: 9,
        }],
        ..Default::default()
    }
}
