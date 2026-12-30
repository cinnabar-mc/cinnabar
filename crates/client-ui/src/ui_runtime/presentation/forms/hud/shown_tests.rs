//! The server texts other readers see, against HUDs that keep, fade or drop their labels.

use std::sync::Arc;

use serde_json::{Value, json};
use ui::ShownTexts;

use crate::{
    test_support::mini_engine_presentation,
    ui_runtime::{
        UiRuntime,
        presentation::{ServerUiPack, UiPresentationRuntime},
    },
};

#[path = "shown_sources.rs"]
mod sources;

struct Fixture {
    player: player_state::PlayerState,
    runtime: UiRuntime,
    presentation: UiPresentationRuntime,
}

/// A label drawing the controller's global `text`.
fn label(text: &str) -> Value {
    json!({"type":"label","text":text,"localize":false,"bindings":[{"binding_name":text}]})
}

/// A panel holding what the controller creates through `factory`.
fn created(factory: &str, ids: Value) -> Value {
    json!({"type":"stack_panel","size":["100%","100%c"],
        "factory":{"name":factory,"control_ids":ids}})
}

impl Fixture {
    /// A survival player under a HUD whose action bar label runs `anims`, with labels bound to the
    /// tip and the latest title outside the controller's own controls.
    fn new(anims: Value) -> Self {
        Self::with(
            anims,
            json!([{"tip_label":label("#tip_text")},
                {"title_label":label("#hud_title_text_string")}]),
        )
    }

    /// The same HUD with `controls` in place of those two labels.
    fn with(anims: Value, controls: Value) -> Self {
        Self::with_message(
            json!({"type":"label","text":"$actionbar_text","localize":false,"anims":anims}),
            controls,
        )
    }

    fn with_message(message: Value, controls: Value) -> Self {
        Self::scene(message, controls, false)
    }

    fn scene(message: Value, controls: Value, topmost: bool) -> Self {
        let hud = json!({"namespace":"hud",
        "stay":{"anim_type":"wait","duration":1.0,"next":"@hud.fade"},
        "fade":{"anim_type":"alpha","from":1,"to":0,"duration":0.5},
        "stay_removed":{"anim_type":"wait","duration":1.0,"next":"@hud.fade_removed"},
        "fade_removed":{"anim_type":"alpha","from":1,"to":0,"duration":0.5,
            "destroy_at_end":"hud_actionbar_text"},
        "dismiss_panel":{"anim_type":"wait","duration":0.5,"destroy_at_end":"custom_panel"},
        "dismiss_boss":{"anim_type":"wait","duration":0.5,"destroy_at_end":"boss_row"},
        "clear_tint":{"anim_type":"color","from":[1,1,1,0],"to":[1,1,1,0],"duration":1},
        "opaque_tint":{"anim_type":"color","from":[1,1,1,1],"to":[1,1,1,1],"duration":1},
        "message":message,
        "nested_caption":{"type":"label","text":"$caption","localize":false},
        "titles":{"type":"panel","controls":[
            {"title":{"type":"label","text":"$title_text","localize":false}},
            {"subtitle":{"type":"label","text":"$subtitle_text","localize":false,"anims":["@hud.stay"]}}
        ]},
        "caption":label("#hud_title_text_string"),
        "popup":label("#item_text"),
        "jukebox":label("#jukebox_text"),
        "hud_screen":{"type":"screen","render_only_when_topmost":topmost,"controls":[
            {"actionbars":created("hud_actionbar_text_factory",
                json!({"hud_actionbar_text":"@hud.message"}))},
            {"items":created("item_text_factory",
                json!({"item_text":"@hud.popup","jukebox_text":"@hud.jukebox"}))},
            {"pack":{"type":"panel","controls":controls}}
        ]}});
        let mut presentation = mini_engine_presentation();
        presentation.set_server_ui_pack(&ServerUiPack {
            ui_layers: vec![vec![
                (
                    "ui/_ui_defs.json".into(),
                    br#"{"ui_defs":["ui/hud_screen.json"]}"#.to_vec(),
                ),
                ("ui/hud_screen.json".into(), hud.to_string().into_bytes()),
            ]],
            ..Default::default()
        });
        presentation.startup_mut().release(1);
        let mut player = player_state::PlayerState::new(1);
        player
            .facts
            .publish_player_game_mode(protocol::PlayerGameMode::Survival);
        Self {
            player,
            runtime: UiRuntime::new(1),
            presentation,
        }
    }

    fn hud(&mut self) -> &mut ui::HudStore {
        &mut self.runtime.session.hud
    }

    fn bars(&mut self) -> Option<&[ui::BossBarView]> {
        self.presentation.shown_boss_bars(
            &self.player,
            &self.runtime,
            self.runtime.hud().presentation_millis(),
        )
    }

    /// Ticks the UI to `now` and draws it, returning what readers see.
    fn draw(&mut self, now: u64) -> ShownTexts {
        self.paint(now);
        self.tick(now)
    }

