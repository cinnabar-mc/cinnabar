use super::*;
use crate::{DamageShake, ModGrants};
use cinnabar::extension::{camera::Host as _, events::Host as _, gameplay::Host as _};

/// Intents need movement authority and focused gameplay, commit atomically and expire each frame.
#[test]
fn movement_intents_are_granted_focused_and_frame_scoped() {
    let intents = GameplayMovementIntents {
        sprint: true,
        sneak: false,
    };
    let mut denied = state(ModGrants::default());
    denied.controls.frame.focused = true;
    denied.controls.frame.gameplay = true;
    assert!(denied.set_movement_intents(Some(intents)).unwrap().is_err());
    let mut state = state(ModGrants {
        movement: true,
        ..Default::default()
    });
    assert!(state.set_movement_intents(Some(intents)).unwrap().is_err());
    assert!(state.set_movement_intents(None).unwrap().is_ok());
    state.controls.frame.focused = true;
    state.controls.frame.gameplay = true;
    state.set_movement_intents(Some(intents)).unwrap().unwrap();
    assert!(state.world.movement_intents.is_none());
    state.world.commit();
    assert_eq!(state.world.movement_intents, Some(intents));
    state.world.begin_frame();
    state.world.commit();
    assert!(
        state.world.movement_intents.is_none(),
        "an intent lasts one frame unless renewed"
    );
}

/// Control modes need movement authority and focused gameplay, commit atomically and expire
/// each frame unless renewed; omission is always allowed.
#[test]
fn control_modes_are_granted_focused_and_frame_scoped() {
    let modes = crate::GameplayControlModes {
        toggle_sprint: true,
        toggle_sneak: true,
        always_sprint: false,
    };
    let mut denied = state(ModGrants::default());
    denied.controls.frame.focused = true;
    denied.controls.frame.gameplay = true;
    assert!(denied.set_control_modes(Some(modes)).unwrap().is_err());
    assert!(denied.set_control_modes(None).unwrap().is_err());
    let mut state = state(ModGrants {
        movement: true,
        ..Default::default()
    });
    assert!(state.set_control_modes(Some(modes)).unwrap().is_err());
    assert!(state.set_control_modes(None).unwrap().is_ok());
    state.controls.frame.focused = true;
    state.controls.frame.gameplay = true;
    state.set_control_modes(Some(modes)).unwrap().unwrap();
    assert!(state.world.control_modes.is_none(), "staged until commit");
    state.world.commit();
    assert_eq!(state.world.control_modes, Some(modes));
    state.world.begin_frame();
    state.world.commit();
    assert!(
        state.world.control_modes.is_none(),
        "modes last one frame unless renewed"
    );
    state.set_control_modes(Some(modes)).unwrap().unwrap();
    state.set_control_modes(None).unwrap().unwrap();
    state.world.commit();
    assert!(
        state.world.control_modes.is_none(),
        "omission clears the modes"
    );
}

/// The presented camera follows read-frame's grants and frame.
#[test]
fn camera_projection_reads_follow_their_grants() {
    let camera = GameplayCameraPose {
        position: vector(1.0, 66.0, -3.0),
        yaw: 0.5,
        pitch: -0.25,
    };
    let projection = GameplayProjection {
        x: (1., 0., 0., 0.),
        y: (0., 1., 0., 0.),
        z: (0., 0., 0., -1.),
        w: (0., 0., 0.1, 0.),
        vertical_fov: std::f32::consts::FRAC_PI_2,
        aspect_ratio: 1.,
        hud_origin: (0., 0.),
        hud_size: (400., 400.),
    };
    let facts = GameplayFacts {
        camera: Some((camera, projection)),
        ..Default::default()
    };
    let mut denied = state(ModGrants::default());
    denied.gameplay_facts = facts;
    assert!(denied.read_camera().unwrap().is_err());
    assert!(denied.read_projection().unwrap().is_err());
    for players in [true, false] {
        let mut granted = state(ModGrants {
            players,
            terrain: !players,
            ..Default::default()
        });
        granted.gameplay_facts = facts;
        let mut callback = granted.frame_transaction();
        assert_eq!(callback.read_camera().unwrap(), Ok(Some(camera)));
        granted.gameplay_facts = GameplayFacts::default();
        assert_eq!(callback.read_projection().unwrap(), Ok(Some(projection)));
        granted.accept_frame(callback, true, true, 0);
        assert_eq!(granted.read_camera().unwrap(), Ok(None));
        assert_eq!(granted.read_projection().unwrap(), Ok(None));
        granted.gameplay_facts = facts;
        granted.snapshot = None;
        assert_eq!(granted.read_camera().unwrap(), Ok(None));
        assert_eq!(granted.read_projection().unwrap(), Ok(None));
    }
    for pair in [
        (
            GameplayCameraPose {
                yaw: f32::NAN,
                ..camera
            },
            projection,
        ),
        (
            camera,
            GameplayProjection {
                aspect_ratio: 0.,
                ..projection
            },
        ),
        (
            camera,
            GameplayProjection {
                w: (0., f32::INFINITY, 0., 0.),
                ..projection
            },
        ),
    ] {
        assert!(
            validate_facts(&GameplayFacts {
                camera: Some(pair),
                ..facts
            })
            .is_err()
        );
    }
    assert!(validate_facts(&facts).is_ok());
}

