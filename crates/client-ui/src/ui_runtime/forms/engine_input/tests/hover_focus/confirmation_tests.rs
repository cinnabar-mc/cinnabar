use super::*;

fn confirm_mapping() -> Value {
    json!({
        "from_button_id": "button.menu_ok",
        "to_button_id": "button.form_button_click",
        "mapping_type": "focused",
        "consume_event": false
    })
}

fn respond(
    runtime: &mut UiRuntime,
    frame: &EngineFrame,
    cursor: UiPoint,
    pointer_edges: Vec<bool>,
    key: Option<KeyboardKey>,
    now: f64,
) -> Vec<protocol::Packet> {
    drive(
        runtime,
        frame,
        EngineInput {
            cursor: Some(cursor),
            keys: &[],
            pointer: PointerButtons::default(),
            touch: false,
            pointer_edges,
            wheel: Vec::new(),
            typed: key.into_iter().map(|key| (key, None, false)).collect(),
            press_shortcuts: Vec::new(),
            menu_cancel: None,
            now,
            animator: None,
        },
    );
    let mut sent = Vec::new();
    crate::ui_runtime::flush_form_response(
        runtime,
        |_| false,
        |packet| {
            sent.push(packet);
            Ok(())
        },
    )
    .unwrap();
    sent
}

fn backdrop_presentation(size: [&str; 2], dismiss: &str) -> UiPresentationRuntime {
    restyled_highlight_presentation(|pack| {
        pack["focus_button"]["button_mappings"] = json!([confirm_mapping()]);
        let menu = pack["main_screen_content"].take();
        pack["main_screen_content"] = json!({
            "type": "panel", "size": ["100%", "100%"],
            "controls": [
                {"dismiss": {
                    "type": "button", "size": size, "focus_enabled": true,
                    "default_focus_precedence": 2,
                    "button_mappings": [
                        {"from_button_id": "button.menu_select", "to_button_id": dismiss,
                            "mapping_type": "pressed"},
                        {"from_button_id": "button.menu_ok", "to_button_id": dismiss,
                            "mapping_type": "focused"}
                    ]
                }},
                {"menu": menu}
            ]
        });
    })
}

#[test]
fn action_menu_inset_backdrop_leaves_the_default_highlighted_and_can_dismiss() {
    check_inset_backdrop(["90%", "90%"], 128.0, "button.menu_exit");
}

#[test]
fn action_menu_inset_backdrop_can_use_a_different_dismiss_action() {
    check_inset_backdrop(["90%", "90%"], 128.0, "popup_dialog.escape");
    check_inset_backdrop(["90%", "90%"], 128.0, "button.exit_student");
}

#[test]
fn action_menu_inset_backdrop_can_be_narrower_than_the_choices() {
    check_inset_backdrop(["10%", "90%"], 640.0, "button.menu_exit");
}

fn check_inset_backdrop(size: [&str; 2], cursor_x: f32, dismiss: &str) {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let identity = runtime.server_forms().active().unwrap().identity;
    let cursor = UiPoint::new(cursor_x, 72.0).unwrap();
    let mut presentation = backdrop_presentation(size, dismiss);
    presentation.set_form_pointer(Some(cursor));
    let nodes = pack_harness::render(&mut presentation, &runtime, [1280, 720], 1.0);
    let frame = presentation.form_engine_frame(identity).unwrap();
    let backdrop = hit_test(&frame.hits, frame.to_virtual(cursor)).unwrap();
    assert_eq!(backdrop.name, "dismiss");
    assert!(backdrop.takes_focus());
    assert!(backdrop.rect.w < backdrop.clip.w);
    if size[0] == "10%" {
        let first = frame.hits.iter().find(|hit| hit.name == "first").unwrap();
        assert!(backdrop.rect.w < first.rect.w);
    }
    assert_eq!(
        pack_harness::drawn_texts(&nodes),
        ["First highlighted", "Rest"]
    );
    assert!(respond(&mut runtime, frame, cursor, vec![], None, 0.0).is_empty());
    let frame = frame.clone();
    let nodes = pack_harness::render(&mut presentation, &runtime, [1280, 720], 1.0);
    assert_eq!(
        pack_harness::drawn_texts(&nodes),
        ["First highlighted", "Rest"]
    );
    assert_eq!(
        respond(&mut runtime, &frame, cursor, vec![true, false], None, 0.1),
        [protocol::modal_form_cancel_response(identity.form_id)]
    );
}

#[test]
fn action_menu_confirmation_does_not_reach_the_hovered_dismiss_backdrop() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let identity = runtime.server_forms().active().unwrap().identity;
    let cursor = UiPoint::new(1.0, 1.0).unwrap();
    let mut presentation = backdrop_presentation(["100%", "100%"], "button.menu_exit");
    presentation.set_form_pointer(Some(cursor));
    let nodes = pack_harness::render(&mut presentation, &runtime, [1280, 720], 1.0);
    let frame = presentation.form_engine_frame(identity).unwrap();
    assert_eq!(
        hit_test(&frame.hits, frame.to_virtual(cursor))
            .unwrap()
            .name,
        "dismiss"
    );
    assert_eq!(
        pack_harness::drawn_texts(&nodes),
        ["First highlighted", "Rest"]
    );
    assert_eq!(
        respond(
            &mut runtime,
            frame,
            cursor,
            vec![],
            Some(KeyboardKey::Enter),
            0.0
        ),
        [protocol::modal_form_submit_response(
            identity.form_id,
            protocol::ModalFormResponseSelection::ButtonIndex(0),
        )]
    );
}

