use super::*;
use crate::{
    GameplaySnapshot, GameplayVector3, ModGrants,
    runtime::{CALLBACK_FUEL, FRAME_FUEL, Instance, commit_event},
};
use cinnabar::extension::{
    input::{Host as _, Selection},
    panel::Host as _,
    settings::Host as _,
};
use wasmtime::Engine;

fn state(grants: ModGrants) -> State {
    State::new(grants, "{\"cps\":12}".into(), Default::default())
}

#[test]
fn scroll_requires_controls_and_a_frame_callback_and_claims_commit_transactionally() {
    let mut state = state(ModGrants::default());
    assert!(state.read_scroll().unwrap().is_err());
    assert!(state.reserve_scroll(vec!["KeyC".into()]).unwrap().is_err());
    state.grants.controls = true;
    state.controls.scroll = crate::ScrollFrame {
        line_x: 0.5,
        line_y: 2.0,
        pixel_x: 0.0,
        pixel_y: -12.0,
    };
    state.controls.frame.focused = true;
    assert_eq!(state.read_scroll().unwrap().unwrap(), crate::empty_scroll());
    state.controls.begin_text_frame();
    let first = state.read_scroll().unwrap().unwrap();
    assert_eq!(first.line_y, 2.0);
    assert_eq!(state.read_scroll().unwrap().unwrap(), first);
    state.controls.frame.panel_open = true;
    assert_eq!(state.read_scroll().unwrap().unwrap(), crate::empty_scroll());
    state.controls.frame.panel_open = false;
    state.controls.frame.focused = false;
    assert_eq!(state.read_scroll().unwrap().unwrap(), crate::empty_scroll());
    state
        .reserve_scroll(vec!["KeyC".into(), "KeyC".into()])
        .unwrap()
        .unwrap();
    assert!(state.controls.scroll_keys.is_empty());
    state.controls.commit();
    assert_eq!(state.controls.scroll_keys, ["KeyC"]);
    assert!(
        state
            .reserve_scroll(vec!["../bad".into()])
            .unwrap()
            .is_err()
    );
    state.reserve_scroll(Vec::new()).unwrap().unwrap();
    state.controls.commit();
    assert!(state.controls.scroll_keys.is_empty());
    state.reserve_scroll(vec!["KeyC".into()]).unwrap().unwrap();
    state.controls.revoke();
    state.controls.commit();
    assert!(state.controls.scroll_keys.is_empty());
    assert_eq!(state.controls.scroll, crate::empty_scroll());
}

#[test]
fn scroll_transactions_keep_observations_and_commit_only_successful_reservations() {
    let grants = ModGrants {
        controls: true,
        ..Default::default()
    };
    let mut native = state(grants.clone());
    native.controls.frame.focused = true;
    native.controls.begin_text_frame();
    native.controls.scroll = crate::ScrollFrame {
        line_y: 1.0,
        ..crate::empty_scroll()
    };
    native.reserve_scroll(vec!["KeyC".into()]).unwrap().unwrap();
    native.controls.commit();

    let mut callback = state(grants);
    callback.controls = native.controls.transaction();
    native.controls.scroll = crate::empty_scroll();
    assert_eq!(callback.read_scroll().unwrap().unwrap().line_y, 1.0);
    assert_eq!(callback.controls.scroll_keys, ["KeyC"]);
    callback
        .reserve_scroll(vec!["KeyR".into()])
        .unwrap()
        .unwrap();
    assert_eq!(native.controls.scroll_keys, ["KeyC"]);
    native.controls.accept(callback.controls, true, true);
    native.controls.commit();
    assert_eq!(native.controls.scroll_keys, ["KeyR"]);
    assert_eq!(native.controls.scroll, crate::empty_scroll());

    native.reserve_scroll(vec!["KeyA".into()]).unwrap().unwrap();
    native.controls.rollback();
    native.controls.commit();
    assert_eq!(native.controls.scroll_keys, ["KeyR"]);
}

/// A minimal surface panel with the `controls` JSON array.
fn panel_json(controls: &str) -> String {
    format!(
        r#"{{"controls":{controls},"surface":{}}}"#,
        crate::tests::panel_surface("local")
    )
}