/// Even denied reads share the callback allowance with the camera pose.
#[test]
fn camera_projection_budget_resets_with_the_callback() {
    let mut denied = state(ModGrants::default());
    for _ in 0..mod_api::MAX_GAMEPLAY_READS {
        assert!(denied.read_projection().unwrap().is_err());
    }
    assert!(denied.read_camera().is_err());
    denied.begin_callback();
    assert!(denied.read_projection().unwrap().is_err());
}

/// The damage shake needs the camera grant rather than a pose grant, stays readable while a
/// menu owns input, reads none while idle and must be finite to reach a guest.
#[test]
fn damage_shake_read_needs_the_camera_grant() {
    let shake = DamageShake {
        roll: -9.5,
        pitch: 0.0,
    };
    let facts = GameplayFacts {
        damage_shake: Some(shake),
        ..Default::default()
    };
    let mut denied = state(ModGrants {
        players: true,
        terrain: true,
        ..Default::default()
    });
    denied.gameplay_facts = facts;
    assert_eq!(
        denied.read_damage_shake().unwrap(),
        Err("camera capability denied".into())
    );
    let mut granted = state(ModGrants {
        camera: true,
        ..Default::default()
    });
    granted.gameplay_facts = facts;
    assert_eq!(granted.read_damage_shake().unwrap(), Ok(Some(shake)));
    granted.snapshot = None;
    assert_eq!(
        granted.read_damage_shake().unwrap(),
        Ok(Some(shake)),
        "a menu owning input keeps the shake, as it keeps a tilt"
    );
    granted.gameplay_facts = GameplayFacts::default();
    assert_eq!(granted.read_damage_shake().unwrap(), Ok(None), "idle");
    for (roll, pitch) in [(f32::NAN, 0.0), (0.0, f32::INFINITY)] {
        let invalid = GameplayFacts {
            damage_shake: Some(DamageShake { roll, pitch }),
            ..facts
        };
        assert!(validate_facts(&invalid).is_err());
    }
    assert!(validate_facts(&facts).is_ok());
}

/// The player's own perspective needs the camera grant, stays readable while a menu owns
/// input and reads none outside a connected world.
#[test]
fn perspective_read_needs_the_camera_grant() {
    use cinnabar::extension::camera::Perspective as Guest;
    use mod_api::native_camera::Perspective as Native;
    let facts = GameplayFacts {
        perspective: Some(Native::ThirdPersonFront),
        ..Default::default()
    };
    let mut denied = state(ModGrants {
        players: true,
        terrain: true,
        ..Default::default()
    });
    denied.gameplay_facts = facts;
    assert_eq!(
        denied.read_perspective().unwrap(),
        Err("camera capability denied".into())
    );
    let mut granted = state(ModGrants {
        camera: true,
        ..Default::default()
    });
    for (native, guest) in [
        (Native::FirstPerson, Guest::FirstPerson),
        (Native::ThirdPersonBack, Guest::ThirdPersonBack),
        (Native::ThirdPersonFront, Guest::ThirdPersonFront),
    ] {
        granted.gameplay_facts = GameplayFacts {
            perspective: Some(native),
            ..Default::default()
        };
        assert_eq!(granted.read_perspective().unwrap(), Ok(Some(guest)));
    }
    granted.snapshot = None;
    assert_eq!(
        granted.read_perspective().unwrap(),
        Ok(Some(Guest::ThirdPersonFront)),
        "a menu owning input keeps the perspective readable"
    );
    granted.gameplay_facts = GameplayFacts::default();
    assert_eq!(granted.read_perspective().unwrap(), Ok(None), "no world");
}

