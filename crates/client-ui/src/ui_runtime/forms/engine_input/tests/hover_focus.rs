//! Keyboard focus and a resting pointer agree on which control shows hover.

use super::*;
use serde_json::{Value, json};

mod confirmation_tests;

fn highlight_presentation() -> UiPresentationRuntime {
    restyled_highlight_presentation(|_| {})
}

fn restyled_highlight_presentation(restyle: impl FnOnce(&mut Value)) -> UiPresentationRuntime {
    let mut presentation = mini_engine_presentation();
    let mut menu = json!({
        "namespace": "server_form",
        "main_screen_content": {
            "type": "stack_panel", "size": [200, 60],
            "controls": [
                {"first@server_form.focus_button": {
                    "collection_index": 0, "default_focus_precedence": 1,
                    "reset_on_focus_lost": false, "$highlight": "First highlighted"
                }},
                {"second@server_form.focus_button": {
                    "collection_index": 1, "$highlight": "Second highlighted"
                }}
            ]
        },
        "focus_button": {
            "type": "button", "size": [200, 30], "focus_enabled": true,
            "default_control": "rest", "hover_control": "highlight",
            "controls": [
                {"rest": {"type": "label", "text": "Rest"}},
                {"highlight": {"type": "label", "text": "$highlight"}}
            ]
        }
    });
    restyle(&mut menu);
    presentation.set_server_ui_pack(&ServerUiPack {
        ui_layers: vec![vec![(
            "ui/server_form.json".into(),
            serde_json::to_vec(&menu).unwrap(),
        )]],
        ..Default::default()
    });
    presentation
}

#[test]
fn action_menu_highlight_survives_hovering_the_input_backdrop() {
    check_input_backdrop_highlight(false);
}

#[test]
fn action_menu_highlight_survives_hovering_a_focusable_input_backdrop() {
    check_input_backdrop_highlight(true);
}

fn check_input_backdrop_highlight(focus_enabled: bool) {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let mut presentation = restyled_highlight_presentation(|pack| {
        let menu = pack["main_screen_content"].take();
        pack["main_screen_content"] = json!({
            "type": "input_panel", "size": ["100%", "100%"], "focus_enabled": focus_enabled,
            "button_mappings": [
                {
                    "from_button_id": "button.menu_select",
                    "to_button_id": "button.backdrop",
                    "mapping_type": "pressed"
                },
                {
                    "from_button_id": "button.menu_cancel",
                    "to_button_id": "button.menu_exit",
                    "mapping_type": "focused"
                }
            ],
            "controls": [{"menu": menu}]
        });
    });
    let cursor = UiPoint::new(1.0, 1.0).unwrap();
    presentation.set_form_pointer(Some(cursor), false);
    let draw = |presentation: &mut UiPresentationRuntime, runtime: &UiRuntime| {
        pack_harness::drawn_texts(&pack_harness::render(
            presentation,
            runtime,
            [1280, 720],
            1.0,
        ))
    };
    let first_paint = draw(&mut presentation, &runtime);
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap().clone();
    let point = frame.to_virtual(cursor);
    assert_eq!(
        hit_test(&frame.hits, point).unwrap().pressed.as_deref(),
        Some("button.backdrop")
    );
    assert_eq!(
        frame
            .hits
            .iter()
            .any(|hit| hit.takes_focus() && hit.contains(point)),
        focus_enabled
    );
    assert_eq!(first_paint, ["First highlighted", "Rest"]);
    let step = |runtime: &mut UiRuntime, now, typed| {
        drive(
            runtime,
            &frame,
            EngineInput {
                cursor: Some(cursor),
                keys: &[],
                pointer: PointerButtons::default(),
                touch: false,
                pointer_edges: Vec::new(),
                wheel: Vec::new(),
                typed,
                press_shortcuts: Vec::new(),
                menu_cancel: None,
                now,
                animator: None,
            },
        );
    };
    for now in [0.0, 0.1] {
        step(&mut runtime, now, Vec::new());
        assert_eq!(
            draw(&mut presentation, &runtime),
            ["First highlighted", "Rest"]
        );
    }
    step(&mut runtime, 0.2, vec![(KeyboardKey::Escape, None, false)]);
    assert!(runtime.server_forms().active().is_none());
}

#[test]
fn action_menu_highlight_survives_a_non_focusable_dismiss_button() {
    check_dismiss_backdrop_highlight(false, false);
}

#[test]
fn action_menu_highlight_survives_a_focusable_dismiss_button() {
    check_dismiss_backdrop_highlight(true, false);
    check_dismiss_backdrop_highlight(true, true);
}