fn panel() -> String {
    panel_json(r#"[{"kind":"toggle","id":"enabled","label":"Enabled","value":false}]"#)
}

/// Publishes one bounded native text field through the same admission path as a guest.
fn text_panel(state: &mut State) {
    state
        .set_content(panel_json(
            r#"[{"kind":"text","id":"name","label":"Name","value":"Main","min_chars":1,"max_chars":8}]"#,
        ))
        .unwrap()
        .unwrap();
    state.controls.commit();
}

/// Native text stays exact across reads and deferred preparation, and revocation removes it.
#[test]
fn native_text_input_is_granted_bounded_and_stable_until_execution() {
    let mut state = state(ModGrants {
        controls: true,
        ..Default::default()
    });
    text_panel(&mut state);
    super::queue_text_events(
        &mut state,
        vec![ui::mod_panel::TextEvent {
            id: "name".into(),
            value: "é🙂".into(),
        }],
    )
    .unwrap();
    state.controls.begin_frame();
    assert!(state.read_text_events().unwrap().unwrap().is_empty());
    state.controls.begin_text_frame();
    let first = state.read_text_events().unwrap().unwrap();
    assert_eq!(first[0].value, "é🙂");
    assert_eq!(state.read_text_events().unwrap().unwrap(), first);
    assert!(
        matches!(&state.controls.panel.as_ref().unwrap().controls[0],ui::mod_panel::Control::Text {value,..} if value=="é🙂")
    );
    state.grants.controls = false;
    assert!(state.read_text_events().unwrap().is_err());
    state.controls.revoke();
    assert!(state.controls.text_events.is_empty());
}

/// One invalid native edit rejects the whole batch without partially changing retained values.
#[test]
fn native_text_input_rejects_invalid_batches_transactionally() {
    let mut state = state(ModGrants {
        controls: true,
        ..Default::default()
    });
    text_panel(&mut state);
    for (id, value) in [
        ("name", ""),
        ("name", "123456789"),
        ("name", "a\nb"),
        ("missing", "Name"),
    ] {
        let edits = vec![
            ui::mod_panel::TextEvent {
                id: "name".into(),
                value: "Changed".into(),
            },
            ui::mod_panel::TextEvent {
                id: id.into(),
                value: value.into(),
            },
        ];
        assert!(super::queue_text_events(&mut state, edits).is_err());
        assert!(state.controls.text_events.is_empty());
        assert!(
            matches!(&state.controls.panel.as_ref().unwrap().controls[0],ui::mod_panel::Control::Text {value,..} if value=="Main")
        );
    }
    assert!(
        super::queue_text_events(
            &mut state,
            vec![
                ui::mod_panel::TextEvent {
                    id: "name".into(),
                    value: "Name".into()
                };
                ui::mod_panel::MAX_PANEL_EVENTS + 1
            ]
        )
        .is_err()
    );
}

/// A deferred frame keeps committed text, and the next executed frame consumes it exactly once.
#[test]
fn native_text_input_survives_callback_deferral() {
    let mut config = wasmtime::Config::new();
    config.consume_fuel(true).async_support(true);
    let engine = Engine::new(&config).unwrap();
    let component = br#"(component
        (core module $m (func (export "init")) (func (export "frame")))
        (core instance $i (instantiate $m))
        (func (export "init") (canon lift (core func $i "init")))
        (func (export "frame") (canon lift (core func $i "frame"))))"#;
    let mut instance = Instance::new(
        &engine,
        component,
        ModGrants {
            controls: true,
            ..Default::default()
        },
        "{}".into(),
        Default::default(),
        None,
    )
    .unwrap();
    text_panel(instance.store.data_mut());
    instance
        .queue_text_events(vec![ui::mod_panel::TextEvent {
            id: "name".into(),
            value: "PvP".into(),
        }])
        .unwrap();
    let budget = crate::CallbackBudget::new(0);
    instance.callback_budget = Some(budget.clone());
    instance
        .observe_frame(false, None, None, None, empty_controls())
        .unwrap();
    instance.frame(crate::CallbackOutcome::Executed).unwrap();
    assert_eq!(instance.store.data().controls.text_events[0].value, "PvP");
    budget.reset(FRAME_FUEL);
    instance
        .observe_frame(false, None, None, None, empty_controls())
        .unwrap();
    instance.frame(crate::CallbackOutcome::Executed).unwrap();
    assert!(instance.store.data().controls.text_events.is_empty());
    assert!(instance.is_active());
}

/// Only the mod whose open panel owns input reads the pointer and wheel; a non-finite pointer
/// is rejected before any guest can read it.
#[test]
fn pointer_and_wheel_reach_only_an_open_panel() {
    let engine = Engine::new(
        wasmtime::Config::new()
            .consume_fuel(true)
            .async_support(true),
    )
    .unwrap();
    let component = br#"(component
        (core module $m (func (export "init")) (func (export "frame")))
        (core instance $i (instantiate $m))
        (func (export "init") (canon lift (core func $i "init")))
        (func (export "frame") (canon lift (core func $i "frame"))))"#;
    let mut instance = Instance::new(
        &engine,
        component,
        ModGrants {
            controls: true,
            ..Default::default()
        },
        "{}".into(),
        Default::default(),
        None,
    )
    .unwrap();
    for panel_open in [true, false] {
        let controls = ControlFrame {
            panel_open,
            ..control_frame()
        };
        instance
            .observe_frame(false, None, None, None, controls)
            .unwrap();
        let read = instance.store.data_mut().read_controls().unwrap().unwrap();
        let expected = if panel_open {
            (Some((12.0, 34.0)), 1.0)
        } else {
            (None, 0.0)
        };
        assert_eq!((read.pointer, read.wheel), expected);
    }
    for (pointer, wheel) in [(Some((f32::NAN, 0.0)), 0.0), (None, f32::INFINITY)] {
        let controls = ControlFrame {
            pointer,
            wheel,
            ..control_frame()
        };
        assert!(
            instance
                .observe_frame(false, None, None, None, controls)
                .is_err()
        );
    }
}