    /// Ticks the UI to `now` and draws it without a reader.
    fn paint(&mut self, now: u64) {
        self.hud().expire(now);
        self.presentation
            .build(
                &self.player,
                &self.runtime,
                now,
                [1280, 720],
                ui::DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
    }

    /// Lets a mod hide the title element, or show it again.
    fn hide_title(&mut self, hidden: bool) {
        use ui::mod_hud::{HiddenElements, VanillaElement};
        let elements = hidden.then_some(VanillaElement::Title);
        self.presentation
            .mod_ui_mut()
            .set_hidden_hud_elements(HiddenElements::from_elements(elements));
    }

    /// Whether the last layout draws `words`.
    fn draws(&self, words: &str) -> bool {
        self.presentation
            .screens
            .hud
            .hud
            .nodes()
            .iter()
            .any(|node| matches!(&node.draw, json_ui::Draw::Text { text, .. } if text == words))
    }

    /// Ticks the UI to `now` without drawing it.
    fn tick(&mut self, now: u64) -> ShownTexts {
        self.hud().expire(now);
        self.presentation
            .shown_texts(&self.player, &self.runtime, now)
    }
}

#[test]
fn texts_a_pack_keeps_stay_shown_past_their_timers_until_cleared() {
    let mut fixture = Fixture::new(json!([]));
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    fixture.hud().set_tip("Players".into(), 2, 100);
    fixture.hud().set_title("Arena".into(), 3, 100);
    let expected = ShownTexts {
        title: Some("Arena".into()),
        actionbar: Some("Status".into()),
        tip: Some("Players".into()),
        ..Default::default()
    };
    assert_eq!(fixture.tick(100), expected, "before the first paint");
    for now in [100, 30_000, 60_000] {
        assert_eq!(fixture.draw(now), expected, "{now}");
    }
    assert!(fixture.runtime.hud().actionbar().is_none());

    fixture.hud().set_actionbar("Next".into(), 4, 60_000);
    assert_eq!(
        fixture.tick(60_000).actionbar.as_deref(),
        Some("Status"),
        "still on the HUD until the next paint"
    );
    assert_eq!(fixture.draw(60_000).actionbar.as_deref(), Some("Next"));
    fixture.hud().clear_titles();
    let cleared = fixture.draw(60_016);
    assert!(cleared.actionbar.is_none() && cleared.tip.is_none());
    assert_eq!(
        cleared.title.as_deref(),
        Some("Arena"),
        "the pack's own label still draws the latest title"
    );
}

#[test]
fn a_text_sent_again_never_drops_the_painted_row() {
    let mut fixture = Fixture::with(
        json!(["@hud.stay"]),
        json!([
            {"title_label":label("#hud_title_text_string")},
            {"subtitle_label":label("#hud_subtitle_text_string")},
            {"tip_label":label("#tip_text")},
            {"item_label":label("#item_text")},
            {"record_label":label("#jukebox_text")}
        ]),
    );
    let send = |fixture: &mut Fixture, text: &str, id: u64, now: u64| {
        let hud = fixture.hud();
        hud.set_subtitle(text.into(), id, now);
        hud.set_title(text.into(), id + 1, now);
        hud.set_actionbar(text.into(), id + 2, now);
        hud.set_tip(text.into(), id + 3, now);
        hud.set_popup(text.into(), id + 4, now);
        hud.set_jukebox_popup(text.into(), id + 5, now);
    };
    send(&mut fixture, "First", 1, 100);
    let mut painted = fixture.draw(100);
    let rows = [
        &painted.title,
        &painted.subtitle,
        &painted.actionbar,
        &painted.tip,
        &painted.popup,
        &painted.jukebox_popup,
    ];
    assert!(rows.iter().all(|row| row.is_some()), "{painted:?}");
    for (index, text) in ["First", "Second", "Second"].into_iter().enumerate() {
        let now = 200 + 100 * index as u64;
        // Mods read between the arrival of a text and the paint that draws it.
        send(&mut fixture, text, 10 * (index as u64 + 1), now);
        assert_eq!(fixture.tick(now), painted, "{now}");
        let next = fixture.draw(now);
        assert_eq!(next.title.as_deref(), Some(text));
        assert_eq!(next.actionbar.as_deref(), Some(text));
        assert_eq!(next == painted, index != 1, "{now}");
        painted = next;
    }
}

#[test]
fn a_replaced_text_still_ends_with_its_own_fade() {
    let mut fixture = Fixture::new(json!(["@hud.stay"]));
    fixture.hud().set_actionbar("First".into(), 1, 100);
    assert!(fixture.draw(100).actionbar.is_some());
    fixture.hud().set_actionbar("Second".into(), 2, 1_500);
    assert_eq!(fixture.tick(1_500).actionbar.as_deref(), Some("First"));
    assert_eq!(fixture.tick(1_700).actionbar, None);
    assert_eq!(fixture.draw(1_700).actionbar.as_deref(), Some("Second"));
}

#[test]
fn a_faded_label_ends_its_text_before_the_default_timer() {
    for anims in ["@hud.stay", "@hud.stay_removed"] {
        let mut fixture = Fixture::new(json!([anims]));
        fixture.hud().set_actionbar("Status".into(), 1, 100);
        assert!(fixture.draw(100).actionbar.is_some());
        assert!(fixture.tick(1_500).actionbar.is_some(), "still fading");
        for shown in [fixture.tick(1_700), fixture.draw(1_700)] {
            assert_eq!(shown.actionbar, None, "{anims}");
        }
        assert!(fixture.runtime.hud().actionbar().is_some());
        fixture.hud().set_actionbar("Status".into(), 2, 1_800);
        assert!(fixture.draw(1_800).actionbar.is_some(), "a new request");
    }
}

#[test]
fn texts_the_hud_never_drew_last_for_their_timers() {
    let mut fixture = Fixture::new(json!([]));
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    fixture.hud().set_title("Arena".into(), 2, 100);
    let shown = fixture.tick(5_000);
    assert!(shown.actionbar.is_some() && shown.title.is_some());
    assert_eq!(fixture.tick(5_100), ShownTexts::default());
}

#[test]
fn popups_end_when_gameplay_hides_them() {
    let mut fixture = Fixture::new(json!([]));
    fixture.hud().set_popup("Popup".into(), 1, 100);
    fixture.hud().set_jukebox_popup("Record".into(), 2, 100);
    let shown = fixture.draw(100);
    assert_eq!(shown.popup.as_deref(), Some("\nPopup"));
    assert_eq!(shown.jukebox_popup.as_deref(), Some("Record\n"));

    fixture
        .runtime
        .observe_selected_item_identity_value(Some((1, 2, 0)), 150);
    let shown = fixture.tick(150);
    assert_eq!(shown.popup, None, "a new selection dismisses it");
    assert!(shown.jukebox_popup.is_some());

    fixture.hud().set_popup("Later".into(), 3, 200);
    assert_eq!(fixture.draw(200).popup.as_deref(), Some("\nLater"));
    fixture
        .player
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Spectator);
    let shown: [Option<Arc<str>>; 2] = {
        let shown = fixture.tick(200);
        [shown.popup, shown.jukebox_popup]
    };
    assert_eq!(shown, [None, None]);
}