fn vector(x: f32, y: f32, z: f32) -> GameplayVector3 {
    GameplayVector3 { x, y, z }
}

fn snapshot() -> GameplaySnapshot {
    GameplaySnapshot {
        session: 1,
        dimension: 0,
        eye: vector(0.0, 64.0, 0.0),
        yaw: 0.0,
        pitch: 0.0,
        attack_held: false,
        frame_seconds: 0.016,
    }
}

fn rig(x: f32, z: f32) -> GameplayCameraRig {
    GameplayCameraRig {
        offset: vector(x, 0.5, z),
        roll: 0.1,
        fov_delta: 5.0,
    }
}

fn granted() -> ModGrants {
    ModGrants {
        camera: true,
        commands: vec!["ability".into()],
        ..Default::default()
    }
}

fn state(grants: ModGrants) -> State {
    let mut state = State::new(grants, String::new(), Default::default());
    state.snapshot = Some(snapshot());
    state
}

#[test]
fn new_capabilities_are_denied_by_default() {
    let mut state = state(ModGrants::default());
    assert!(state.set_camera_rig(Some(rig(0.8, 3.0))).unwrap().is_err());
    assert!(state.set_camera_rig(None).unwrap().is_err());
    assert!(
        state
            .request_command("/ability flash".into())
            .unwrap()
            .is_err()
    );
    state.world.commit();
    assert_eq!(state.world.rig, None);
    assert!(state.world.commands.is_empty());
}

#[test]
fn rig_bounds_and_frame_requirement_are_enforced() {
    let mut state = state(granted());
    for bad in [
        rig(MAX_RIG_SIDE_BLOCKS + 0.1, 3.0),
        rig(0.0, -0.1),
        rig(0.0, MAX_RIG_BACK_BLOCKS + 0.1),
        rig(f32::NAN, 3.0),
        GameplayCameraRig {
            roll: MAX_RIG_ROLL_RADIANS + 0.1,
            ..rig(0.0, 3.0)
        },
        GameplayCameraRig {
            fov_delta: -MAX_RIG_FOV_DELTA_DEGREES - 1.0,
            ..rig(0.0, 3.0)
        },
    ] {
        assert!(state.set_camera_rig(Some(bad)).unwrap().is_err());
    }
    state.snapshot = None;
    assert!(state.set_camera_rig(Some(rig(0.8, 3.0))).unwrap().is_err());
    assert!(state.set_camera_rig(None).unwrap().is_ok());
}

#[test]
fn rig_is_retained_across_frames_until_cleared() {
    let mut state = state(granted());
    state.set_camera_rig(Some(rig(0.8, 3.0))).unwrap().unwrap();
    assert_eq!(state.world.rig, None, "staged until the callback returns");
    state.world.commit();
    assert_eq!(state.world.rig, Some(rig(0.8, 3.0)));
    state.world.begin_frame();
    state.world.commit();
    assert_eq!(state.world.rig, Some(rig(0.8, 3.0)));
    state.set_camera_rig(None).unwrap().unwrap();
    state.world.commit();
    assert_eq!(state.world.rig, None);
}

#[test]
fn commands_must_name_a_granted_command_in_printable_text() {
    let mut state = state(granted());
    for bad in [
        "ability flash",
        "/abilityx flash",
        "/op me",
        "/ability \u{a7}flash",
        "/ability\tflash",
    ] {
        assert!(state.request_command(bad.into()).unwrap().is_err(), "{bad}");
    }
    let long = format!("/ability {}", "x".repeat(MAX_COMMAND_BYTES));
    assert!(state.request_command(long).unwrap().is_err());
    state.snapshot = None;
    assert!(state.request_command("/ability".into()).unwrap().is_err());
    state.snapshot = Some(snapshot());
    state
        .request_command("/ability beam start".into())
        .unwrap()
        .unwrap();
    state.request_command("/ability".into()).unwrap().unwrap();
    state.world.commit();
    assert_eq!(state.world.commands, ["/ability beam start", "/ability"]);
}

