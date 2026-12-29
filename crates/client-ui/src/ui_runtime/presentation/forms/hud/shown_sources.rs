//! A rendered label or image must still identify what it shows after binding and painting.
use super::*;

#[test]
fn a_view_can_format_a_factory_message_from_an_intermediate_property() {
    let mut fixture = Fixture::with_message(
        json!({"type":"label","text":"#text","localize":false,
        "property_bag":{"#message":"$actionbar_text"},"bindings":[
            {"binding_type":"view","source_property_name":"('Status ' + #message)",
                "target_property_name":"#text"}
        ]}),
        json!([]),
    );
    fixture.hud().set_actionbar("Ready".into(), 1, 100);
    let shown = fixture.draw(100);
    assert!(fixture.presentation.screens.hud.hud.nodes().iter().any(
        |node| matches!(&node.draw, json_ui::Draw::Text { text, .. } if text == "Status Ready")
    ));
    assert_eq!(shown.actionbar.as_deref(), Some("Ready"));
}

#[test]
fn only_the_last_binding_to_write_the_label_supplies_its_text() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"heading":{"type":"label","text":"#text","localize":false,"bindings":[
            {"binding_name":"#hud_title_text_string","binding_name_override":"#text"},
            {"binding_name":"#tip_text","binding_name_override":"#text"}
        ]}}]),
    );
    // Equal strings must still be attributed to the binding that won.
    fixture.hud().set_title("Arena".into(), 1, 100);
    fixture.hud().set_tip("Arena".into(), 2, 100);
    let shown = fixture.draw(100);
    assert_eq!(shown.title, None);
    assert_eq!(shown.tip.as_deref(), Some("Arena"));
}

#[test]
fn nested_factories_and_grids_keep_the_source_of_an_alias_but_not_a_literal() {
    for mut message in [
        json!({"type":"panel","property_bag":{"#collection_length":1},
            "factory":{"name":"nested","control_name":"@hud.nested_caption"}}),
        json!({"type":"panel","property_bag":{"#collection_length":["message"]},
            "factory":{"name":"nested","control_ids":{"message":"@hud.nested_caption"},
                "factory_variables":["$caption"]}}),
        json!({"type":"grid","size":[120,20],"grid_dimensions":[1,1],
            "grid_item_template":"hud.nested_caption"}),
    ] {
        for (caption, expected) in [("$actionbar_text", Some("Ready")), ("Ready", None)] {
            message["$caption"] = json!(caption);
            let mut fixture = Fixture::with_message(message.clone(), json!([]));
            fixture.hud().set_actionbar("Ready".into(), 1, 100);
            let shown = fixture.draw(100);
            assert!(fixture.presentation.screens.hud.hud.nodes().iter().any(
                |node| matches!(&node.draw, json_ui::Draw::Text { text, .. } if text == "Ready")
            ));
            assert_eq!(shown.actionbar.as_deref(), expected);
        }
    }
}

#[test]
fn a_boss_name_forwarded_by_a_panel_keeps_its_row() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([
            {"stack":{"type":"panel","collection_name":"boss_bars","controls":[
                {"feed":{"type":"panel","collection_index":1,"bindings":[
                    {"binding_type":"collection","binding_collection_name":"boss_bars",
                        "binding_name":"#bossName","binding_name_override":"#words"}]}}
            ]}},
            {"reader":{"type":"label","text":"#text","localize":false,"bindings":[
                {"binding_type":"view","source_control_name":"feed",
                    "source_property_name":"#words","target_property_name":"#text"}]}}
        ]),
    );
    show_bosses(&mut fixture);
    fixture.draw(100);
    let bars = fixture.bars().unwrap();
    assert_eq!(bars.len(), 1);
    assert_eq!(bars[0].target_entity_id, 2);
}

#[test]
fn transparent_locked_labels_show_neither_server_text_nor_boss_names() {
    let mut fixture = Fixture::with_message(
        json!({"type":"label","text":"$actionbar_text","enabled":false,"locked_alpha":0}),
        json!([{"boss":{"type":"label","text":"#bossName","enabled":false,"locked_alpha":0,
            "bindings":[{"binding_type":"collection","binding_collection_name":"boss_bars",
                "binding_name":"#bossName"}]}}]),
    );
    show_bosses(&mut fixture);
    fixture.hud().set_actionbar("Ready".into(), 1, 100);
    assert_eq!(fixture.draw(100).actionbar, None);
    assert!(fixture.bars().unwrap().is_empty());
}