#[test]
fn a_sidebar_heading_repeating_a_text_does_not_keep_it() {
    let mut fixture = Fixture::with(
        json!(["@hud.stay_removed"]),
        json!([{"heading":label("#objective_sidebar_name")}]),
    );
    fixture
        .runtime
        .session
        .scoreboards
        .apply(
            1,
            ui::ScoreboardEvent::DisplayObjective {
                display_slot: "sidebar".into(),
                objective_name: "objective".into(),
                display_name: "Arena".into(),
                criteria_name: "dummy".into(),
                sort_order: 1,
            },
        )
        .unwrap();
    let hud = fixture.hud();
    hud.set_subtitle("Arena".into(), 1, 100);
    hud.set_title("Arena".into(), 2, 100);
    hud.set_actionbar("Arena".into(), 3, 100);
    hud.set_tip("Arena".into(), 4, 100);
    assert_eq!(
        fixture.draw(100),
        ShownTexts {
            actionbar: Some("Arena".into()),
            ..Default::default()
        }
    );
    assert_eq!(
        fixture.draw(1_700),
        ShownTexts::default(),
        "its own label was removed"
    );
    for _ in 0..2 {
        assert_eq!(fixture.draw(30_000), ShownTexts::default());
    }
    let heading = |node: &json_ui::DrawNode| matches!(&node.draw, json_ui::Draw::Text { text, .. } if text == "Arena");
    let nodes = fixture.presentation.screens.hud.hud.nodes();
    assert!(nodes.iter().any(heading), "the heading still draws");
}

#[test]
fn a_label_that_gets_the_title_through_other_controls_keeps_it() {
    let feed = |scope: Value| {
        let mut view = json!({"binding_type":"view","source_control_name":"feed",
            "source_property_name":"(#words + '')","target_property_name":"#text"});
        view.as_object_mut()
            .unwrap()
            .extend(scope.as_object().unwrap().clone());
        json!([
            {"feed":{"type":"panel","size":[1,1],"bindings":[
                {"binding_name":"#hud_title_text_string","binding_name_override":"#words"}]}},
            {"reader":{"type":"label","text":"#text","localize":false,"bindings":[view]}}
        ])
    };
    for controls in [
        feed(json!({})),
        feed(json!({"resolve_sibling_scope":true})),
        json!([{"tips":created("hud_tip_text_factory", json!({"tip_text":"@hud.caption"}))}]),
    ] {
        let mut fixture = Fixture::with(json!([]), controls.clone());
        fixture.hud().set_tip("Players".into(), 1, 100);
        fixture.hud().set_title("Arena".into(), 2, 100);
        for now in [100, 30_000] {
            let shown = fixture.draw(now);
            assert_eq!(shown.title.as_deref(), Some("Arena"), "{now} {controls}");
        }
    }
}

#[test]
fn a_pack_without_message_labels_never_reports_replacements_between_paints() {
    let mut fixture = Fixture::with_message(json!({"type":"panel","size":[1,1]}), json!([]));
    fixture.hud().set_actionbar("First".into(), 1, 100);
    fixture.hud().set_title("Arena".into(), 2, 100);
    assert_eq!(fixture.draw(100), ShownTexts::default());
    fixture.hud().set_actionbar("Second".into(), 3, 110);
    fixture.hud().set_title("Round".into(), 4, 110);
    assert_eq!(fixture.tick(110), ShownTexts::default());
    assert_eq!(fixture.draw(120), ShownTexts::default());
}

#[test]
fn current_layout_hides_unpainted_triggers_and_early_title_fades() {
    let fading = |name: &str| {
        let mut control = label(name);
        control["anims"] = json!(["@hud.stay"]);
        control
    };
    let mut fixture = Fixture::with_message(
        json!({"type":"panel","size":[1,1]}),
        json!([{"heading":fading("#hud_title_text_string")},{"sub":fading("#hud_subtitle_text_string")}]),
    );
    fixture.hud().set_subtitle("Round".into(), 1, 100);
    fixture.hud().set_title("Arena".into(), 2, 100);
    fixture.hud().set_actionbar("Trigger".into(), 3, 100);
    assert!(fixture.tick(100).actionbar.is_some());
    let first = fixture.draw(100);
    assert_eq!(first.actionbar, None);
    assert!(first.title.is_some() && first.subtitle.is_some());
    assert_eq!(fixture.draw(1_700), ShownTexts::default());
    assert!(fixture.hud().title().is_some());
}