/// Grants playback without any gameplay observations.
fn audio_granted() -> ModGrants {
    ModGrants {
        audio: true,
        ..Default::default()
    }
}

#[test]
fn denied_and_invalid_sound_calls_spend_the_frame_budget() {
    for (grants, name) in [
        (ModGrants::default(), "random.orb"),
        (audio_granted(), "random:orb"),
    ] {
        let mut state = state(grants);
        for _ in 0..MAX_SOUNDS_PER_FRAME {
            assert!(state.play_sound(name.into(), 1.0, 1.0).unwrap().is_err());
        }
        assert!(state.play_sound("random.orb".into(), 1.0, 1.0).is_err());
        state.world.commit();
        assert!(state.world.sounds.is_empty());
        state.world.begin_frame();
        assert!(state.play_sound(name.into(), 1.0, 1.0).unwrap().is_err());
    }
}

#[test]
fn sounds_must_name_a_definition_within_the_volume_and_pitch_bounds() {
    let long = "a".repeat(MAX_SOUND_NAME_BYTES + 1);
    for (name, volume, pitch) in [
        ("", 1.0, 1.0),
        ("Random.Orb", 1.0, 1.0),
        ("random orb", 1.0, 1.0),
        ("random.orb/", 1.0, 1.0),
        (long.as_str(), 1.0, 1.0),
        ("random.orb", -0.1, 1.0),
        ("random.orb", MAX_PLAYED_SOUND_VOLUME + 0.1, 1.0),
        ("random.orb", f32::NAN, 1.0),
        ("random.orb", 1.0, MIN_PLAYED_SOUND_PITCH - 0.1),
        ("random.orb", 1.0, MAX_PLAYED_SOUND_PITCH + 0.1),
        ("random.orb", 1.0, f32::INFINITY),
    ] {
        let mut state = state(audio_granted());
        assert!(
            state
                .play_sound(name.into(), volume, pitch)
                .unwrap()
                .is_err(),
            "{name} {volume} {pitch}"
        );
        state.world.commit();
        assert!(state.world.sounds.is_empty());
    }
}

#[test]
fn sounds_commit_with_their_frame_and_expire_at_the_next_frame() {
    let mut state = state(audio_granted());
    let name = format!("{:x<MAX_SOUND_NAME_BYTES$}", "a.0_-");
    state
        .play_sound(
            name.clone(),
            MAX_PLAYED_SOUND_VOLUME,
            MAX_PLAYED_SOUND_PITCH,
        )
        .unwrap()
        .unwrap();
    assert!(
        state.world.sounds.is_empty(),
        "staged until the callback returns"
    );
    state.world.commit();
    assert_eq!(
        state.world.sounds,
        [ModSound {
            name,
            volume: MAX_PLAYED_SOUND_VOLUME,
            pitch: MAX_PLAYED_SOUND_PITCH,
        }]
    );
    state.world.begin_frame();
    state.world.commit();
    assert!(state.world.sounds.is_empty());
}

#[test]
fn a_sound_from_a_frame_that_cannot_commit_is_dropped() {
    let mut state = state(audio_granted());
    let mut late = state.world.transaction();
    late.pending_sounds.push(ModSound {
        name: "random.orb".into(),
        volume: 1.0,
        pitch: 1.0,
    });
    state.world.begin_frame();
    state.world.accept(late, false, false);
    state.world.commit();
    assert!(state.world.sounds.is_empty());
}

#[test]
fn the_per_frame_sound_budget_traps() {
    let mut state = state(audio_granted());
    for _ in 0..MAX_SOUNDS_PER_FRAME {
        state
            .play_sound("random.orb".into(), 1.0, 1.0)
            .unwrap()
            .unwrap();
    }
    assert!(state.play_sound("random.orb".into(), 1.0, 1.0).is_err());
}

#[test]
fn per_frame_command_and_cue_budgets_trap() {
    let mut state = state(granted());
    for _ in 0..MAX_COMMANDS_PER_FRAME {
        state
            .request_command("/ability flash".into())
            .unwrap()
            .unwrap();
    }
    assert!(state.request_command("/ability flash".into()).is_err());
    for _ in 0..MAX_CUES_PER_FRAME {
        state
            .emit("ability.flash".into(), vec![1.0])
            .unwrap()
            .unwrap();
    }
    assert!(state.emit("ability.flash".into(), Vec::new()).is_err());
}