fn check_dismiss_backdrop_highlight(focus_enabled: bool, confirm: bool) {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let mut presentation = restyled_highlight_presentation(|pack| {
        pack["focus_button"]["button_mappings"] = json!([{
            "from_button_id": "button.menu_ok",
            "to_button_id": "button.form_button_click",
            "mapping_type": "focused"
        }]);
        let menu = pack["main_screen_content"].take();
        pack["main_screen_content"] = json!({
            "type": "panel", "size": ["100%", "100%"],
            "controls": [
                {"dismiss": {
                    "type": "button", "size": ["100%", "100%"], "focus_enabled": focus_enabled,
                    "default_focus_precedence": 2,
                    "button_mappings": [{
                        "from_button_id": "button.menu_select",
                        "to_button_id": "button.menu_exit",
                        "mapping_type": "pressed"
                    }]
                }},
                {"menu": menu}
            ]
        });
        if focus_enabled && confirm {
            pack["main_screen_content"]["controls"][0]["dismiss"]["collection_index"] = json!(2);
        }
    });
    let cursor = UiPoint::new(1.0, 1.0).unwrap();
    presentation.set_form_pointer(Some(cursor), false);
    let draw = |presentation: &mut UiPresentationRuntime, runtime: &UiRuntime| {
        pack_harness::drawn_texts(&pack_harness::render(
            presentation,
            runtime,
            [1280, 720],
            1.0,
        ))
    };
    let first_paint = draw(&mut presentation, &runtime);
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap().clone();
    let backdrop = hit_test(&frame.hits, frame.to_virtual(cursor)).unwrap();
    assert_eq!(backdrop.kind, HitKind::Button);
    assert_eq!(backdrop.takes_focus(), focus_enabled);
    assert_eq!(
        backdrop.collection_index,
        (focus_enabled && confirm).then_some(2)
    );
    assert_eq!(backdrop.pressed.as_deref(), Some("button.menu_exit"));
    assert_eq!(first_paint, ["First highlighted", "Rest"]);

    let (edges, keys) = if confirm {
        (vec![], vec![(KeyboardKey::Enter, None, false)])
    } else {
        (vec![true, false], vec![])
    };
    for (now, pointer_edges, typed) in [(0.0, vec![], vec![]), (0.1, edges, keys)] {
        drive(
            &mut runtime,
            &frame,
            EngineInput {
                cursor: Some(cursor),
                keys: &[],
                pointer: PointerButtons::default(),
                touch: false,
                pointer_edges,
                wheel: Vec::new(),
                typed,
                press_shortcuts: Vec::new(),
                menu_cancel: None,
                now,
                animator: None,
            },
        );
        if now == 0.0 {
            assert_eq!(
                draw(&mut presentation, &runtime),
                ["First highlighted", "Rest"]
            );
        }
    }
    let expected = if confirm {
        assert!(runtime.server_forms().handoff_pending());
        assert_eq!(runtime.server_forms().active().unwrap().identity, identity);
        protocol::modal_form_submit_response(
            identity.form_id,
            protocol::ModalFormResponseSelection::ButtonIndex(0),
        )
    } else {
        assert!(runtime.server_forms().active().is_none());
        protocol::modal_form_cancel_response(identity.form_id)
    };
    let mut sent = Vec::new();
    super::super::super::flush_form_response(
        &mut runtime,
        |_| false,
        |packet| {
            sent.push(packet);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(sent, [expected]);
}

#[test]
fn action_menu_highlight_survives_a_focusable_button_backdrop() {
    let mut player = player_state::PlayerState::new(1);
    let runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let mut presentation = restyled_highlight_presentation(|pack| {
        let menu = pack["main_screen_content"].take();
        pack["main_screen_content"] = json!({
            "type": "button", "size": ["100%", "100%"], "focus_enabled": true,
            "button_mappings": [
                {
                    "from_button_id": "button.menu_select",
                    "to_button_id": "button.backdrop",
                    "mapping_type": "pressed"
                }
            ],
            "controls": [{"menu": menu}]
        });
    });
    let cursor = UiPoint::new(1.0, 1.0).unwrap();
    presentation.set_form_pointer(Some(cursor), false);
    let nodes = pack_harness::render(&mut presentation, &runtime, [1280, 720], 1.0);
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap();
    let backdrop = hit_test(&frame.hits, frame.to_virtual(cursor)).unwrap();
    assert!(backdrop.takes_focus());
    assert_eq!(backdrop.pressed.as_deref(), Some("button.backdrop"));
    assert_eq!(
        pack_harness::drawn_texts(&nodes),
        ["First highlighted", "Rest"]
    );
}

#[test]
fn enter_over_a_small_cancel_panel_does_not_submit_the_default() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let mut presentation = restyled_highlight_presentation(|pack| {
        pack["focus_button"]["button_mappings"] = json!([{
            "from_button_id": "button.menu_ok",
            "to_button_id": "button.form_button_click",
            "mapping_type": "focused"
        }]);
        let second =
            &mut pack["main_screen_content"]["controls"][1]["second@server_form.focus_button"];
        second["type"] = json!("input_panel");
        second["controls"] = json!([{"label": {"type": "label", "text": "Cancel"}}]);
        second["button_mappings"] = json!([{
            "from_button_id": "button.menu_select",
            "to_button_id": "button.menu_exit",
            "mapping_type": "pressed"
        }]);
    });
    let draw = |presentation: &mut UiPresentationRuntime, runtime: &UiRuntime| {
        pack_harness::drawn_texts(&pack_harness::render(
            presentation,
            runtime,
            [1280, 720],
            1.0,
        ))
    };
    assert_eq!(
        draw(&mut presentation, &runtime),
        ["First highlighted", "Cancel"]
    );
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap().clone();
    let second = frame.hits.iter().find(|hit| hit.name == "second").unwrap();
    assert!(second.takes_focus());
    let cursor = UiPoint::new(
        frame.origin[0] + (second.rect.x + second.rect.w / 2.0) as f32 * frame.scale,
        frame.origin[1] + (second.rect.y + second.rect.h / 2.0) as f32 * frame.scale,
    )
    .unwrap();
    assert_eq!(
        hit_test(&frame.hits, frame.to_virtual(cursor))
            .unwrap()
            .pressed
            .as_deref(),
        Some("button.menu_exit")
    );
    drive(
        &mut runtime,
        &frame,
        EngineInput {
            cursor: Some(cursor),
            keys: &[],
            pointer: PointerButtons::default(),
            touch: false,
            pointer_edges: vec![],
            wheel: Vec::new(),
            typed: vec![(KeyboardKey::Enter, None, false)],
            press_shortcuts: Vec::new(),
            menu_cancel: None,
            now: 0.0,
            animator: None,
        },
    );
    assert!(!runtime.server_forms().handoff_pending());
    assert_eq!(runtime.server_forms().active().unwrap().identity, identity);
    assert_eq!(
        runtime.server_forms().engine().view.focused.as_ref(),
        Some(&second.key)
    );
}

#[test]
fn action_menu_mouse_only_button_keeps_hover_and_click() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let mut presentation = restyled_highlight_presentation(|pack| {
        pack["focus_button"]["button_mappings"] = json!([{
            "from_button_id": "button.menu_ok",
            "to_button_id": "button.form_button_click",
            "mapping_type": "focused"
        }]);
        let second =
            &mut pack["main_screen_content"]["controls"][1]["second@server_form.focus_button"];
        second["focus_enabled"] = json!(false);
        second["button_mappings"] = json!([{
            "from_button_id": "button.menu_select",
            "to_button_id": "button.form_button_click",
            "mapping_type": "pressed"
        }]);
    });
    let draw = |presentation: &mut UiPresentationRuntime, runtime: &UiRuntime| {
        pack_harness::drawn_texts(&pack_harness::render(
            presentation,
            runtime,
            [1280, 720],
            1.0,
        ))
    };
    assert_eq!(
        draw(&mut presentation, &runtime),
        ["First highlighted", "Rest"]
    );
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap().clone();
    let first = frame.hits.iter().find(|hit| hit.name == "first").unwrap();
    let second = frame.hits.iter().find(|hit| hit.name == "second").unwrap();
    assert!(second.enabled && !second.takes_focus());
    let cursor = UiPoint::new(
        frame.origin[0] + (second.rect.x + second.rect.w / 2.0) as f32 * frame.scale,
        frame.origin[1] + (second.rect.y + second.rect.h / 2.0) as f32 * frame.scale,
    )
    .unwrap();
    let step = |runtime: &mut UiRuntime, cursor, pointer_edges, typed, now| {
        drive(
            runtime,
            &frame,
            EngineInput {
                cursor,
                keys: &[],
                pointer: PointerButtons::default(),
                touch: false,
                pointer_edges,
                wheel: Vec::new(),
                typed,
                press_shortcuts: Vec::new(),
                menu_cancel: None,
                now,
                animator: None,
            },
        );
    };
    presentation.set_form_pointer(Some(cursor), false);
    assert_eq!(
        draw(&mut presentation, &runtime),
        ["Rest", "Second highlighted"]
    );
    step(
        &mut runtime,
        Some(cursor),
        vec![],
        [
            KeyboardKey::Enter,
            KeyboardKey::NumpadEnter,
            KeyboardKey::Space,
        ]
        .into_iter()
        .map(|key| (key, None, false))
        .collect(),
        0.0,
    );
    assert!(
        !runtime.server_forms().handoff_pending(),
        "Enter submitted the unhighlighted Buy button"
    );
    assert_eq!(
        draw(&mut presentation, &runtime),
        ["Rest", "Second highlighted"]
    );
    assert_eq!(
        runtime.server_forms().engine().view.focused.as_deref(),
        Some(first.key.as_str())
    );
    step(&mut runtime, None, vec![], vec![], 0.1);
    assert_eq!(
        draw(&mut presentation, &runtime),
        ["First highlighted", "Rest"]
    );
    step(&mut runtime, Some(cursor), vec![true, false], vec![], 0.2);
    let mut sent = Vec::new();
    super::super::super::flush_form_response(
        &mut runtime,
        |_| false,
        |packet| {
            sent.push(packet);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(
        sent,
        [protocol::modal_form_submit_response(
            identity.form_id,
            protocol::ModalFormResponseSelection::ButtonIndex(1),
        )]
    );
}

#[test]
fn idle_touch_action_menu_does_not_highlight_after_input_dispatch() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    runtime.set_input_mode(semantic_input::InputMode::Touch);
    let mut presentation = highlight_presentation();
    let draw = |presentation: &mut UiPresentationRuntime, runtime: &UiRuntime| {
        pack_harness::drawn_texts(&pack_harness::render(
            presentation,
            runtime,
            [1280, 720],
            1.0,
        ))
    };
    assert_eq!(draw(&mut presentation, &runtime), ["Rest", "Rest"]);
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap().clone();
    for now in [0.0, 0.1] {
        drive(
            &mut runtime,
            &frame,
            EngineInput {
                cursor: None,
                keys: &[],
                pointer: PointerButtons::default(),
                touch: false,
                pointer_edges: Vec::new(),
                wheel: Vec::new(),
                typed: Vec::new(),
                press_shortcuts: Vec::new(),
                menu_cancel: None,
                now,
                animator: None,
            },
        );
        assert_eq!(draw(&mut presentation, &runtime), ["Rest", "Rest"]);
        assert!(runtime.server_forms().engine().view.focused.is_none());
    }
}

#[test]
fn action_menu_clipped_default_cannot_submit_until_visible() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let mut presentation = restyled_highlight_presentation(|pack| {
        let mut menu = pack["main_screen_content"].take();
        menu["offset"] = json!("@server_form.entrance");
        menu["controls"][1]["second@server_form.focus_button"]["focus_enabled"] = json!(false);
        pack["main_screen_content"] = json!({
            "type": "panel", "size": [200, 60], "clips_children": true,
            "controls": [{"menu": menu}]
        });
        pack["entrance"] = json!({
            "anim_type": "offset", "from": [-300, 0], "to": [0, 0], "duration": 1
        });
        pack["focus_button"]["button_mappings"] = json!([{
            "from_button_id": "button.menu_ok",
            "to_button_id": "button.form_button_click",
            "mapping_type": "focused"
        }]);
    });
    let cursor = UiPoint::new(1.0, 1.0).unwrap();
    presentation.set_form_pointer(Some(cursor), false);
    let identity = runtime.server_forms().active().unwrap().identity;
    for (now, visible) in [(0.0, false), (1.1, true)] {
        presentation.set_menu_seconds(now);
        let nodes = pack_harness::render(&mut presentation, &runtime, [1280, 720], 1.0);
        let frame = presentation.form_engine_frame(identity).unwrap();
        let first = frame.hits.iter().find(|hit| hit.name == "first").unwrap();
        assert_eq!(first.rect.x + first.rect.w > first.clip.x, visible);
        assert_eq!(
            pack_harness::drawn_texts(&nodes).contains(&"First highlighted".to_owned()),
            visible
        );
        drive(
            &mut runtime,
            frame,
            EngineInput {
                cursor: Some(cursor),
                keys: &[],
                pointer: PointerButtons::default(),
                touch: false,
                pointer_edges: Vec::new(),
                wheel: Vec::new(),
                typed: vec![(KeyboardKey::Enter, None, false)],
                press_shortcuts: Vec::new(),
                menu_cancel: None,
                now,
                animator: presentation.form_animator(),
            },
        );
        let mut sent = Vec::new();
        super::super::super::flush_form_response(
            &mut runtime,
            |_| false,
            |packet| {
                sent.push(packet);
                Ok(())
            },
        )
        .unwrap();
        if visible {
            assert_eq!(
                sent,
                [protocol::modal_form_submit_response(
                    identity.form_id,
                    protocol::ModalFormResponseSelection::ButtonIndex(0),
                )]
            );
        } else {
            assert!(sent.is_empty(), "Enter submitted the fully clipped button");
            assert!(runtime.server_forms().active().is_some());
        }
    }
}