#[test]
fn non_fast_forwarding_fades_follow_the_first_paint_without_advancing_it() {
    let mut fixture = Fixture::with_message(
        json!({"type":"label","text":"$actionbar_text","localize":false,
            "disable_anim_fast_forward":true,"anims":["@hud.stay_removed"]}),
        json!([]),
    );
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    assert!(fixture.draw(2_000).actionbar.is_some());
    let uses = fixture.presentation.form_animator().unwrap().uses();
    assert!(fixture.tick(3_400).actionbar.is_some());
    assert!(fixture.tick(3_600).actionbar.is_none());
    assert_eq!(fixture.presentation.form_animator().unwrap().uses(), uses);
    assert!(fixture.draw(3_600).actionbar.is_none());
}

#[test]
fn a_shared_title_factory_tracks_each_variable_even_when_the_words_match() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"titles":created("hud_title_text_factory", json!({"hud_title_text":"@hud.titles"}))}]),
    );
    fixture.hud().set_subtitle("Arena".into(), 1, 100);
    fixture.hud().set_title("Arena".into(), 2, 100);
    let first = fixture.draw(100);
    assert_eq!(first.title.as_deref(), Some("Arena"));
    assert_eq!(first.subtitle.as_deref(), Some("Arena"));
    let after = fixture.tick(1_700);
    assert_eq!(after.title.as_deref(), Some("Arena"));
    assert_eq!(after.subtitle, None);
}

#[test]
fn a_caption_inside_the_factory_does_not_keep_a_faded_actionbar_alive() {
    let mut fixture = Fixture::with_message(
        json!({"type":"panel","controls":[
            {"caption":{"type":"label","text":"Status","localize":false}},
            {"message":{"type":"label","text":"$actionbar_text","localize":false,"anims":["@hud.stay"]}}
        ]}),
        json!([]),
    );
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    assert!(fixture.draw(100).actionbar.is_some());
    assert_eq!(fixture.tick(1_700).actionbar, None);
}

#[test]
fn retained_text_observations_allocate_nothing_on_settled_frames() {
    // A different panel's timer expires between reads without affecting either label.
    let mut fixture = Fixture::with(
        json!([]),
        json!([
            {"tip_label":label("#tip_text")},
            {"custom_panel":{"type":"panel","controls":[
                {"timer":{"type":"label","text":"time","anims":["@hud.dismiss_panel"]}}
            ]}}
        ]),
    );
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    fixture.hud().set_tip("Hello".into(), 2, 100);
    let expected = fixture.draw(100);
    assert!(expected.actionbar.is_some() && expected.tip.is_some());
    fixture.hud().expire(750);
    let (_, allocations) = test_alloc::count(|| {
        for _ in 0..8 {
            let shown = fixture
                .presentation
                .shown_texts(&fixture.player, &fixture.runtime, 750);
            assert_eq!(shown, expected);
        }
    });
    assert_eq!(allocations, 0);
}

#[test]
fn a_factory_alias_keeps_the_channel_until_a_local_value_shadows_it() {
    let mut fixture = Fixture::with_message(
        json!({"type":"panel","$caption":"$actionbar_text","controls":[
            {"message":{"type":"label","$words":"$caption","text":"$words",
                "localize":false,"anims":["@hud.stay"]}},
            {"static_label":{"type":"label","$caption":"Status","text":"$caption","localize":false}}
        ]}),
        json!([]),
    );
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    assert_eq!(fixture.draw(100).actionbar.as_deref(), Some("Status"));
    assert_eq!(fixture.tick(1_700).actionbar, None);
}

#[test]
fn a_formatted_title_still_reports_the_server_text() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"heading":{"type":"label","text":"#text","localize":false,"bindings":[
            {"binding_name":"#hud_title_text_string"},
            {"binding_type":"view","source_property_name":"('[' + #hud_title_text_string + ']')",
                "target_property_name":"#text"}
        ]}}]),
    );
    fixture.hud().set_title("Arena".into(), 1, 100);
    let shown = fixture.draw(100);
    assert!(
        fixture.presentation.screens.hud.hud.nodes().iter().any(
            |node| matches!(&node.draw, json_ui::Draw::Text { text, .. } if text == "[Arena]")
        )
    );
    assert_eq!(shown.title.as_deref(), Some("Arena"));
}

#[test]
fn death_and_panels_hide_both_texts_and_bars_without_dropping_the_text() {
    let mut fixture = Fixture::new(json!([]));
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    let visible = fixture.draw(100);
    assert_eq!(visible.actionbar.as_deref(), Some("Status"));
    let bars = |fixture: &mut Fixture| fixture.bars().is_some();

    fixture.presentation.hud_frame_mut().death_screen = true;
    assert_eq!(fixture.tick(110), ShownTexts::default());
    assert!(!bars(&mut fixture));
    fixture.presentation.hud_frame_mut().death_screen = false;
    assert_eq!(fixture.tick(120), visible);
    assert!(bars(&mut fixture));

    let panel = mod_ui::test_support::sample_panel();
    let ui = fixture.presentation.mod_ui_mut();
    ui.set_mod_panel(mod_ui::PanelUiOwner::Environment(0), Some(&panel))
        .unwrap();
    ui.set_mod_panel_open(true);
    assert_eq!(fixture.tick(130), ShownTexts::default());
    assert!(!bars(&mut fixture));
    fixture.presentation.mod_ui_mut().set_mod_panel_open(false);
    assert_eq!(fixture.tick(140), visible);
    assert!(bars(&mut fixture));
}