#[test]
fn action_menu_focused_select_requires_both_edges_over_the_button() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let identity = runtime.server_forms().active().unwrap().identity;
    let outside = UiPoint::new(1.0, 1.0).unwrap();
    let mut presentation = restyled_highlight_presentation(|pack| {
        let mut mapping = confirm_mapping();
        mapping["from_button_id"] = json!("button.menu_select");
        pack["focus_button"]["button_mappings"] = json!([mapping]);
    });
    presentation.set_form_pointer(Some(outside));
    let nodes = pack_harness::render(&mut presentation, &runtime, [1280, 720], 1.0);
    let frame = presentation.form_engine_frame(identity).unwrap();
    assert!(hit_test(&frame.hits, frame.to_virtual(outside)).is_none());
    assert_eq!(
        pack_harness::drawn_texts(&nodes),
        ["First highlighted", "Rest"]
    );
    let first = frame.hits.iter().find(|hit| hit.name == "first").unwrap();
    let inside = UiPoint::new(
        frame.origin[0] + (first.rect.x + first.rect.w / 2.0) as f32 * frame.scale,
        frame.origin[1] + (first.rect.y + first.rect.h / 2.0) as f32 * frame.scale,
    )
    .unwrap();
    for (now, cursor, edges) in [
        (0.0, outside, vec![true, false]),
        (0.1, inside, vec![true]),
        (0.2, outside, vec![false]),
        (0.3, outside, vec![true]),
        (0.4, inside, vec![false]),
    ] {
        assert!(respond(&mut runtime, frame, cursor, edges, None, now).is_empty());
        assert_eq!(runtime.server_forms().active().unwrap().identity, identity);
        assert!(!runtime.server_forms().handoff_pending());
    }
    assert_eq!(
        respond(&mut runtime, frame, inside, vec![true, false], None, 0.5),
        [protocol::modal_form_submit_response(
            identity.form_id,
            protocol::ModalFormResponseSelection::ButtonIndex(0),
        )]
    );
}

#[test]
fn action_menu_animated_clip_outside_the_viewport_cannot_confirm() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy", "Sell"]);
    let identity = runtime.server_forms().active().unwrap().identity;
    let cursor = UiPoint::new(1.0, 1.0).unwrap();
    let mut presentation = restyled_highlight_presentation(|pack| {
        let menu = &mut pack["main_screen_content"];
        menu["clips_children"] = json!(true);
        menu["anchor_from"] = json!("top_left");
        menu["anchor_to"] = json!("top_left");
        menu["use_anchored_offset"] = json!(true);
        menu["property_bag"] = json!({
            "#anchored_offset_value_x": 0.5, "#anchored_offset_value_y": 0.5
        });
        menu["offset"] = json!("@server_form.entrance");
        pack["entrance"] = json!({
            "anim_type": "offset", "from": [2000, "50%"], "to": ["50%", "50%"], "duration": 1
        });
        pack["focus_button"]["button_mappings"] = json!([confirm_mapping()]);
    });
    for (now, visible) in [(0.0, false), (1.1, true)] {
        presentation.set_menu_seconds(now);
        presentation.set_form_pointer(Some(cursor));
        let nodes = pack_harness::render(&mut presentation, &runtime, [1280, 720], 1.0);
        let frame = presentation.form_engine_frame(identity).unwrap();
        let first = frame.hits.iter().find(|hit| hit.name == "first").unwrap();
        let center = [
            first.rect.x + first.rect.w / 2.0,
            first.rect.y + first.rect.h / 2.0,
        ];
        let viewport_right = frame.to_virtual(UiPoint::new(1280.0, 0.0).unwrap())[0];
        assert!(
            first.contains(center),
            "the button and its clip must move together: {:?}, {:?}",
            first.rect,
            first.clip
        );
        assert_eq!(first.clip.x < viewport_right, visible);
        let sent = respond(
            &mut runtime,
            frame,
            cursor,
            vec![],
            Some(KeyboardKey::Enter),
            now,
        );
        if visible {
            assert_eq!(
                pack_harness::drawn_texts(&nodes),
                ["First highlighted", "Rest"]
            );
            assert_eq!(
                sent,
                [protocol::modal_form_submit_response(
                    identity.form_id,
                    protocol::ModalFormResponseSelection::ButtonIndex(0),
                )]
            );
        } else {
            assert!(
                sent.is_empty(),
                "Enter submitted a choice beyond the viewport"
            );
            assert!(!runtime.server_forms().handoff_pending());
        }
    }
}