#[test]
fn action_menu_replaces_a_clipped_default_with_a_visible_button() {
    let mut player = player_state::PlayerState::new(1);
    let runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let identity = runtime.server_forms().active().unwrap().identity;
    let mut presentation = highlight_presentation();
    pack_harness::render(&mut presentation, &runtime, [1280, 720], 1.0);
    let frame = presentation.form_engine_frame(identity).unwrap();
    let mut hits = frame.hits.to_vec();
    let mut view = ViewState::default();
    initial_menu_view(&mut view, &hits, frame.report.viewport, None, 0.0);
    let first = hits.iter_mut().find(|hit| hit.name == "first").unwrap();
    assert_eq!(view.focused.as_ref(), Some(&first.key));
    first.rect.x = first.clip.x - first.rect.w;
    view.hovered = None;
    let [width, height] = frame.report.viewport;
    assert!(engine_focus::follow_hover(
        &mut view,
        &hits,
        Rect::new(0.0, 0.0, width, height),
        true,
        true,
    ));
    let second = hits.iter().find(|hit| hit.name == "second").unwrap();
    assert_eq!(view.focused.as_ref(), Some(&second.key));
    assert_eq!(view.hovered.as_ref(), Some(&second.key));
    assert!(view.focus_memory.held.is_none());
}