#[test]
fn hiding_the_hud_suppresses_retained_and_new_texts_until_restored() {
    use launcher::menu::settings_options::{SettingId, SettingsOptions};
    let mut fixture = Fixture::new(json!([]));
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    assert!(fixture.draw(100).actionbar.is_some());
    let mut settings = SettingsOptions::default();
    settings.set(SettingId::HideHud.index(), 1);
    fixture
        .presentation
        .set_chat_settings_snapshot((Arc::new(settings.clone()), None));
    fixture.hud().set_title("Arena".into(), 2, 150);
    assert!(fixture.bars().is_none());
    assert_eq!(fixture.tick(150), ShownTexts::default());
    assert_eq!(fixture.draw(160), ShownTexts::default());
    settings.set(SettingId::HideHud.index(), 0);
    fixture
        .presentation
        .set_chat_settings_snapshot((Arc::new(settings), None));
    let restored = fixture.draw(170);
    assert!(fixture.bars().is_some());
    assert_eq!(restored.actionbar.as_deref(), Some("Status"));
    assert_eq!(restored.title.as_deref(), Some("Arena"));
}

#[test]
fn a_factory_expression_keeps_the_actionbar_but_a_quoted_name_does_not() {
    let mut fixture = Fixture::with_message(
        json!({"type":"panel","controls":[
            {"message":{"type":"label","text":"('[' + $actionbar_text + ']')",
                "localize":false,"anims":["@hud.stay"]}},
            {"other":{"type":"label","text":"('literal ' + '$actionbar_text')","localize":false}}
        ]}),
        json!([]),
    );
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    assert_eq!(fixture.draw(100).actionbar.as_deref(), Some("Status"));
    assert!(
        fixture.presentation.screens.hud.hud.nodes().iter().any(
            |node| matches!(&node.draw, json_ui::Draw::Text { text, .. } if text == "[Status]")
        )
    );
    assert_eq!(fixture.tick(1_700).actionbar, None);
}

/// Controls that keep drawing the last title starting with `panel.` whatever title follows.
fn latched_title() -> Value {
    // The label is part of the title element, so mods can hide it.
    json!([
        {"title_data":{"type":"panel","size":[0,0],"bindings":[
            {"binding_name":"#hud_title_text_string"},
            {"binding_name":"#hud_title_text_string","binding_name_override":"#preserved",
                "binding_condition":"visibility_changed"},
            {"binding_type":"view","target_property_name":"#visible",
                "source_property_name":"(not(#hud_title_text_string = #preserved) and not((#hud_title_text_string - 'panel.') = #hud_title_text_string))"}
        ]}},
        {"hud_title_text":{"type":"label","text":"#text","localize":false,"bindings":[
            {"binding_type":"view","source_control_name":"title_data",
                "source_property_name":"#preserved","target_property_name":"#text"}
        ]}}
    ])
}

/// A HUD that latched `panel.Score` and drew it.
fn latched_score(controls: Value) -> Fixture {
    let mut fixture = Fixture::with(json!([]), controls);
    assert_eq!(fixture.draw(0).title, None);
    fixture.hud().set_title("panel.Score".into(), 1, 100);
    fixture.draw(100);
    assert_eq!(fixture.draw(116).title.as_deref(), Some("panel.Score"));
    fixture
}

#[test]
fn a_latched_title_does_not_publish_the_next_request() {
    let mut fixture = latched_score(latched_title());
    fixture.hud().set_title("other.Status".into(), 2, 200);
    assert_eq!(fixture.tick(200).title.as_deref(), Some("panel.Score"));
    for now in [200, 216, 60_000] {
        assert_eq!(fixture.draw(now).title.as_deref(), Some("panel.Score"));
        assert!(fixture.draws("panel.Score") && !fixture.draws("other.Status"));
    }
    let (_, allocations) = test_alloc::count(|| {
        let shown = fixture
            .presentation
            .shown_texts(&fixture.player, &fixture.runtime, 60_000);
        assert_eq!(shown.title.as_deref(), Some("panel.Score"));
    });
    assert_eq!(allocations, 0);

    fixture.hud().set_title("panel.Lives".into(), 3, 60_100);
    fixture.draw(60_100);
    assert_eq!(fixture.draw(60_116).title.as_deref(), Some("panel.Lives"));
    assert!(!fixture.draws("panel.Score"));
}

#[test]
fn a_latched_title_returns_with_the_hud_that_still_draws_it() {
    let mut fixture = latched_score(latched_title());
    fixture.hud().set_title("other.Status".into(), 2, 200);
    assert!(fixture.draw(200).title.is_some());
    for hide in [
        |fixture: &mut Fixture, hidden: bool| {
            fixture.presentation.hud_frame_mut().death_screen = hidden;
        },
        Fixture::hide_title,
    ] {
        hide(&mut fixture, true);
        assert_eq!(fixture.tick(300).title, None);
        assert_eq!(fixture.draw(300).title, None);
        hide(&mut fixture, false);
        assert_eq!(fixture.tick(310).title, None, "not before the next paint");
        assert_eq!(fixture.draw(316).title.as_deref(), Some("panel.Score"));
        assert!(fixture.draws("panel.Score"));
    }
}

#[test]
fn a_title_latched_out_of_sight_is_reported_once_the_hud_shows_it() {
    // The title element is hidden while the pack latches the title.
    let mut fixture = Fixture::with(json!([]), latched_title());
    fixture.hide_title(true);
    assert_eq!(fixture.draw(0).title, None);
    fixture.hud().set_title("panel.Score".into(), 1, 100);
    for now in [100, 116] {
        assert_eq!(fixture.draw(now).title, None);
    }
    fixture.hud().set_title("other.Status".into(), 2, 200);
    for now in [200, 216] {
        assert_eq!(fixture.draw(now).title, None);
    }
    assert!(fixture.draws("panel.Score"));
    fixture.hide_title(false);
    for now in [300, 316, 60_000] {
        let shown = fixture.draw(now).title;
        assert_eq!(shown.as_deref(), Some("panel.Score"), "{now}");
    }
}

