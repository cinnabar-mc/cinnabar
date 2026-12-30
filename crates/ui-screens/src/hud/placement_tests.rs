//! Moving the HUD or reloading packs keeps what its controls latched from earlier server titles.

use super::*;
use crate::hud_placement::HudPlacement;
use ui::{DpiScale, SafeArea, TextLayoutCache};
use ui_engine::{test_support::fixture_font, text_metrics::TextMetrics};

/// A server HUD whose panel takes a title only when it starts with the panel's own `prefix`, the
/// usual way packs route titles, beside a label only the bottom chat placement shows.
fn title_panel_pack(prefix: &str) -> Vec<(String, Vec<u8>)> {
    let visible = format!(
        "(not(#hud_title_text_string = #preserved) and not((#hud_title_text_string - '{prefix}') = #hud_title_text_string))"
    );
    let hud = serde_json::json!({"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"title_data":{"type":"panel","size":[0,0],"bindings":[
            {"binding_name":"#hud_title_text_string"},
            {"binding_name":"#hud_title_text_string","binding_name_override":"#preserved",
                "binding_condition":"visibility_changed"},
            {"binding_type":"view","target_property_name":"#visible",
                "source_property_name":visible}
        ]}},
        {"panel":{"type":"label","text":"#text","size":["default",12],"bindings":[
            {"binding_type":"view","source_control_name":"title_data",
                "source_property_name":"#preserved","target_property_name":"#text"}
        ]}},
        {"bottom_chat":{"type":"label","text":"Bottom chat","size":["default",12],
            "ignored":"$cinnabar_chat_top"}}
    ]}});
    vec![
        (
            "ui/_ui_defs.json".into(),
            br#"{"ui_defs":["ui/hud_screen.json"]}"#.to_vec(),
        ),
        ("ui/hud_screen.json".into(), hud.to_string().into_bytes()),
    ]
}

/// The label texts of one painted frame of `title` under `placement`.
fn texts(
    screens: &mut HudScreens,
    engine: &FormEngine,
    placement: HudPlacement,
    title: &str,
) -> Vec<String> {
    let model = HudModel {
        title_text: Some(title.to_owned()),
        ..Default::default()
    };
    let context = screens.context(&Context::desktop(), placement, 1.0);
    let data = screens.begin(
        Some((&model, HudChanges::ALL, 100)),
        &BTreeMap::new(),
        1,
        engine.catalog(),
    );
    let mut layouts = TextLayoutCache::new(32, 1024 * 1024);
    let mut frame = PaintFrame {
        layouts: &mut layouts,
        font: &fixture_font(),
        metrics: TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2)),
        solid_page: 0,
        safe_area: SafeArea::ZERO,
        content: [1280.0, 720.0],
        translate: &|_| None,
        language: [0; 3],
        now: 0.1,
        nodes: &mut Vec::new(),
        next: &mut 1,
        renderers: &mut [],
    };
    screens
        .paint(
            engine,
            HudInput {
                crosshair: false,
                renderers_unchanged: true,
                catalog: engine.catalog(),
                context: &context,
                data,
                paint: &HudPaint::default(),
                icons: &[],
            },
            &mut frame,
        )
        .unwrap()
        .unwrap();
    screens
        .hud
        .nodes()
        .iter()
        .filter_map(|node| match &node.draw {
            json_ui::Draw::Text { text, .. } if !text.is_empty() => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn changing_chat_width_updates_the_hud_context_without_moving_it() {
    let mut screens = HudScreens::default();
    let base = Context::desktop();
    let placement = HudPlacement::ALL[0];
    for (ratio, pixels) in [(1.0, 320.0), (0.25, 80.0), (2.0, 640.0), (1.0, 320.0)] {
        let context = screens.context(&base, placement, ratio);
        assert_eq!(
            context.vars()["cinnabar_chat_width"],
            serde_json::json!(pixels)
        );
        assert_eq!(
            context.vars()["cinnabar_chat_top"],
            serde_json::json!(false)
        );
    }
}

#[test]
fn changing_placement_keeps_latched_titles_and_moves_the_hud() {
    let mut engine = color_tests::engine(false);
    engine.set_server_pack(&[title_panel_pack("panel.")]);
    for latched in ["", "panel.Score"] {
        let mut screens = HudScreens::default();
        for title in ["", latched, latched, "for another panel"] {
            texts(&mut screens, &engine, HudPlacement::ALL[0], title);
        }
        for placement in HudPlacement::ALL {
            for _ in 0..2 {
                let shown = texts(&mut screens, &engine, placement, "for another panel");
                let expected = [
                    latched,
                    if placement.chat_top {
                        ""
                    } else {
                        "Bottom chat"
                    },
                ];
                assert_eq!(
                    shown,
                    expected
                        .map(str::to_owned)
                        .into_iter()
                        .filter(|text| !text.is_empty())
                        .collect::<Vec<_>>(),
                    "{placement:?}"
                );
            }
        }
    }
}

/// A pack that adds a screen of its own and touches nothing on the HUD.
fn unrelated_pack() -> Vec<(String, Vec<u8>)> {
    vec![
        (
            "ui/_ui_defs.json".into(),
            br#"{"ui_defs":["ui/unrelated.json"]}"#.to_vec(),
        ),
        (
            "ui/unrelated.json".into(),
            br#"{"namespace":"unrelated","root":{"type":"panel"}}"#.to_vec(),
        ),
    ]
}

/// A title routed to another panel, still standing when the packs reload.
const STANDING: &str = "mv;zeqa;1";

/// A HUD whose panel latched `latched` before [`STANDING`] arrived.
fn latched_screens(engine: &FormEngine, latched: &str) -> HudScreens {
    let mut screens = HudScreens::default();
    for title in ["", latched, latched, STANDING] {
        texts(&mut screens, engine, HudPlacement::ALL[0], title);
    }
    screens
}

/// Whether the panel shows `latched`, and nothing shows the standing title.
fn assert_latched(shown: &[String], latched: &str) {
    assert_eq!(
        shown.iter().any(|text| text == latched),
        !latched.is_empty(),
        "{shown:?}"
    );
    assert!(!shown.iter().any(|text| text == STANDING), "{shown:?}");
}

#[test]
fn reloading_an_unrelated_pack_keeps_latched_titles() {
    for latched in ["", "panel.Score"] {
        let mut engine = color_tests::engine(false);
        engine.set_server_pack(&[title_panel_pack("panel.")]);
        let mut screens = latched_screens(&engine, latched);
        let before = Arc::clone(engine.catalog());
        engine.set_server_pack(&[title_panel_pack("panel."), unrelated_pack()]);
        assert!(!Arc::ptr_eq(&before, engine.catalog()));
        for _ in 0..3 {
            let shown = texts(&mut screens, &engine, HudPlacement::ALL[0], STANDING);
            assert_latched(&shown, latched);
        }
    }
}

#[test]
fn reloading_a_pack_that_changes_a_panel_starts_it_fresh() {
    let mut engine = color_tests::engine(false);
    engine.set_server_pack(&[title_panel_pack("panel.")]);
    let mut screens = latched_screens(&engine, "panel.Score");
    engine.set_server_pack(&[title_panel_pack("score.")]);
    let shown = texts(&mut screens, &engine, HudPlacement::ALL[0], STANDING);
    assert!(shown.iter().any(|text| text == STANDING), "{shown:?}");
}