#[test]
fn action_menu_clears_mouse_highlight_when_touch_taps_blank_space() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let mut presentation = highlight_presentation();
    let cursor = UiPoint::new(1.0, 1.0).unwrap();
    presentation.set_form_pointer(Some(cursor), false);
    let draw = |presentation: &mut UiPresentationRuntime, runtime: &UiRuntime| {
        pack_harness::drawn_texts(&pack_harness::render(
            presentation,
            runtime,
            [1280, 720],
            1.0,
        ))
    };
    let identity = runtime.server_forms().active().unwrap().identity;
    assert_eq!(
        draw(&mut presentation, &runtime),
        ["First highlighted", "Rest"]
    );
    let frame = presentation.form_engine_frame(identity).unwrap().clone();
    assert!(hit_test(&frame.hits, frame.to_virtual(cursor)).is_none());
    let step = |runtime: &mut UiRuntime, now, touch, pointer_edges| {
        drive(
            runtime,
            &frame,
            EngineInput {
                cursor: Some(cursor),
                keys: &[],
                pointer: PointerButtons::default(),
                touch,
                pointer_edges,
                wheel: Vec::new(),
                typed: Vec::new(),
                press_shortcuts: Vec::new(),
                menu_cancel: None,
                now,
                animator: None,
            },
        )
    };
    step(&mut runtime, 0.0, false, vec![]);
    assert!(runtime.server_forms().engine().view.focused.is_some());
    runtime.set_input_mode(semantic_input::InputMode::Touch);
    assert!(step(&mut runtime, 0.1, true, vec![true, false]));
    assert_eq!(draw(&mut presentation, &runtime), ["Rest", "Rest"]);
    assert!(runtime.server_forms().engine().view.focused.is_none());
    assert_eq!(runtime.server_forms().active().unwrap().identity, identity);
    runtime.set_input_mode(semantic_input::InputMode::KeyboardMouse);
    assert!(step(&mut runtime, 0.2, false, vec![]));
    assert_eq!(
        draw(&mut presentation, &runtime),
        ["First highlighted", "Rest"]
    );
}