#[test]
fn a_title_latched_just_before_death_is_reported_after_it() {
    let mut fixture = Fixture::with(json!([]), latched_title());
    fixture.draw(0);
    fixture.hud().set_title("panel.Score".into(), 1, 100);
    fixture.draw(100);
    // The player dies between the paint that shows the latched title and the next read.
    fixture.paint(116);
    fixture.presentation.hud_frame_mut().death_screen = true;
    assert_eq!(fixture.tick(120).title, None);
    fixture.hud().set_title("other.Status".into(), 2, 200);
    assert_eq!(fixture.draw(200).title, None);
    fixture.presentation.hud_frame_mut().death_screen = false;
    for now in [300, 316] {
        let shown = fixture.draw(now).title;
        assert!(fixture.draws("panel.Score") && !fixture.draws("other.Status"));
        assert_eq!(shown.as_deref(), Some("panel.Score"), "{now}");
    }
}

#[test]
fn a_title_that_fades_out_of_sight_does_not_end_the_latched_one() {
    let mut banner = label("#hud_title_text_string");
    banner["anims"] = json!(["@hud.stay"]);
    let mut controls = latched_title();
    let element = &mut controls[1]["hud_title_text"];
    *element = json!({"type":"panel","controls":[{"latched":element.take()},{"banner":banner}]});
    let mut fixture = latched_score(controls);
    fixture.hide_title(true);
    fixture.hud().set_title("other.Status".into(), 2, 200);
    for now in [200, 216, 5_000] {
        assert_eq!(fixture.draw(now).title, None, "{now}");
    }
    fixture.hide_title(false);
    for now in [5_016, 9_000] {
        let shown = fixture.draw(now).title;
        assert_eq!(shown.as_deref(), Some("panel.Score"), "{now}");
        assert!(fixture.draws("panel.Score"));
    }
}

#[test]
fn a_reader_that_starts_late_finds_the_latched_title() {
    for hidden in [false, true] {
        let mut fixture = Fixture::with(json!([]), latched_title());
        fixture.paint(0);
        fixture.hud().set_title("panel.Score".into(), 1, 100);
        fixture.paint(100);
        fixture.paint(116);
        fixture.hud().set_title("other.Status".into(), 2, 200);
        fixture.paint(200);
        assert!(fixture.draws("panel.Score"));
        fixture.hide_title(hidden);
        assert_eq!(fixture.tick(200).title.is_none(), hidden);
        fixture.hide_title(false);
        assert_eq!(fixture.draw(216).title.as_deref(), Some("panel.Score"));
    }
}

#[test]
fn a_latched_title_never_comes_back_after_the_hud_draws_a_newer_one() {
    let mut controls = latched_title();
    let mut banner = label("#hud_title_text_string");
    banner["anims"] = json!(["@hud.stay"]);
    controls
        .as_array_mut()
        .unwrap()
        .push(json!({"banner":banner}));
    let mut fixture = latched_score(controls);
    fixture.hud().set_title("other.Status".into(), 2, 200);
    let drawn = fixture.draw(200).title;
    assert_eq!(drawn.as_deref(), Some("other.Status"));
    for now in [5_000, 5_016, 9_000] {
        assert_eq!(fixture.draw(now).title, None, "{now}");
        assert!(fixture.draws("panel.Score"));
    }
}

#[test]
fn an_empty_text_leaves_with_the_old_label_but_a_cleared_one_ends_at_once() {
    let mut tip = label("#tip_text");
    tip["bindings"][0]["binding_condition"] = json!("once");
    for (control, kept) in [(label("#tip_text"), None), (tip, Some("Players"))] {
        let subtitle = label("#hud_subtitle_text_string");
        let mut fixture = Fixture::with(
            json!([]),
            json!([{"tip_label":control}, {"subtitle_label":subtitle}]),
        );
        fixture.hud().set_title("Arena".into(), 1, 50);
        fixture.hud().set_subtitle("Round".into(), 1, 60);
        fixture.hud().set_tip("Players".into(), 1, 100);
        fixture.hud().set_actionbar("Status".into(), 2, 100);
        let painted = fixture.draw(100);
        assert_eq!(painted.tip.as_deref(), Some("Players"));
        assert_eq!(painted.subtitle.as_deref(), Some("Round"));
        fixture.hud().set_tip("".into(), 3, 200);
        fixture.hud().set_title("Arena".into(), 4, 200);
        assert_eq!(fixture.tick(200), painted, "still on the HUD");
        let next = fixture.draw(200);
        assert_eq!(next.tip.as_deref(), kept);
        assert_eq!(next.subtitle, None);
        fixture.hud().clear_titles();
        for shown in [fixture.tick(300), fixture.draw(300)] {
            assert_eq!([shown.tip, shown.actionbar], [None, None]);
        }
    }
}

#[test]
fn a_factory_label_reads_the_actionbar_through_its_property_bag() {
    for bag in [json!({"#text":"$actionbar_text"}), json!("$bag")] {
        let mut fixture = Fixture::with_message(
            json!({
                "type":"label","text":"#text","property_bag":bag,
                "$bag":{"#text":"$actionbar_text"},
                "bindings":[{"binding_name":"#text","binding_condition":"once"}]
            }),
            json!([]),
        );
        fixture.hud().set_actionbar("Status".into(), 1, 100);
        assert_eq!(
            fixture.draw(100).actionbar.as_deref(),
            Some("Status"),
            "{bag}"
        );
        assert_eq!(
            fixture.tick(6000).actionbar.as_deref(),
            Some("Status"),
            "{bag}"
        );
    }
}