#[test]
fn panel_layout_reads_need_controls_authority_and_an_open_panel() {
    let layout = ui::mod_hud::PanelLayout {
        size: [600., 400.],
        scale: 0.5,
        offset: [0., 0.],
    };
    for controls in [true, false] {
        let mut state = state(ModGrants {
            controls,
            ..Default::default()
        });
        state.set_content(panel()).unwrap().ok();
        state.controls.commit();
        state.controls.layout = Some(layout);
        assert!(
            state.read_layout().unwrap().is_none(),
            "the panel is closed"
        );
        state.controls.open = true;
        let read = state.read_layout().unwrap();
        assert_eq!(
            read.map(|read| (read.width, read.height, read.scale, read.offset)),
            controls.then_some((600., 400., 0.5, (0., 0.)))
        );
    }
}

#[test]
fn panel_press_reads_need_controls_authority_and_an_open_panel() {
    let press = ui::mod_hud::PanelPress {
        id: "strength".into(),
        rect: [10., 20., 120., 16.],
        to_local: [0.5, 0., 0., 0.5, 5., 10.],
        held: true,
    };
    for controls in [true, false] {
        let mut state = state(ModGrants {
            controls,
            ..Default::default()
        });
        state.set_content(panel()).unwrap().ok();
        state.controls.commit();
        state.controls.press = Some(press.clone());
        assert!(state.read_press().unwrap().is_none(), "the panel is closed");
        state.controls.open = true;
        let read = state.read_press().unwrap();
        assert_eq!(
            read.map(|read| {
                let local = read.to_local;
                (
                    read.id,
                    [read.x, read.y, read.width, read.height],
                    [local.a, local.b, local.c, local.d, local.e, local.f],
                    read.held,
                )
            }),
            controls.then(|| {
                (
                    "strength".to_owned(),
                    [10., 20., 120., 16.],
                    [0.5, 0., 0., 0.5, 5., 10.],
                    true,
                )
            })
        );
    }
}

fn snapshot() -> GameplaySnapshot {
    GameplaySnapshot {
        session: 1,
        dimension: 0,
        eye: GameplayVector3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        },
        yaw: 0.0,
        pitch: 0.0,
        frame_seconds: 0.01,
        attack_held: true,
    }
}

#[test]
fn optional_imports_deny_without_explicit_grants() {
    let mut state = state(ModGrants::default());
    assert!(state.read_controls().unwrap().is_err());
    assert!(
        state
            .read_selected_controls(Selection {
                keys_pressed: None,
                keys_held: None,
                keys_admitted: None,
                events: true,
            })
            .unwrap()
            .is_err()
    );
    assert!(state.reserve_keys(vec!["KeyA".into()]).unwrap().is_err());
    assert!(state.set_content(panel()).unwrap().is_err());
    assert!(state.load().unwrap().is_err());
    assert!(state.save("{}".into()).unwrap().is_err());
    assert!(state.set_reach(Some(5.0)).unwrap().is_err());
    assert!(state.pulse_attack().unwrap().is_err());
    state.controls.commit();
    assert!(state.controls.panel.is_none());
    assert!(state.controls.keys.is_empty());
    assert_eq!(state.controls.interaction, InteractionOutput::default());
}