#[test]
fn action_menu_highlight_uses_animated_hit_positions_on_first_paint() {
    let mut player = player_state::PlayerState::new(1);
    let runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let identity = runtime.server_forms().active().unwrap().identity;
    let presentation = |animated| {
        restyled_highlight_presentation(|pack| {
            let menu = &mut pack["main_screen_content"];
            menu["anchor_from"] = json!("top_left");
            menu["anchor_to"] = json!("top_left");
            menu["use_anchored_offset"] = json!(true);
            menu["property_bag"] = json!({
                "#anchored_offset_value_x": 0.5, "#anchored_offset_value_y": 0.5
            });
            if animated {
                menu["offset"] = json!("@server_form.entrance");
                pack["entrance"] = json!({
                    "anim_type": "offset", "from": [20, "50%"], "to": ["50%", "50%"], "duration": 1
                });
            }
        })
    };
    let paint = |presentation: &mut UiPresentationRuntime| {
        pack_harness::render(presentation, &runtime, [1280, 720], 1.0)
    };
    let second_center = |animated| {
        let mut presentation = presentation(animated);
        paint(&mut presentation);
        let frame = presentation.form_engine_frame(identity).unwrap();
        let second = frame.hits.iter().find(|hit| hit.name == "second").unwrap();
        UiPoint::new(
            frame.origin[0] + (second.rect.x + second.rect.w / 2.0) as f32 * frame.scale,
            frame.origin[1] + (second.rect.y + second.rect.h / 2.0) as f32 * frame.scale,
        )
        .unwrap()
    };
    let layout_cursor = second_center(false);
    let painted_cursor = second_center(true);
    assert_ne!(layout_cursor, painted_cursor);
    for (cursor, expected) in [
        (layout_cursor, ["First highlighted", "Rest"]),
        (painted_cursor, ["Rest", "Second highlighted"]),
    ] {
        let mut presentation = presentation(true);
        presentation.set_form_pointer(Some(cursor), false);
        assert_eq!(
            pack_harness::drawn_texts(&paint(&mut presentation)),
            expected
        );
    }
}