#[test]
fn a_label_outside_the_factory_reads_the_message_from_its_panel() {
    let mut fixture = Fixture::with_message(
        json!({"type":"panel","property_bag":{"#message":"$actionbar_text"}}),
        json!([{"outside":{"type":"label","text":"#text","localize":false,"bindings":[
            {"binding_type":"view","source_control_name":"hud_actionbar_text",
             "source_property_name":"('Status ' + #message)","target_property_name":"#text"}
        ]}}]),
    );
    for (seq, text) in [(1, "Ready"), (2, "Done")] {
        fixture.hud().set_actionbar(text.into(), seq, 100);
        let shown = fixture.draw(100);
        let expected = format!("Status {text}");
        assert!(fixture.presentation.screens.hud.hud.nodes().iter().any(
            |node| matches!(&node.draw, json_ui::Draw::Text { text, .. } if text == &expected)
        ));
        assert_eq!(shown.actionbar.as_deref(), Some(text));
    }
}

#[test]
fn only_painted_boss_rows_survive_transparent_tints() {
    for animated in [false, true] {
        let mut fixture = Fixture::with(
            json!([]),
            json!([{"stack":{"type":"panel","collection_name":"boss_bars","controls":[
                {"solid":{"type":"image","size":[20,8],"collection_index":0,"color":[1,1,1,0]}},
                {"clear":{"type":"image","size":[20,8],"collection_index":1,"texture":"textures/ui/white",
                    "color":[1,1,1,if animated {1} else {0}],
                    "anims":if animated {json!(["@hud.clear_tint"])} else {json!([])}}},
                {"visible":{"type":"image","size":[20,8],"collection_index":2,"texture":"textures/ui/white",
                    "color":[1,1,1,if animated {0} else {1}],
                    "anims":if animated {json!(["@hud.opaque_tint"])} else {json!([])}}}
            ]}}]),
        );
        show_bosses(&mut fixture);
        fixture.draw(100);
        let draws = fixture.presentation.screens.hud.hud.nodes();
        assert!(
            draws
                .iter()
                .any(|node| matches!(&node.draw, json_ui::Draw::Solid {color} if color[3] == 0))
        );
        assert_eq!(draws.iter().filter(|node| matches!(&node.draw, json_ui::Draw::Sprite {texture, ..} if texture == "textures/ui/white")).count(), 2);
        let bars = fixture.bars().unwrap();
        assert_eq!(bars.len(), 1, "animated={animated}");
        assert_eq!(bars[0].target_entity_id, 3);
    }
}

#[test]
fn removing_the_first_boss_preserves_the_other_painted_rows_until_rebuild() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"stack":{"type":"panel","collection_name":"boss_bars","controls":[
            {"first":{"type":"label","collection_index":0,"text":"A"}},
            {"second":{"type":"label","collection_index":1,"text":"B"}},
            {"third":{"type":"label","collection_index":2,"text":"C"}}
        ]}}]),
    );
    show_bosses(&mut fixture);
    fixture.draw(100);
    fixture
        .runtime
        .session
        .boss_bars
        .retain_actors(|id| id != 1);
    let bars = fixture.bars().unwrap();
    assert_eq!(
        bars.iter()
            .map(|bar| bar.target_entity_id)
            .collect::<Vec<_>>(),
        [2, 3]
    );
}

#[test]
fn a_new_title_can_format_to_the_same_visible_label() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"heading":{"type":"label","text":"#text","localize":false,"bindings":[
            {"binding_name":"#hud_title_text_string"},
            {"binding_type":"view","source_property_name":"#formatted","target_property_name":"#text"},
            {"binding_type":"view","source_property_name":"((#hud_title_text_string - 'red.') - 'blue.')",
                "target_property_name":"#formatted"}
        ]}}]),
    );
    for (seq, raw) in [(1, "red.Score"), (2, "blue.Score")] {
        let now = 100 * seq;
        fixture.hud().set_title(raw.into(), seq, now);
        let shown = fixture.draw(now);
        assert!(
            fixture.presentation.screens.hud.hud.nodes().iter().any(
                |node| matches!(&node.draw, json_ui::Draw::Text { text, .. } if text == "Score")
            )
        );
        assert_eq!(shown.title.as_deref(), Some(raw));
    }
}