/// Updates are visible only after callback commit and cannot partially apply a bad batch.
#[test]
fn panel_patch_obeys_transaction_boundaries() {
    let mut state = state(ModGrants {
        controls: true,
        ..Default::default()
    });
    state.set_content(panel()).unwrap().unwrap();
    state.controls.commit();
    let before = state.controls.panel.clone();
    state
        .update_content(r#"{"controls":[{"id":"enabled","value":true}]}"#.into())
        .unwrap()
        .unwrap();
    assert_eq!(state.controls.panel, before);
    assert!(
        state
            .update_content(
                r#"{"controls":[{"id":"enabled","value":false},{"id":"unknown","value":true}]}"#
                    .into()
            )
            .unwrap()
            .is_err()
    );
    state.controls.commit();
    assert!(matches!(
        state.controls.panel.as_ref().unwrap().controls[0],
        ui::mod_panel::Control::Toggle { value: true, .. }
    ));
    state
        .update_content(r#"{"controls":[{"id":"enabled","value":false}]}"#.into())
        .unwrap()
        .unwrap();
    state.controls.revoke();
    state.controls.commit();
    assert!(state.controls.panel.is_none());
}

/// A panel patch naming `show_gameplay_hud` changes the retained flag until another patch
/// changes it or new content replaces the panel.
#[test]
fn panel_patches_change_the_gameplay_hud_flag_until_new_content() {
    let mut state = state(ModGrants {
        controls: true,
        ..Default::default()
    });
    let shown = |state: &State| state.controls.panel.as_ref().unwrap().show_gameplay_hud;
    state.set_content(panel()).unwrap().unwrap();
    state.controls.commit();
    assert!(!shown(&state));
    for (patch, expected) in [
        (r#"{"show_gameplay_hud":true}"#, true),
        (r#"{"controls":[{"id":"enabled","value":true}]}"#, true),
        (r#"{"show_gameplay_hud":false}"#, false),
        (r#"{"show_gameplay_hud":true}"#, true),
    ] {
        state.update_content(patch.into()).unwrap().unwrap();
        state.controls.commit();
        assert_eq!(shown(&state), expected, "{patch}");
    }
    state.set_content(panel()).unwrap().unwrap();
    state.controls.commit();
    assert!(!shown(&state), "new content replaces the flag");
}

/// A legacy replacement cannot select routes validated against a different control schema.
#[test]
fn registered_panel_routes_reject_a_replaced_schema() {
    let mut state = state(ModGrants {
        controls: true,
        ..Default::default()
    });
    let bundle = serde_json::json!({"panel":serde_json::from_str::<serde_json::Value>(&panel()).unwrap(),"surfaces":{}}).to_string();
    state.controls.bundle = Some(std::sync::Arc::new(
        ui::mod_panel::PanelBundle::parse(&bundle).unwrap(),
    ));
    state.set_content(panel()).unwrap().unwrap();
    state.controls.commit();
    state
        .update_content(r#"{"controls":[{"id":"enabled","label":"New label"}]}"#.into())
        .unwrap()
        .unwrap();
    state.controls.commit();
    state.set_content(panel_json("[]")).unwrap().unwrap();
    state.controls.commit();
    assert!(state.update_content("{}".into()).unwrap().is_err());
    assert!(state.controls.panel.as_ref().unwrap().controls.is_empty());
}

/// Supplies distinguishable keys and event ordering with every current control flag set.
fn control_frame() -> ControlFrame {
    ControlFrame {
        seconds: 0.01,
        focused: true,
        gameplay: true,
        panel_open: true,
        keys_pressed: vec!["ShiftLeft".into(), "KeyB".into(), "KeyA".into()],
        keys_held: vec!["KeyC".into(), "KeyB".into(), "ShiftLeft".into()],
        keys_admitted: vec!["KeyB".into(), "ShiftLeft".into()],
        events: vec![
            crate::ControlEvent {
                id: "enabled".into(),
                value: 1.0,
            },
            crate::ControlEvent {
                id: "size".into(),
                value: 3.0,
            },
        ],
        pointer: Some((12.0, 34.0)),
        wheel: 1.0,
    }
}

#[test]
fn selected_reads_preserve_full_read_equivalence_and_do_not_consume_observations() {
    let mut state = state(ModGrants {
        controls: true,
        ..Default::default()
    });
    state.controls.frame = control_frame();
    let all = state
        .read_selected_controls(Selection {
            keys_pressed: None,
            keys_held: None,
            keys_admitted: None,
            events: true,
        })
        .unwrap()
        .unwrap();
    assert_eq!(all, state.read_controls().unwrap().unwrap());

    let selected = state
        .read_selected_controls(Selection {
            keys_pressed: Some(vec!["KeyB".into(), "ShiftLeft".into(), "KeyB".into()]),
            keys_held: Some(vec!["ShiftLeft".into(), "KeyC".into(), "KeyZ".into()]),
            keys_admitted: Some(vec!["ShiftLeft".into(), "KeyZ".into()]),
            events: false,
        })
        .unwrap()
        .unwrap();
    assert_eq!(selected.keys_pressed, ["ShiftLeft", "KeyB"]);
    assert_eq!(selected.keys_held, ["KeyC", "ShiftLeft"]);
    assert_eq!(selected.keys_admitted, ["ShiftLeft"]);
    assert!(selected.events.is_empty());
    assert_eq!(
        selected,
        ControlFrame {
            keys_pressed: selected.keys_pressed.clone(),
            keys_held: selected.keys_held.clone(),
            keys_admitted: selected.keys_admitted.clone(),
            events: Vec::new(),
            ..all.clone()
        }
    );
    assert_eq!(state.read_controls().unwrap().unwrap(), all);

    let empty = state
        .read_selected_controls(Selection {
            keys_pressed: Some(Vec::new()),
            keys_held: Some(Vec::new()),
            keys_admitted: Some(Vec::new()),
            events: true,
        })
        .unwrap()
        .unwrap();
    assert!(
        empty.keys_pressed.is_empty()
            && empty.keys_held.is_empty()
            && empty.keys_admitted.is_empty()
    );
    assert_eq!(empty.events, all.events);
}

#[test]
fn selected_reads_validate_each_name_list_and_share_the_callback_read_limit() {
    let mut state = state(ModGrants {
        controls: true,
        ..Default::default()
    });
    for names in [
        vec![String::new()],
        vec!["Key-A".into()],
        vec!["x".repeat(mod_api::MAX_CONTROL_KEY_BYTES + 1)],
        vec!["KeyA".into(); mod_api::MAX_CONTROL_KEYS + 1],
    ] {
        for pressed in [true, false] {
            state.controls.begin_frame();
            let selection = Selection {
                keys_pressed: pressed.then(|| names.clone()),
                keys_held: (!pressed).then(|| names.clone()),
                keys_admitted: Some(Vec::new()),
                events: false,
            };
            assert!(state.read_selected_controls(selection).unwrap().is_err());
        }
    }
    state.controls.begin_frame();
    state.controls.frame = control_frame();
    let bounded = state
        .read_selected_controls(Selection {
            keys_pressed: Some(vec!["KeyA".into(); mod_api::MAX_CONTROL_KEYS]),
            keys_held: Some(vec!["x".repeat(mod_api::MAX_CONTROL_KEY_BYTES)]),
            keys_admitted: Some(Vec::new()),
            events: false,
        })
        .unwrap()
        .unwrap();
    assert_eq!(bounded.keys_pressed, ["KeyA"]);
    assert!(bounded.keys_held.is_empty());
    state.controls.begin_frame();
    state.controls.frame = control_frame();
    for index in 0..mod_api::MAX_IMPORT_WRITES {
        if index % 2 == 0 {
            state.read_controls().unwrap().unwrap();
        } else {
            state
                .read_selected_controls(Selection {
                    keys_pressed: None,
                    keys_held: Some(Vec::new()),
                    keys_admitted: Some(Vec::new()),
                    events: false,
                })
                .unwrap()
                .unwrap();
        }
    }
    assert!(
        state
            .read_selected_controls(Selection {
                keys_pressed: None,
                keys_held: None,
                keys_admitted: None,
                events: true,
            })
            .is_err()
    );
    state.controls.begin_frame();
    let renewed = state
        .read_selected_controls(Selection {
            keys_pressed: None,
            keys_held: None,
            keys_admitted: None,
            events: true,
        })
        .unwrap()
        .unwrap();
    assert_eq!(renewed, empty_controls());
    assert_eq!(state.read_controls().unwrap().unwrap(), renewed);
}

#[test]
fn controls_publish_after_success_and_revoke_after_trap() {
    let mut state = state(ModGrants {
        controls: true,
        settings: true,
        ..Default::default()
    });
    assert_eq!(state.load().unwrap().unwrap(), "{\"cps\":12}");
    state.set_content(panel()).unwrap().unwrap();
    state
        .reserve_keys(vec!["F8".into(), "F8".into()])
        .unwrap()
        .unwrap();
    state.save("{\"cps\":20}".into()).unwrap().unwrap();
    assert!(state.controls.panel.is_none());
    assert!(state.controls.dirty_settings.is_none());
    state.controls.commit();
    assert!(state.controls.panel.is_some());
    assert_eq!(state.controls.keys, ["F8"]);
    assert_eq!(
        state.controls.dirty_settings.as_deref(),
        Some("{\"cps\":20}")
    );
    state.controls.open = true;
    state.controls.revoke();
    assert!(!state.controls.open);
    assert!(state.controls.panel.is_none());
    assert!(state.controls.keys.is_empty());
}

#[test]
fn interaction_requires_current_held_input_and_never_survives_frame() {
    let mut state = state(ModGrants {
        interaction: true,
        ..Default::default()
    });
    assert!(state.set_reach(Some(5.0)).unwrap().is_err());
    assert!(state.pulse_attack().unwrap().is_err());
    state.snapshot = Some(snapshot());
    for value in [
        f32::NAN,
        f32::INFINITY,
        -1.0,
        mod_api::MAX_ENTITY_REACH_BLOCKS + 1.0,
    ] {
        assert!(state.set_reach(Some(value)).unwrap().is_err());
    }
    state.controls.begin_frame();
    state.set_reach(Some(5.0)).unwrap().unwrap();
    state.pulse_attack().unwrap().unwrap();
    state.pulse_attack().unwrap().unwrap();
    assert_eq!(state.controls.interaction, InteractionOutput::default());
    state.controls.commit();
    assert_eq!(
        state.controls.interaction,
        InteractionOutput {
            attack_reach: Some(5.0),
            attack_pulse: true,
            ..Default::default()
        }
    );
    state.controls.begin_frame();
    assert_eq!(state.controls.interaction, InteractionOutput::default());
    state.snapshot.as_mut().unwrap().attack_held = false;
    assert!(state.pulse_attack().unwrap().is_err());
}

#[test]
fn rejects_malformed_controls_and_bounded_import_spam() {
    let mut state = state(ModGrants {
        controls: true,
        settings: true,
        ..Default::default()
    });
    assert!(
        state
            .set_content(panel().replace("\"value\":false", "\"value\":0"))
            .unwrap()
            .is_err()
    );
    assert!(state.reserve_keys(vec!["../file".into()]).unwrap().is_err());
    assert!(state.save("[]".into()).unwrap().is_err());
    assert!(
        state
            .save(format!(
                "{{\"value\":\"{}\"}}",
                "a".repeat(mod_api::MAX_SETTINGS_BYTES)
            ))
            .unwrap()
            .is_err()
    );
    state.controls.begin_frame();
    for _ in 0..mod_api::MAX_IMPORT_WRITES {
        state.read_controls().unwrap().unwrap();
    }
    assert!(state.read_controls().is_err());
    let mut frame = empty_controls();
    frame.seconds = f32::NAN;
    assert!(validate_frame(&frame).is_err());
    frame.seconds = 0.01;
    frame.events.push(crate::ControlEvent {
        id: "../bad".into(),
        value: 1.0,
    });
    assert!(validate_frame(&frame).is_err());
}

#[test]
fn callback_controls_budgets_are_independent_and_preserve_retained_state() {
    let mut config = wasmtime::Config::new();
    config.consume_fuel(true).async_support(true);
    let engine = Engine::new(&config).unwrap();
    let component = br#"(component
        (core module $m (func (export "init")) (func (export "frame")))
        (core instance $i (instantiate $m))
        (func (export "init") (canon lift (core func $i "init")))
        (func (export "frame") (canon lift (core func $i "frame"))))"#;
    let mut instance = Instance::new(
        &engine,
        component,
        ModGrants {
            controls: true,
            settings: true,
            ..Default::default()
        },
        "{}".into(),
        Default::default(),
        None,
    )
    .unwrap();
    let state = instance.store.data_mut();
    state.set_content(panel()).unwrap().unwrap();
    state.reserve_keys(vec!["KeyR".into()]).unwrap().unwrap();
    state.controls.commit();
    state.controls.begin_frame();
    state.controls.frame = control_frame();
    for (fuel, settings_reads) in [
        (FRAME_FUEL, false),
        (CALLBACK_FUEL, true),
        (CALLBACK_FUEL, false),
    ] {
        instance
            .run(fuel, commit_event, |_, store| {
                for _ in 0..mod_api::MAX_IMPORT_WRITES {
                    let state = store.data_mut();
                    if settings_reads {
                        assert_eq!(state.load()?.unwrap(), "{}");
                    } else {
                        assert_eq!(state.read_controls()?.unwrap(), control_frame());
                    }
                    state.save("{}".into())?.unwrap();
                }
                Ok(())
            })
            .unwrap();
        assert!(instance.is_active());
        let controls = &instance.store.data().controls;
        assert_eq!(controls.frame, control_frame());
        assert!(controls.panel.is_some());
        assert_eq!(controls.keys, ["KeyR"]);
        assert_eq!(controls.settings(), "{}");
    }
    assert!(
        instance
            .run(CALLBACK_FUEL, commit_event, |_, store| {
                for _ in 0..=mod_api::MAX_IMPORT_WRITES {
                    store.data_mut().read_controls()?.unwrap();
                }
                Ok(())
            })
            .is_err()
    );
    assert!(!instance.is_active());
}

#[test]
fn larger_panel_catalogs_do_not_increase_the_input_batch_limit() {
    let mut frame = empty_controls();
    frame.events = (0..ui::mod_panel::MAX_PANEL_EVENTS)
        .map(|index| crate::ControlEvent {
            id: format!("setting_{index}"),
            value: 1.0,
        })
        .collect();
    assert!(validate_frame(&frame).is_ok());
    frame.events.push(crate::ControlEvent {
        id: "overflow".into(),
        value: 1.,
    });
    assert!(validate_frame(&frame).is_err());
}

/// Live changes survive deferred callbacks, coalesce, and remain separate from legacy commits.
#[test]
fn native_field_input_coalesces_and_retains_modifiers() {
    use ui::mod_panel::{FieldEvent, FieldKey, FieldModifiers, TextEvent};
    let mut state = state(ModGrants {
        controls: true,
        ..Default::default()
    });
    text_panel(&mut state);
    if let ui::mod_panel::Control::Text {
        live,
        navigation_keys,
        ..
    } = &mut Arc::make_mut(state.controls.panel.as_mut().unwrap()).controls[0]
    {
        *live = true;
        *navigation_keys = true;
    }
    let change = |value: &str| {
        FieldEvent::Change(TextEvent {
            id: "name".into(),
            value: value.into(),
        })
    };
    super::queue_field_events(&mut state, vec![change("a")]).unwrap();
    state.controls.begin_frame();
    state.controls.begin_text_frame();
    state.controls.finish_text_frame(true);
    super::queue_field_events(
        &mut state,
        vec![
            change("ab"),
            FieldEvent::Key(FieldKey {
                id: "name".into(),
                key: "Enter".into(),
                modifiers: FieldModifiers {
                    shift: true,
                    ..Default::default()
                },
            }),
        ],
    )
    .unwrap();
    state.controls.begin_frame();
    assert!(state.read_field_events().unwrap().unwrap().is_empty());
    state.controls.begin_text_frame();
    let events = state.read_field_events().unwrap().unwrap();
    assert_eq!(events.len(), 2);
    assert!(
        matches!(&events[0], cinnabar::extension::input::FieldEvent::Change(event) if event.value == "ab")
    );
    assert!(
        matches!(&events[1], cinnabar::extension::input::FieldEvent::Key(event) if event.key == "Enter" && event.shift)
    );
    assert_eq!(state.read_field_events().unwrap().unwrap(), events);
    assert!(state.read_text_events().unwrap().unwrap().is_empty());
    state.controls.finish_text_frame(false);
    assert!(state.controls.field_events.is_empty());
}

/// Invalid additive batches cannot update a valid earlier entry or bypass field bounds/flags.
#[test]
fn native_field_input_validation_is_transactional() {
    use ui::mod_panel::{FieldEvent, FieldKey, TextEvent};
    let mut state = state(ModGrants {
        controls: true,
        ..Default::default()
    });
    text_panel(&mut state);
    let change = |value: &str| {
        FieldEvent::Change(TextEvent {
            id: "name".into(),
            value: value.into(),
        })
    };
    assert!(super::queue_field_events(&mut state, vec![change("a")]).is_err());
    if let ui::mod_panel::Control::Text { live, .. } =
        &mut Arc::make_mut(state.controls.panel.as_mut().unwrap()).controls[0]
    {
        *live = true;
    }
    for invalid in [
        change("123456789"),
        change("line\nbreak"),
        FieldEvent::Key(FieldKey {
            id: "name".into(),
            key: "ArrowDown".into(),
            modifiers: Default::default(),
        }),
    ] {
        assert!(super::queue_field_events(&mut state, vec![change("okay"), invalid]).is_err());
        assert!(state.controls.field_events.is_empty());
        assert!(
            matches!(&state.controls.panel.as_ref().unwrap().controls[0], ui::mod_panel::Control::Text { value, .. } if value == "Main")
        );
    }
    super::queue_field_events(&mut state, vec![change("")]).unwrap();
    assert!(
        matches!(&state.controls.field_events[0], FieldEvent::Change(event) if event.value.is_empty())
    );
    assert!(
        matches!(&state.controls.panel.as_ref().unwrap().controls[0], ui::mod_panel::Control::Text { value, .. } if value == "Main")
    );
    state.grants.controls = false;
    assert!(state.read_field_events().unwrap().is_err());
    state.controls.revoke();
    assert!(state.controls.field_events.is_empty());
}

/// Deferred delivery never replays an old submission over the last admitted live value.
#[test]
fn native_field_input_deferred_submits_preserve_retained_values() {
    use ui::mod_panel::{Control, FieldEvent, TextEvent};
    let mut state = state(ModGrants {
        controls: true,
        ..Default::default()
    });
    text_panel(&mut state);
    if let Control::Text { live, .. } =
        &mut Arc::make_mut(state.controls.panel.as_mut().unwrap()).controls[0]
    {
        *live = true;
    }
    let text = |value: &str| TextEvent {
        id: "name".into(),
        value: value.into(),
    };
    super::queue_field_events(
        &mut state,
        vec![
            FieldEvent::Submit(text("a")),
            FieldEvent::Change(text("ab")),
        ],
    )
    .unwrap();
    state.controls.begin_text_frame();
    state.controls.finish_text_frame(true);
    super::queue_field_events(&mut state, vec![FieldEvent::Change(text(""))]).unwrap();
    assert!(
        matches!(&state.controls.panel.as_ref().unwrap().controls[0],
        Control::Text { value, .. } if value == "ab")
    );
    assert_eq!(
        state.controls.field_events,
        vec![FieldEvent::Submit(text("a")), FieldEvent::Change(text(""))]
    );
}

/// Weather policy is granted, transactional, retained and revoked on failure.
#[test]
fn local_weather_policy_commits_and_revokes() {
    use cinnabar::extension::environment::{Host as _, Weather};
    let mut config = wasmtime::Config::new();
    config.consume_fuel(true).async_support(true);
    let engine = Engine::new(&config).unwrap();
    let component = br#"(component
        (core module $m (func (export "init")) (func (export "frame")))
        (core instance $i (instantiate $m))
        (func (export "init") (canon lift (core func $i "init")))
        (func (export "frame") (canon lift (core func $i "frame"))))"#;
    let mut instance = Instance::new(
        &engine,
        component,
        ModGrants {
            controls: true,
            environment: true,
            ..Default::default()
        },
        "{}".into(),
        Default::default(),
        None,
    )
    .unwrap();
    instance
        .run(FRAME_FUEL, commit_event, |_, store| {
            let state = store.data_mut();
            state.set_weather_override(Some(Weather::Rain))?.unwrap();
            assert!(state.environment.weather_override.is_none());
            Ok(())
        })
        .unwrap();
    assert!(matches!(instance.weather_override(), Some(Weather::Rain)));
    instance.begin_frame();
    instance
        .run(FRAME_FUEL, commit_event, |_, _| Ok(()))
        .unwrap();
    assert!(matches!(instance.weather_override(), Some(Weather::Rain)));
    instance
        .run(FRAME_FUEL, commit_event, |_, store| {
            store.data_mut().set_weather_override(None)?.unwrap();
            Ok(())
        })
        .unwrap();
    assert!(instance.weather_override().is_none());
    instance
        .run(FRAME_FUEL, commit_event, |_, store| {
            store
                .data_mut()
                .set_weather_override(Some(Weather::Thunder))?
                .unwrap();
            Ok(())
        })
        .unwrap();
    assert!(
        instance
            .run(FRAME_FUEL, commit_event, |_, store| {
                store
                    .data_mut()
                    .set_weather_override(Some(Weather::Clear))?
                    .unwrap();
                anyhow::bail!("synthetic callback failure")
            })
            .is_err()
    );
    assert!(instance.weather_override().is_none());
}

/// Missing grants and exclusive ownership cannot replace a previously staged policy.
#[test]
fn weather_policy_admission_rejects_denied_writes() {
    use cinnabar::extension::environment::{Host as _, Weather};
    let mut denied = state(ModGrants::default());
    assert!(
        denied
            .set_weather_override(Some(Weather::Clear))
            .unwrap()
            .is_err()
    );
    assert!(denied.environment.pending_weather.is_none());
    let mut allowed = state(ModGrants {
        environment: true,
        ..Default::default()
    });
    allowed.exclusive.environment = true;
    assert!(
        allowed
            .set_weather_override(Some(Weather::Rain))
            .unwrap()
            .is_err()
    );
    assert!(allowed.environment.pending_weather.is_none());
}

/// Native editor ownership is reported only with controls authority and only as supplied.
#[test]
fn native_editing_is_granted_and_reports_the_supplied_frame_state() {
    let mut granted = state(ModGrants {
        controls: true,
        ..Default::default()
    });
    assert_eq!(granted.read_native_editing().unwrap(), Ok(false));
    granted.controls.native_editing = true;
    assert_eq!(granted.read_native_editing().unwrap(), Ok(true));
    let mut denied = state(ModGrants::default());
    denied.controls.native_editing = true;
    assert!(denied.read_native_editing().unwrap().is_err());
}

#[path = "controls_tests/panel_visibility.rs"]
mod panel_visibility;

#[test]
fn frozen_panel_shares_until_an_edit_and_cannot_overwrite_new_input() {
    let mut native = state(ModGrants {
        controls: true,
        ..Default::default()
    });
    let (_, baseline) = test_alloc::count(|| native.controls.transaction());
    text_panel(&mut native);
    let (retained, allocations) = test_alloc::count(|| native.controls.transaction());
    assert_eq!(allocations, baseline);
    drop(retained);
    let mut guest = native.frame_transaction();
    assert!(Arc::ptr_eq(
        native.controls.panel.as_ref().unwrap(),
        guest.controls.panel.as_ref().unwrap()
    ));
    queue_text_events(
        &mut native,
        vec![ui::mod_panel::TextEvent {
            id: "name".into(),
            value: "Edited".into(),
        }],
    )
    .unwrap();
    assert!(
        matches!(&guest.controls.panel.as_ref().unwrap().controls[0],
        ui::mod_panel::Control::Text { value, .. } if value == "Main")
    );
    guest.set_content(panel()).unwrap().unwrap();
    drop(guest);
    native.controls.commit();
    assert!(
        matches!(&native.controls.panel.as_ref().unwrap().controls[0],
        ui::mod_panel::Control::Text { value, .. } if value == "Edited")
    );
}