#[test]
fn an_animated_label_cannot_outlive_a_permanently_transparent_parent() {
    let mut fixture = Fixture::with_message(
        json!({
            "type":"panel","alpha":0,"propagate_alpha":true,"controls":[
                {"status":{"type":"label","text":"$actionbar_text","anims":["@hud.stay"]}}
            ]
        }),
        json!([]),
    );
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    assert!(fixture.draw(100).actionbar.is_none());
    assert!(fixture.tick(500).actionbar.is_none());
}

#[test]
fn a_pack_can_keep_popup_labels_past_the_default_timer() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([
            {"item":label("#item_text")}, {"record":label("#jukebox_text")}
        ]),
    );
    fixture.hud().set_popup("Found".into(), 1, 100);
    fixture.hud().set_jukebox_popup("Playing".into(), 2, 100);
    fixture.draw(100);
    let retained = fixture.tick(10000);
    let shown = fixture.draw(10000);
    assert_eq!(shown, retained);
    assert!(fixture.hud().popup().is_none() && fixture.hud().jukebox_popup().is_none());
    assert_eq!(shown.popup.as_deref(), Some("\nFound"));
    assert_eq!(shown.jukebox_popup.as_deref(), Some("Playing\n"));
}

#[test]
fn chat_covers_a_topmost_only_hud_without_discarding_the_labels() {
    let mut fixture = Fixture::scene(
        json!({"type":"label","text":"$actionbar_text"}),
        json!([{"tip":label("#tip_text")}]),
        true,
    );
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    assert!(fixture.draw(100).actionbar.is_some());
    fixture.runtime.session.chat_focused = true;
    assert_eq!(fixture.tick(110), ShownTexts::default());
    assert!(fixture.bars().is_none());
    fixture.runtime.session.chat_focused = false;
    assert!(fixture.tick(120).actionbar.is_some());
}

#[test]
fn the_pack_selects_boss_rows_even_when_their_titles_match() {
    let row = |index, visible| {
        json!({
            "type":"label","text":"#bossName","collection_index":index,"visible":visible,
            "bindings":[{"binding_type":"collection","binding_collection_name":"boss_bars",
                "binding_name":"#bossName"}]
        })
    };
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"stack":{
            "type":"panel","collection_name":"boss_bars","controls":[
                {"hidden":row(0,false)},{"second":row(1,true)},{"duplicate":row(1,true)}
            ]
        }}]),
    );
    show_bosses(&mut fixture);
    fixture.draw(100);
    let bars = fixture.bars().unwrap();
    assert_eq!(bars.len(), 1);
    assert_eq!(bars[0].target_entity_id, 2);
}

#[test]
fn inventory_covers_a_topmost_only_hud_until_it_closes() {
    let mut fixture = Fixture::scene(
        json!({"type":"label","text":"$actionbar_text"}),
        json!([]),
        true,
    );
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    let before = fixture.draw(100);
    assert!(before.actionbar.is_some());
    fixture.runtime.session.inventory_open = true;
    assert_eq!(fixture.tick(110), ShownTexts::default());
    assert!(fixture.bars().is_none());
    fixture.runtime.session.inventory_open = false;
    assert_eq!(fixture.tick(120), before);
}

#[test]
fn inherited_actionbar_text_stops_at_the_nearest_property_definition() {
    let mut fixture = Fixture::with_message(
        json!({"type":"panel", "property_bag_for_children":{"#caption":"$actionbar_text"},
        "controls":[
            {"pass":{"type":"panel","controls":[
                {"text":{"type":"label","text":"#caption","localize":false,"anims":["@hud.stay"]}}
            ]}},
            {"shadow":{"type":"panel","property_bag_for_children":{"#caption":"Status"},
                "controls":[{"literal":{"type":"label","text":"#caption","localize":false}}]}},
            {"own":{"type":"label","text":"#caption","property_bag":{"#caption":"Status"}}}
        ]}),
        json!([]),
    );
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    assert_eq!(fixture.draw(100).actionbar.as_deref(), Some("Status"));
    assert_eq!(fixture.tick(1700).actionbar, None);
}

#[test]
fn a_view_can_format_a_title_in_the_same_property() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([
            {"heading":{"type":"label","text":"#text","localize":false,"bindings":[
                {"binding_name":"#hud_title_text_string","binding_name_override":"#text"},
                {"binding_type":"view","source_property_name":"(#text - 'panel.')",
                 "target_property_name":"#text"}
            ]}}
        ]),
    );
    fixture.hud().set_title("panel.Score".into(), 1, 100);
    let shown = fixture.draw(100);
    assert!(
        fixture
            .presentation
            .screens
            .hud
            .hud
            .nodes()
            .iter()
            .any(|node| matches!(&node.draw, json_ui::Draw::Text { text, .. } if text == "Score"))
    );
    assert_eq!(shown.title.as_deref(), Some("panel.Score"));
}

fn show_bosses(fixture: &mut Fixture) {
    for id in 1..=3 {
        fixture
            .runtime
            .session
            .boss_bars
            .apply(
                id as u64,
                ui::BossBarEvent {
                    target_entity_id: id,
                    action: ui::BossAction::Show,
                    title: "Boss".into(),
                    filtered_title: "".into(),
                    health: 0.8,
                    style: ui::BossStyle {
                        color: ui::BossColor::Red,
                        overlay: ui::BossOverlay::Progress,
                        darken_sky: None,
                        create_world_fog: None,
                    },
                },
            )
            .unwrap();
    }
}