#[test]
fn repeated_fade_samples_share_one_source_scan_on_a_label_heavy_hud() {
    let controls = (0..500)
        .map(|i| {
            json!({(format!("caption{i}")):{
                "type":"label","text":"Status","localize":false
            }})
        })
        .collect();
    let mut fixture = Fixture::with(json!(["@hud.stay"]), Value::Array(controls));
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    assert!(fixture.draw(100).actionbar.is_some());
    assert!(
        fixture
            .presentation
            .screens
            .hud
            .hud
            .nodes()
            .iter()
            .filter(
                |node| matches!(&node.draw, json_ui::Draw::Text { text, .. } if text == "Status")
            )
            .count()
            >= 501
    );
    for now in (1_120..1_580).step_by(20) {
        assert!(fixture.tick(now).actionbar.is_some());
    }
    assert_eq!(fixture.tick(1_700).actionbar, None);
    assert_eq!(fixture.presentation.hud.hud_cache.shown.source_scans, 1);
}

#[test]
fn an_external_timer_can_remove_a_standalone_boss_label_before_repaint() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"custom_panel":{"type":"panel","controls":[
            {"heading":{"type":"label","text":"#bossName","bindings":[
                {"binding_type":"collection","binding_collection_name":"boss_bars",
                    "binding_name":"#bossName"}]}},
            {"timer":{"type":"label","text":"time","anims":["@hud.dismiss_panel"]}}
        ]}}]),
    );
    show_bosses(&mut fixture);
    fixture.draw(100);
    for (now, expected) in [(100, 1), (200, 1), (800, 0)] {
        fixture.tick(now);
        assert_eq!(fixture.bars().unwrap().len(), expected);
    }
}

#[test]
fn a_finished_boss_animation_needs_no_more_preview_allocations() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"heading":{"type":"label","text":"#bossName","anims":["@hud.fade"],
            "bindings":[{"binding_type":"collection","binding_collection_name":"boss_bars",
                "binding_name":"#bossName"}]}}]),
    );
    show_bosses(&mut fixture);
    let count = |fixture: &mut Fixture| fixture.bars().unwrap().len();
    fixture.draw(100);
    assert_eq!(count(&mut fixture), 1);
    fixture.draw(900);
    assert!(
        fixture
            .presentation
            .screens
            .hud
            .hud
            .nodes()
            .iter()
            .any(|node| node.name == "heading" && node.anim.is_some())
    );
    assert_eq!(count(&mut fixture), 0);
    let (_, allocations) = test_alloc::count(|| {
        for _ in 0..8 {
            assert_eq!(count(&mut fixture), 0);
        }
    });
    assert_eq!(allocations, 0);
}

#[test]
fn a_variables_block_keeps_the_actionbar_through_an_alias_chain() {
    let mut fixture = Fixture::with_message(
        json!({"type":"label","$aa":"$bb","$bb":"$actionbar_text",
            "variables":[{"requires":true,"$caption":"$aa"}],
            "text":"$caption","localize":false}),
        json!([]),
    );
    fixture.hud().set_actionbar("Ready".into(), 1, 100);
    assert_eq!(fixture.draw(100).actionbar.as_deref(), Some("Ready"));
}

#[test]
fn a_literal_boss_label_uses_its_standalone_visibility_binding() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"badge":{"type":"label","text":"Battle","localize":false,"bindings":[
            {"binding_type":"collection","binding_collection_name":"boss_bars",
                "binding_name":"#bar_visible","binding_name_override":"#visible"}
        ]}}]),
    );
    show_bosses(&mut fixture);
    fixture.draw(100);
    let bars = fixture.bars().unwrap();
    assert_eq!(bars.len(), 1);
    assert_eq!(bars[0].target_entity_id, 1);
}