#[test]
fn cues_need_short_names_and_finite_values() {
    let mut state = state(ModGrants::default());
    assert!(state.emit(String::new(), Vec::new()).unwrap().is_err());
    assert!(state.emit("Upper".into(), Vec::new()).unwrap().is_err());
    assert!(
        state
            .emit("x".repeat(MAX_CUE_NAME_BYTES + 1), Vec::new())
            .unwrap()
            .is_err()
    );
    assert!(state.emit("a".into(), vec![f32::NAN]).unwrap().is_err());
    assert!(
        state
            .emit("a".into(), vec![0.0; MAX_CUE_VALUES + 1])
            .unwrap()
            .is_err()
    );
    state
        .emit("camera.dodge".into(), vec![-1.0])
        .unwrap()
        .unwrap();
    state.world.commit();
    assert_eq!(
        state.world.cues,
        [ModCue {
            name: "camera.dodge".into(),
            values: vec![-1.0]
        }]
    );
    state.world.begin_frame();
    assert!(state.world.cues.is_empty());
}

#[test]
fn command_grants_reject_non_names() {
    for commands in [
        vec!["Ability".to_owned()],
        vec!["ab ility".to_owned()],
        vec![String::new()],
        vec!["a".to_owned(); mod_api::MAX_COMMAND_GRANTS + 1],
    ] {
        let grants = ModGrants {
            commands,
            ..Default::default()
        };
        assert!(grants.validate().is_err());
    }
    assert!(granted().validate().is_ok());
}

#[test]
fn commands_are_rate_limited_per_second_of_frame_time() {
    let mut state = state(granted());
    let mut sent = 0;
    for _ in 0..MAX_COMMANDS_PER_SECOND * 2 {
        state.world.begin_frame();
        state.world.advance_command_window(0.01);
        if state
            .request_command("/ability flash".into())
            .unwrap()
            .is_ok()
        {
            sent += 1;
        }
        state.world.commit();
    }
    assert_eq!(sent, MAX_COMMANDS_PER_SECOND);
    state.world.advance_command_window(1.0);
    assert!(
        state
            .request_command("/ability flash".into())
            .unwrap()
            .is_ok()
    );
}

fn cue(name: &str) -> ModCue {
    ModCue {
        name: name.into(),
        values: vec![1.0],
    }
}

#[test]
fn delivered_cues_are_filtered_bounded_and_polled_within_budget() {
    let mut delivered = vec![cue("Bad Name"), cue("ability.flash")];
    delivered.extend(std::iter::repeat_n(cue("x"), MAX_INCOMING_CUES + 4));
    let kept = incoming(delivered);
    assert_eq!(kept.len(), MAX_INCOMING_CUES);
    assert_eq!(kept[0], cue("ability.flash"));
    assert!(
        incoming(vec![ModCue {
            name: "a".into(),
            values: vec![f32::NAN]
        }])
        .is_empty()
    );

    let mut state = state(ModGrants::default());
    state.world.incoming = vec![cue("ability.flash")];
    for _ in 0..mod_api::MAX_IMPORT_WRITES {
        assert_eq!(state.poll().unwrap(), [cue("ability.flash")]);
    }
    assert!(state.poll().is_err(), "poll budget traps");
}

/// Builds eligible grounded movement for the current gameplay fixture.
fn movement() -> GameplayMovementSnapshot {
    GameplayMovementSnapshot {
        session: 1,
        dimension: 0,
        tick: 20,
        velocity: vector(0.1, -0.08, 0.1),
        on_ground: true,
        jump_held: false,
        eligible: true,
        knockback_sequence: 1,
    }
}