#[test]
fn action_menu_recovers_focus_after_the_default_button_is_destroyed() {
    for confirm_immediately in [false, true] {
        let mut player = player_state::PlayerState::new(1);
        let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
        let mut presentation = restyled_highlight_presentation(|pack| {
            pack["main_screen_content"]["controls"][0]["first@server_form.focus_button"]["offset"] =
                json!("@server_form.remove_first");
            pack["remove_first"] = json!({
                "anim_type": "offset", "from": [0, 0], "to": [20, 0], "duration": 1,
                "destroy_at_end": "first"
            });
            pack["focus_button"]["button_mappings"] = json!([{
                "from_button_id": "button.menu_ok",
                "to_button_id": "button.form_button_click",
                "mapping_type": "focused"
            }]);
        });
        let cursor = UiPoint::new(1.0, 1.0).unwrap();
        presentation.set_form_pointer(Some(cursor), false);
        let identity = runtime.server_forms().active().unwrap().identity;
        let paint = |presentation: &mut UiPresentationRuntime, runtime: &UiRuntime, now| {
            presentation.set_menu_seconds(now);
            pack_harness::drawn_texts(&pack_harness::render(
                presentation,
                runtime,
                [1280, 720],
                1.0,
            ))
        };
        let step = |runtime: &mut UiRuntime,
                    presentation: &UiPresentationRuntime,
                    frame: &EngineFrame,
                    now,
                    key: Option<KeyboardKey>| {
            drive(
                runtime,
                frame,
                EngineInput {
                    cursor: Some(cursor),
                    keys: &[],
                    pointer: PointerButtons::default(),
                    touch: false,
                    pointer_edges: Vec::new(),
                    wheel: Vec::new(),
                    typed: key.into_iter().map(|key| (key, None, false)).collect(),
                    press_shortcuts: Vec::new(),
                    menu_cancel: None,
                    now,
                    animator: presentation.form_animator(),
                },
            )
        };

        assert!(
            paint(&mut presentation, &runtime, 0.0)
                .iter()
                .any(|text| text == "First highlighted")
        );
        let before = presentation.form_engine_frame(identity).unwrap().clone();
        let first = before.hits.iter().find(|hit| hit.name == "first").unwrap();
        let second = before.hits.iter().find(|hit| hit.name == "second").unwrap();
        assert!(step(&mut runtime, &presentation, &before, 0.0, None));
        assert_eq!(
            runtime.server_forms().engine().view.focused.as_ref(),
            Some(&first.key)
        );

        paint(&mut presentation, &runtime, 1.1);
        let after = presentation.form_engine_frame(identity).unwrap();
        assert!(after.hits.iter().all(|hit| hit.key != first.key));
        assert!(after.hits.iter().any(|hit| hit.key == second.key));
        if !confirm_immediately {
            let changed = step(&mut runtime, &presentation, after, 1.1, None);
            assert!(
                paint(&mut presentation, &runtime, 1.2)
                    .iter()
                    .any(|text| text == "Second highlighted")
            );
            assert!(changed);
        }
        step(
            &mut runtime,
            &presentation,
            &before,
            1.2,
            Some(KeyboardKey::Enter),
        );
        let mut sent = Vec::new();
        super::super::super::flush_form_response(
            &mut runtime,
            |_| false,
            |packet| {
                sent.push(packet);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            sent,
            [protocol::modal_form_submit_response(
                identity.form_id,
                protocol::ModalFormResponseSelection::ButtonIndex(1),
            )]
        );
    }
}

#[test]
fn action_menu_highlight_is_drawn_on_the_first_paint() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let mut presentation = highlight_presentation();
    presentation.set_form_pointer(Some(UiPoint::new(1.0, 1.0).unwrap()), false);
    let draw = |presentation: &mut UiPresentationRuntime, runtime: &UiRuntime| {
        pack_harness::drawn_texts(&pack_harness::render(
            presentation,
            runtime,
            [1280, 720],
            1.0,
        ))
    };
    assert_eq!(
        draw(&mut presentation, &runtime),
        ["First highlighted", "Rest"]
    );
    runtime.set_input_mode(semantic_input::InputMode::GamePad);
    assert_eq!(
        draw(&mut presentation, &runtime),
        ["First highlighted", "Rest"]
    );
    runtime.set_input_mode(semantic_input::InputMode::Touch);
    assert_eq!(draw(&mut presentation, &runtime), ["Rest", "Rest"]);
}

#[test]
fn action_menu_highlight_does_not_hold_default_when_opened_under_pointer() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let mut presentation = highlight_presentation();
    pack_harness::render(&mut presentation, &runtime, [1280, 720], 1.0);
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap().clone();
    let second = frame.hits.iter().find(|hit| hit.name == "second").unwrap();
    let cursor = UiPoint::new(
        frame.origin[0] + (second.rect.x + second.rect.w / 2.0) as f32 * frame.scale,
        frame.origin[1] + (second.rect.y + second.rect.h / 2.0) as f32 * frame.scale,
    )
    .unwrap();
    let mut presentation = highlight_presentation();
    presentation.set_form_pointer(Some(cursor), false);
    let nodes = pack_harness::render(&mut presentation, &runtime, [1280, 720], 1.0);
    assert_eq!(
        pack_harness::drawn_texts(&nodes),
        ["Rest", "Second highlighted"]
    );
    assert!(drive(
        &mut runtime,
        &frame,
        EngineInput {
            press_shortcuts: Vec::new(),
            touch: false,
            cursor: Some(cursor),
            keys: &[],
            pointer: PointerButtons::default(),
            pointer_edges: Vec::new(),
            wheel: Vec::new(),
            typed: Vec::new(),
            menu_cancel: None,
            now: 0.0,
            animator: None,
        },
    ));
    assert_eq!(
        runtime.server_forms().engine().view.focused.as_deref(),
        Some(second.key.as_str())
    );
    let nodes = pack_harness::render(&mut presentation, &runtime, [1280, 720], 1.0);
    assert_eq!(
        pack_harness::drawn_texts(&nodes),
        ["Rest", "Second highlighted"]
    );
}