#[test]
fn a_rebind_can_switch_the_source_of_an_unchanged_label() {
    // The level triggers a rebind. Write it to the same target so the title
    // overwrites it before layout, leaving no changed level property behind.
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"heading":{"type":"label","text":"#text","localize":false,"bindings":[
            {"binding_name":"#level_number","binding_name_override":"#text"},
            {"binding_name":"#hud_title_text_string","binding_name_override":"#text"},
            {"binding_name":"#tip_text","binding_name_override":"#text","binding_condition":"once"}
        ]}}]),
    );
    fixture.hud().set_title("Arena".into(), 1, 100);
    fixture.hud().set_tip("Arena".into(), 2, 100);
    let first = fixture.draw(100);
    assert_eq!(first.title, None);
    assert_eq!(first.tip.as_deref(), Some("Arena"));
    let screen = &fixture.presentation.screens.hud.hud;
    let generation = screen.binding_generation();
    let nodes = Arc::downgrade(screen.shared_nodes().unwrap());
    let passes = screen.passes;
    fixture.hud().set_experience(12, 0.3);
    let second = fixture.draw(116);
    let screen = &fixture.presentation.screens.hud.hud;
    assert_ne!(screen.binding_generation(), generation);
    assert_eq!(screen.passes, passes);
    assert!(nodes.ptr_eq(&Arc::downgrade(screen.shared_nodes().unwrap())));
    assert_eq!(second.title.as_deref(), Some("Arena"));
    assert_eq!(second.tip, None);
}

#[test]
fn display_time_advances_when_a_minimized_window_skips_ui_preparation() {
    let mut fixture = Fixture::new(json!(["@hud.stay"]));
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    fixture.hud().set_title("Arena".into(), 2, 100);
    // No layout yet, so the default timers apply.
    assert_eq!(
        fixture
            .presentation
            .shown_texts(&fixture.player, &fixture.runtime, 5_100),
        ShownTexts::default()
    );

    let mut fixture = Fixture::new(json!(["@hud.stay"]));
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    assert!(fixture.draw(100).actionbar.is_some());
    let shown = fixture
        .presentation
        .shown_texts(&fixture.player, &fixture.runtime, 1_700);
    assert_eq!(shown.actionbar, None);
    assert_eq!(fixture.runtime.hud().presentation_millis(), 100);
}

#[test]
fn a_reused_boss_id_cannot_read_the_previous_sessions_layout() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"badge":{"type":"label","text":"#bossName","bindings":[
            {"binding_type":"collection","binding_collection_name":"boss_bars","binding_name":"#bossName"}
        ]}}]),
    );
    show_bosses(&mut fixture);
    fixture.draw(100);
    assert_eq!(fixture.bars().unwrap().len(), 1);

    fixture.runtime.begin_session(2);
    fixture.presentation.startup_mut().release(2);
    fixture.player = player_state::PlayerState::new(2);
    fixture
        .player
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    show_bosses(&mut fixture);
    fixture.hud().set_actionbar("Entering".into(), 1, 200);
    assert!(fixture.bars().unwrap().is_empty());

    // Stop between model refresh and paint, as on a layout error. The old
    // draw list still exists but no control has drawn the new session's text.
    refresh_without_paint(&mut fixture);
    assert!(fixture.bars().unwrap().is_empty());
    assert_eq!(fixture.tick(200).actionbar.as_deref(), Some("Entering"));
    assert_eq!(fixture.draw(216).actionbar.as_deref(), Some("Entering"));
    assert_eq!(fixture.bars().unwrap().len(), 1);

    // Losing a later paint must not revive the pre-layout timer fallback.
    fixture.hud().set_tip("Omitted".into(), 2, 220);
    refresh_without_paint(&mut fixture);
    assert!(fixture.bars().unwrap().is_empty());
    assert_eq!(fixture.tick(220), ShownTexts::default());
}

fn refresh_without_paint(fixture: &mut Fixture) {
    let presentation = &mut fixture.presentation;
    presentation.hud.hud_cache.refresh(
        &fixture.player,
        &fixture.runtime,
        &presentation.hud.hud_frame,
        &presentation.time.clock,
        None,
        (0, 0, false),
        presentation.screens.chat.settings.options(),
        false,
        false,
        presentation.engine.as_ref().unwrap().catalog(),
    );
}