#[test]
fn movement_input_requires_explicit_grant_and_eligible_frame() {
    let mut denied = state(ModGrants::default());
    denied.motion.snapshot = Some(movement());
    assert!(denied.read_movement().unwrap().is_err());
    assert!(denied.pulse_jump().unwrap().is_err());
    assert!(!denied.motion.pending_jump);
    let mut granted = state(ModGrants {
        movement: true,
        ..Default::default()
    });
    assert_eq!(granted.read_movement().unwrap().unwrap(), None);
    assert!(granted.pulse_jump().unwrap().is_err());
    for (eligible, held) in [(false, false), (true, true)] {
        granted.motion.snapshot = Some(GameplayMovementSnapshot {
            eligible,
            jump_held: held,
            ..movement()
        });
        assert!(granted.pulse_jump().unwrap().is_err());
    }
    granted.motion.snapshot = Some(movement());
    assert_eq!(
        granted.read_movement().unwrap().unwrap(),
        Some(movement().into())
    );
    granted.pulse_jump().unwrap().unwrap();
    assert!(granted.motion.pending_jump);
    assert!(
        !granted.motion.jump_pulse,
        "not committed during guest callback"
    );
    for _ in granted.motion.writes..mod_api::MAX_IMPORT_WRITES {
        granted.pulse_jump().unwrap().unwrap();
    }
    assert!(granted.pulse_jump().is_err(), "bounded import budget traps");
}

#[test]
fn movement_snapshot_rejects_nonfinite_or_foreign_authority() {
    assert!(validate_movement(Some(&snapshot()), Some(&movement())).is_ok());
    assert!(validate_movement(None, Some(&movement())).is_err());
    for bad in [
        GameplayMovementSnapshot {
            session: 2,
            ..movement()
        },
        GameplayMovementSnapshot {
            dimension: 1,
            ..movement()
        },
        GameplayMovementSnapshot {
            velocity: vector(f32::NAN, 0.0, 0.0),
            ..movement()
        },
    ] {
        assert!(validate_movement(Some(&snapshot()), Some(&bad)).is_err());
    }
}

/// Movement overrides are bounded per supplied axis, granted, staged atomically and renewed each frame.
#[test]
fn movement_input_is_bounded_granted_and_frame_scoped() {
    let native = crate::GameplayMovementInput {
        right: -0.5,
        forward: 0.75,
        jump: true,
        sneak: false,
        sprint: false,
    };
    let input = crate::GameplayMovementOverride::from(native);
    let mut denied = state(ModGrants::default());
    denied.controls.frame.focused = true;
    denied.controls.frame.gameplay = true;
    assert!(denied.set_movement_input(Some(input)).unwrap().is_err());
    assert!(denied.read_movement_input().unwrap().is_err());
    let mut state = state(ModGrants {
        movement: true,
        ..Default::default()
    });
    state.gameplay_facts.movement_input = Some(native);
    assert!(state.set_movement_input(Some(input)).unwrap().is_err());
    assert!(state.read_movement_input().unwrap().unwrap().is_none());
    assert!(state.set_movement_input(None).unwrap().is_ok());
    state.controls.frame.focused = true;
    state.controls.frame.gameplay = true;
    state.controls.frame.panel_open = true;
    assert!(state.set_movement_input(Some(input)).unwrap().is_err());
    assert!(state.read_movement_input().unwrap().unwrap().is_none());
    state.controls.frame.panel_open = false;
    assert_eq!(state.read_movement_input().unwrap().unwrap(), Some(native));
    for axis in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.01, 1.01] {
        state.motion.begin_frame();
        assert!(
            state
                .set_movement_input(Some(crate::GameplayMovementOverride {
                    right: Some(axis),
                    forward: None,
                    ..input
                }))
                .unwrap()
                .is_err()
        );
        assert!(
            state
                .set_movement_input(Some(crate::GameplayMovementOverride {
                    right: None,
                    forward: Some(axis),
                    ..input
                }))
                .unwrap()
                .is_err()
        );
    }
    state.set_movement_input(Some(input)).unwrap().unwrap();
    assert!(state.world.movement_input.is_none());
    state.world.commit();
    assert_eq!(state.world.movement_input, Some(input));
    state.world.begin_frame();
    state.world.commit();
    assert!(state.world.movement_input.is_none());
    state.set_movement_input(Some(input)).unwrap().unwrap();
    state.set_movement_input(None).unwrap().unwrap();
    state.world.commit();
    assert!(state.world.movement_input.is_none());
    let strafe = crate::GameplayMovementOverride {
        right: Some(1.0),
        forward: None,
        ..input
    };
    state.set_movement_input(Some(strafe)).unwrap().unwrap();
    state.world.commit();
    assert_eq!(
        state.world.movement_input,
        Some(strafe),
        "an unset axis stays unset"
    );
}