#[test]
fn a_standalone_boss_binding_reads_row_zero_unless_its_element_is_hidden() {
    use ui::mod_hud::{HiddenElements, VanillaElement};
    let mut fixture = Fixture::with(
        json!([]),
        json!([{
            "boss_health_panel":{"type":"label","text":"#bossName",
                "bindings":[{"binding_type":"collection","binding_collection_name":"boss_bars",
                    "binding_name":"#bossName"}]}
        }]),
    );
    show_bosses(&mut fixture);
    fixture.draw(100);
    let bars = fixture.bars().unwrap();
    assert_eq!(bars.len(), 1);
    assert_eq!(bars[0].target_entity_id, 1);
    fixture
        .presentation
        .mod_ui_mut()
        .set_hidden_hud_elements(HiddenElements::from_elements([VanillaElement::BossBars]));
    assert!(fixture.bars().unwrap().is_empty());
}

#[test]
fn hidden_elements_invalidate_cached_text_without_a_new_layout() {
    use ui::mod_hud::{HiddenElements, VanillaElement};
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"hud_title_text":label("#hud_title_text_string")}]),
    );
    fixture.hud().set_title("Title".into(), 1, 100);
    fixture.hud().set_actionbar("Status".into(), 2, 100);
    let shown = fixture.draw(100);
    assert!(shown.title.is_some() && shown.actionbar.is_some());
    fixture
        .presentation
        .mod_ui_mut()
        .set_hidden_hud_elements(HiddenElements::from_elements([
            VanillaElement::Title,
            VanillaElement::Actionbar,
        ]));
    assert_eq!(fixture.tick(110), ShownTexts::default());
    fixture.hud().set_title("Next".into(), 3, 112);
    fixture.hud().set_actionbar("Status".into(), 4, 112);
    assert_eq!(fixture.tick(115), ShownTexts::default());
    fixture
        .presentation
        .mod_ui_mut()
        .set_hidden_hud_elements(HiddenElements::default());
    assert_eq!(fixture.tick(120), ShownTexts::default());
    assert_eq!(
        fixture.draw(120),
        ShownTexts {
            title: Some("Next".into()),
            ..shown
        }
    );
}

#[test]
fn a_zero_area_title_label_never_paints() {
    let mut hidden = label("#hud_title_text_string");
    hidden["size"] = json!([0, 0]);
    let mut fixture = Fixture::with(json!([]), json!([{"heading":hidden}]));
    fixture.hud().set_title("Title".into(), 1, 100);
    assert_eq!(fixture.draw(100).title, None);
}

#[test]
fn a_finished_parent_fade_hides_the_label_while_its_own_chain_waits() {
    let mut fixture = Fixture::with_message(
        json!({"type":"panel","anims":["@hud.fade"],"propagate_alpha":true,
            "controls":[{"status":{"type":"label","text":"$actionbar_text","anims":["@hud.stay"]}}]}),
        json!([]),
    );
    fixture.hud().set_actionbar("Status".into(), 1, 100);
    assert!(fixture.draw(100).actionbar.is_some());
    assert!(fixture.tick(350).actionbar.is_some());
    assert!(fixture.tick(750).actionbar.is_none());
}

#[test]
fn a_child_can_remove_a_boss_row_with_a_static_label() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"stack":{"type":"panel","collection_name":"boss_bars","controls":[
            {"boss_row":{"type":"panel","collection_index":0,"controls":[
                {"title":{"type":"label","text":"#bossName",
                    "bindings":[{"binding_type":"collection","binding_collection_name":"boss_bars",
                        "binding_name":"#bossName"}]}},
                {"timer":{"type":"label","text":"time","anims":["@hud.dismiss_boss"]}}
            ]}}
        ]}}]),
    );
    show_bosses(&mut fixture);
    fixture.draw(100);
    let count = |fixture: &mut Fixture| fixture.bars().unwrap().len();
    assert_eq!(count(&mut fixture), 1);
    fixture.tick(800);
    assert_eq!(count(&mut fixture), 0);
    fixture.draw(800);
    assert_eq!(count(&mut fixture), 0);
}

#[test]
fn a_sibling_timer_can_remove_a_cached_title_without_rebuilding_the_hud() {
    let mut fixture = Fixture::with(
        json!([]),
        json!([{"custom_panel":{"type":"panel","controls":[
            {"heading":label("#hud_title_text_string")},
            {"timer":{"type":"label","text":"time","anims":["@hud.dismiss_panel"]}}
        ]}}]),
    );
    fixture.hud().set_title("Title".into(), 1, 100);
    assert_eq!(fixture.draw(100).title.as_deref(), Some("Title"));
    assert_eq!(fixture.tick(200).title.as_deref(), Some("Title"));
    // Advance just the sibling in the live painter. The layout and HUD clock stay unchanged.
    {
        let screens = &fixture.presentation.screens.hud;
        let nodes = screens.hud.nodes();
        let timer = nodes.iter().find(|node| node.name == "timer").unwrap();
        let heading = nodes.iter().find(|node| node.name == "heading").unwrap();
        let mut animator = fixture.presentation.form_animator().unwrap();
        timer.lasts(&mut animator, 0.8, Some(screens.clocks()));
        assert!(animator.is_destroyed(&heading.key));
    }
    assert!(fixture.tick(200).title.is_none());
}