/// Arrow keys move the hover look away from a resting pointer, and it stays with keyboard focus
/// until the pointer moves, so a mouse left over a button cannot pull it back every frame.
#[test]
fn keyboard_focus_keeps_hover_until_the_pointer_moves() {
    // The vanilla button templates enable focus; the minimal test pack does not.
    let Some(mut presentation) = pack_harness::engine_presentation() else {
        eprintln!(
            "skipping keyboard_focus_keeps_hover_until_the_pointer_moves: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let mut player_runtime = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player_runtime, "Shop", &["Buy", "Sell"]);
    presentation
        .build(
            &player_runtime,
            &runtime,
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap().clone();
    let button = |index| {
        frame
            .hits
            .iter()
            .find(|hit| hit.collection_index == Some(index))
            .unwrap()
            .clone()
    };
    let (first, second) = (button(0), button(1));
    let cursor_at = |offset: f64| {
        UiPoint::new(
            frame.origin[0] + (first.rect.x + offset) as f32 * frame.scale,
            frame.origin[1] + (first.rect.y + 2.0) as f32 * frame.scale,
        )
        .unwrap()
    };
    let mut step = |cursor: UiPoint, typed: Vec<(KeyboardKey, Option<String>, bool)>, now| {
        drive(
            &mut runtime,
            &frame,
            EngineInput {
                press_shortcuts: Vec::new(),
                touch: false,
                cursor: Some(cursor),
                keys: &[],
                pointer: PointerButtons::default(),
                pointer_edges: Vec::new(),
                wheel: Vec::new(),
                typed,
                menu_cancel: None,
                now,
                animator: None,
            },
        );
        let view = &runtime.server_forms().engine().view;
        (view.hovered.clone(), view.focused.clone())
    };
    let (first_key, second_key) = (Some(first.key.clone()), Some(second.key.clone()));
    assert_eq!(
        step(UiPoint::new(1.0, 1.0).unwrap(), Vec::new(), 0.0),
        (first_key.clone(), first_key.clone()),
        "the default button is highlighted when the pointer starts outside the menu"
    );
    assert_eq!(
        step(cursor_at(2.0), Vec::new(), 0.01),
        (first_key.clone(), first_key.clone()),
        "the pointer hovers and focuses the button under it"
    );
    let arrow = vec![(KeyboardKey::ArrowDown, None, false)];
    assert_eq!(
        step(cursor_at(2.0), arrow, 0.1).1,
        second_key,
        "the arrow key moves focus to the next button"
    );
    assert_eq!(
        step(cursor_at(2.0), Vec::new(), 0.2).0,
        second_key,
        "a resting pointer leaves hover with keyboard focus"
    );
    assert_eq!(
        step(cursor_at(8.0), Vec::new(), 0.3).0,
        first_key,
        "moving the pointer takes hover back"
    );
    assert_eq!(
        step(cursor_at(8.0), Vec::new(), 0.4).1,
        first_key,
        "focus follows the pointer onto a control"
    );
    let outside = UiPoint::new(1.0, 1.0).unwrap();
    assert!(
        !frame
            .hits
            .iter()
            .any(|hit| hit.contains(frame.to_virtual(outside)))
    );
    assert_eq!(
        step(outside, Vec::new(), 0.5).0,
        first_key,
        "leaving the controls keeps the last one the pointer was over"
    );
}

/// Hovering a disabled button preserves focus and keyboard activation on the enabled button.
#[test]
fn hovering_a_disabled_button_preserves_keyboard_activation() {
    let mut player = player_state::PlayerState::new(1);
    let runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let mut presentation = mini_engine_presentation();
    presentation.set_server_ui_pack(&ServerUiPack {
        ui_layers: vec![vec![(
            "ui/server_form.json".into(),
            br#"{
            "namespace": "server_form",
            "main_screen_content": {
                "type": "stack_panel", "size": [200, 60],
                "controls": [
                    {"active@server_form.focus_button": {"collection_index": 0}},
                    {"disabled@server_form.focus_button": {"collection_index": 1, "enabled": false}}
                ]
            },
            "focus_button": {
                "type": "button", "size": [200, 30], "focus_enabled": true,
                "button_mappings": [{
                    "from_button_id": "button.menu_ok",
                    "to_button_id": "button.form_button_click",
                    "mapping_type": "focused"
                }]
            }
        }"#
            .to_vec(),
        )]],
        ..Default::default()
    });
    presentation
        .build(
            &player,
            &runtime,
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap();
    let active = frame.hits.iter().find(|hit| hit.name == "active").unwrap();
    let disabled = frame
        .hits
        .iter()
        .find(|hit| hit.name == "disabled")
        .unwrap();
    assert!(active.takes_focus());
    assert!(!disabled.enabled);
    assert!(disabled.focus.as_ref().unwrap().enabled);
    let cursor_at = |hit: &HitRegion| {
        UiPoint::new(
            frame.origin[0] + (hit.rect.x + 1.0) as f32 * frame.scale,
            frame.origin[1] + (hit.rect.y + 1.0) as f32 * frame.scale,
        )
        .unwrap()
    };
    let step = |engine: &mut FormEngineState, cursor, typed| {
        dispatch(
            engine,
            frame,
            EngineInput {
                cursor,
                keys: &[],
                pointer: PointerButtons::default(),
                touch: false,
                pointer_edges: Vec::new(),
                wheel: Vec::new(),
                typed,
                press_shortcuts: Vec::new(),
                menu_cancel: None,
                now: 0.0,
                animator: None,
            },
        )
    };
    for key in [KeyboardKey::Enter, KeyboardKey::Space] {
        let mut engine = FormEngineState::default();
        step(&mut engine, Some(cursor_at(active)), Vec::new());
        assert_eq!(engine.view.focused.as_deref(), Some(active.key.as_str()));
        step(&mut engine, Some(cursor_at(disabled)), Vec::new());
        assert_eq!(engine.view.hovered.as_deref(), Some(disabled.key.as_str()));
        assert_eq!(engine.view.focused.as_deref(), Some(active.key.as_str()));
        let dispatched = step(&mut engine, None, vec![(key, None, false)]);
        assert!(
            dispatched.events.iter().any(|event| matches!(event,
                ScreenEvent::Button(button) if button.key == active.key
                    && button.id == "button.form_button_click" && activates(button, None)
            )),
            "{key:?}: {:?}",
            dispatched.events
        );
    }
}

/// A resting pointer only takes hover back after travelling past the slop on either axis, or
/// when it enters or leaves the window.
#[test]
fn the_pointer_counts_as_moved_only_past_the_slop_or_across_the_window_edge() {
    let rested = Some([10.0, 20.0]);
    assert!(!pointer_moved(rested, rested));
    let within = POINTER_MOVE_SLOP * 0.5;
    assert!(!pointer_moved(rested, Some([10.0 + within, 20.0 - within])));
    let past = POINTER_MOVE_SLOP * 2.0;
    assert!(pointer_moved(rested, Some([10.0 + past, 20.0])));
    assert!(pointer_moved(rested, Some([10.0, 20.0 - past])));
    assert!(!pointer_moved(None, None));
    assert!(pointer_moved(None, rested));
    assert!(pointer_moved(rested, None));
}

#[test]
fn custom_form_highlights_the_first_toggle_before_and_after_idle_input() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = crate::ui_runtime::presentation::forms::compatibility_tests::replay(
        &mut player,
        r#"{"type":"custom_form","content":[{"type":"toggle","text":"Fog"},{"type":"toggle","text":"Crosshairs"}]}"#,
        false,
    );
    let mut presentation = restyled_highlight_presentation(|pack| {
        let toggle = &mut pack["focus_button"];
        toggle["type"] = json!("toggle");
        toggle["toggle_name"] = json!("custom_toggle");
        toggle["toggle_collection_name"] = json!("custom_form");
        toggle["unchecked_control"] = toggle["default_control"].take();
        toggle["unchecked_hover_control"] = toggle["hover_control"].take();
    });
    let draw = |presentation: &mut UiPresentationRuntime, runtime: &UiRuntime| {
        pack_harness::drawn_texts(&pack_harness::render(
            presentation,
            runtime,
            [960, 540],
            1.0,
        ))
    };
    for mode in [
        semantic_input::InputMode::GamePad,
        semantic_input::InputMode::KeyboardMouse,
    ] {
        runtime.set_input_mode(semantic_input::InputMode::Touch);
        assert_eq!(draw(&mut presentation, &runtime), ["Rest", "Rest"]);
        runtime.set_input_mode(mode);
        assert_eq!(
            draw(&mut presentation, &runtime),
            ["First highlighted", "Rest"]
        );
    }
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap();
    idle_tests::step(&mut runtime, frame, None, 0.1);
    assert_eq!(
        draw(&mut presentation, &runtime),
        ["First highlighted", "Rest"]
    );
    assert_eq!(
        runtime.server_forms().engine().values,
        [FormValue::Toggle(false), FormValue::Toggle(false)]
    );
}