/// Crosshair mining is opt-in, transactional, and released with other frame interactions.
#[test]
fn block_mining_is_granted_and_expires_with_the_frame() {
    let mut denied = state(ModGrants::default());
    assert!(denied.set_block_mining(true).unwrap().is_err());
    assert!(denied.set_block_mining(false).unwrap().is_err());
    let mut state = state(ModGrants {
        interaction: true,
        ..Default::default()
    });
    state.snapshot = None;
    assert!(state.set_block_mining(true).unwrap().is_err());
    state.set_block_mining(false).unwrap().unwrap();
    state.controls.begin_frame();
    state.snapshot = Some(snapshot());
    state.controls.frame.focused = true;
    state.controls.frame.gameplay = true;
    state.controls.frame.panel_open = true;
    assert!(state.set_block_mining(true).unwrap().is_err());
    state.controls.frame.panel_open = false;
    state.set_block_mining(true).unwrap().unwrap();
    assert!(!state.controls.interaction.block_mining);
    state.controls.commit();
    assert!(state.controls.interaction.block_mining);
    assert!(!state.controls.interaction.attack_pulse);
    state.controls.begin_frame();
    state.controls.commit();
    assert!(!state.controls.interaction.block_mining);
    state.controls.frame.focused = true;
    state.controls.frame.gameplay = true;
    state.set_block_mining(true).unwrap().unwrap();
    state.controls.rollback();
    state.controls.commit();
    assert!(!state.controls.interaction.block_mining);
    state.controls.frame.focused = true;
    state.controls.frame.gameplay = true;
    state.set_block_mining(true).unwrap().unwrap();
    state.set_block_mining(false).unwrap().unwrap();
    state.controls.commit();
    assert!(!state.controls.interaction.block_mining);
    state.controls.begin_frame();
    state.controls.frame.focused = true;
    state.controls.frame.gameplay = true;
    state.set_block_mining(true).unwrap().unwrap();
    state.controls.commit();
    state.controls.revoke();
    assert!(!state.controls.interaction.block_mining);
}

#[test]
fn mining_destination_requires_grants_physical_attack_and_successful_frame() {
    let point = GameplayVector3 {
        x: 1.5,
        y: 2.5,
        z: 3.5,
    };
    for (interaction, terrain) in [(false, true), (true, false)] {
        let mut denied = state(ModGrants {
            interaction,
            terrain,
            ..Default::default()
        });
        assert!(
            denied
                .set_block_mining_target(Some(point))
                .unwrap()
                .is_err()
        );
    }
    let mut state = state(ModGrants {
        interaction: true,
        terrain: true,
        ..Default::default()
    });
    state.controls.frame.focused = true;
    state.controls.frame.gameplay = true;
    assert!(state.set_block_mining_target(Some(point)).unwrap().is_err());
    state.gameplay_facts.attack_held = true;
    state.set_block_mining_target(Some(point)).unwrap().unwrap();
    assert!(state.controls.interaction.block_mining_target.is_none());
    state.controls.commit();
    assert_eq!(state.controls.interaction.block_mining_target, Some(point));
    assert!(!state.controls.interaction.block_mining);
    state.controls.begin_frame();
    assert!(state.controls.interaction.block_mining_target.is_none());
    state.controls.frame.focused = true;
    state.controls.frame.gameplay = true;
    for value in [f32::NAN, f32::INFINITY, f32::MAX] {
        assert!(
            state
                .set_block_mining_target(Some(GameplayVector3 { x: value, ..point }))
                .unwrap()
                .is_err()
        );
    }
    state.controls.frame.panel_open = true;
    assert!(state.set_block_mining_target(Some(point)).unwrap().is_err());
    state.set_block_mining_target(None).unwrap().unwrap();
}

#[test]
fn block_target_reads_require_terrain_and_current_gameplay() {
    let point = vector(1.5, 2.5, 3.5);
    let mut denied = state(ModGrants::default());
    assert!(denied.read_block_target().unwrap().is_err());
    let mut state = state(ModGrants {
        terrain: true,
        ..Default::default()
    });
    state.gameplay_facts.block_target = Some(point);
    state.controls.frame.focused = true;
    state.controls.frame.gameplay = true;
    assert_eq!(state.read_block_target().unwrap(), Ok(Some(point)));
    state.controls.frame.panel_open = true;
    assert_eq!(state.read_block_target().unwrap(), Ok(None));
    state.controls.frame.panel_open = false;
    state.snapshot = None;
    assert_eq!(state.read_block_target().unwrap(), Ok(None));
}

#[test]
fn explicit_block_breaks_are_bounded_granted_and_transactional() {
    let point = crate::GameplayBlockPosition { x: 1, y: 64, z: 0 };
    for (interaction, terrain) in [(false, true), (true, false)] {
        let mut denied = state(ModGrants {
            interaction,
            terrain,
            ..Default::default()
        });
        assert!(denied.break_blocks(vec![point]).unwrap().is_err());
    }
    let mut state = state(ModGrants {
        interaction: true,
        terrain: true,
        ..Default::default()
    });
    assert!(state.break_blocks(vec![point]).unwrap().is_err());
    state.controls.frame.focused = true;
    state.controls.frame.gameplay = true;
    state.break_blocks(vec![point, point]).unwrap().unwrap();
    assert!(state.controls.interaction.block_breaks.is_empty());
    assert!(
        state
            .break_blocks(vec![point; mod_api::MAX_BLOCK_BREAKS])
            .unwrap()
            .is_err()
    );
    assert!(
        state
            .break_blocks(vec![crate::GameplayBlockPosition {
                x: i32::MAX,
                ..point
            }])
            .unwrap()
            .is_err()
    );
    state.controls.commit();
    assert_eq!(state.controls.interaction.block_breaks, vec![point]);
    state.controls.begin_frame();
    state.controls.frame.focused = true;
    state.controls.frame.gameplay = true;
    state.break_blocks(vec![point]).unwrap().unwrap();
    state.controls.rollback();
    state.controls.commit();
    assert!(state.controls.interaction.block_breaks.is_empty());
    state.controls.frame.panel_open = true;
    assert!(state.break_blocks(vec![point]).unwrap().is_err());
}

/// Movement output stays committed across frames until a callback completing in its frame
/// replaces it; a late callback cannot renew or release it, and ineligible controls release it.
#[test]
fn retained_movement_output_follows_completed_callbacks_and_eligibility() {
    let modes = crate::GameplayControlModes {
        toggle_sprint: true,
        toggle_sneak: false,
        always_sprint: false,
    };
    let intents = GameplayMovementIntents {
        sprint: true,
        sneak: false,
    };
    let input = crate::GameplayMovementOverride {
        right: Some(1.0),
        forward: Some(1.0),
        jump: false,
        sneak: false,
        sprint: false,
    };
    let committed = |state: &State| {
        (
            state.world.control_modes,
            state.world.movement_intents,
            state.world.movement_input,
        )
    };
    let mut state = state(ModGrants {
        movement: true,
        ..Default::default()
    });
    state.controls.frame.focused = true;
    state.controls.frame.gameplay = true;
    let renew = |state: &mut State| {
        state.set_control_modes(Some(modes)).unwrap().unwrap();
        state.set_movement_intents(Some(intents)).unwrap().unwrap();
        state.set_movement_input(Some(input)).unwrap().unwrap();
    };
    renew(&mut state);
    state.world.commit();
    let all = (Some(modes), Some(intents), Some(input));
    assert_eq!(committed(&state), all);

    state.world.begin_frame();
    assert_eq!(
        committed(&state),
        all,
        "a frame without a callback keeps them"
    );

    let mut late = state.world.transaction();
    late.pending_control_modes = None;
    state.world.begin_frame();
    state.world.accept(late, false, false);
    state.world.commit();
    assert_eq!(
        committed(&state),
        all,
        "a late callback cannot release them"
    );
    state.world.begin_frame();
    state.world.commit();
    assert_eq!(
        committed(&state),
        (None, None, None),
        "a callback completing in its frame without renewal releases them"
    );

    renew(&mut state);
    state.world.commit();
    let mut panel = state.controls.frame.clone();
    panel.panel_open = true;
    state.world.release_unrenewable(&panel);
    assert_eq!(
        committed(&state),
        (Some(modes), Some(intents), None),
        "an open panel releases only the vector"
    );
    let mut unfocused = state.controls.frame.clone();
    unfocused.focused = false;
    state.world.release_unrenewable(&unfocused);
    assert_eq!(committed(&state), (None, None, None));
}
