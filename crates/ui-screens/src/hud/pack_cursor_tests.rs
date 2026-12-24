//! HUD cursors a pack switches with server text hide only the crosshair under them.

use serde_json::{Value, json};
use ui::{DpiScale, SafeArea, TextLayoutCache, UiNode, UiVisual};
use ui_engine::{test_support::fixture_font, text_metrics::TextMetrics};

use super::*;
use crate::hud_renderers::SheetSprite;

/// A HUD cursor of `size` moved `offset` from the center, with `bindings`.
fn cursor(size: f64, offset: f64, bindings: Value) -> Value {
    json!({"type":"custom", "renderer":"cursor_renderer", "size":[size, size],
        "offset":[offset, 0], "bindings":bindings})
}

/// The crosshair overlay's painted visuals under a HUD of `controls`, once the server's title
/// is `title`. The overlay also holds a label of the pack's own.
fn overlay(controls: &Value, title: &str) -> Vec<UiVisual> {
    let engine = crisp_tests::engine_with_screens(
        &json!({"namespace":"hud", "hud_screen":{"type":"screen", "controls":controls}})
            .to_string(),
        &json!({"namespace":"hud_crosshair", "hud_crosshair_screen":{"type":"screen", "controls":[
            {"cursor":{"type":"custom", "renderer":"cursor_renderer", "size":[16, 16]}},
            {"aim":{"type":"label", "text":"02"}}
        ]}})
        .to_string(),
    );
    let model = HudModel {
        title_text: Some(title.to_owned()),
        ..Default::default()
    };
    let context = Context::desktop();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let sprite = SheetSprite {
        page: 0,
        uv: [0, 0, 4, 4],
    };
    let mut screens = HudScreens::default();
    let mut layouts = TextLayoutCache::new(32, 1024 * 1024);
    let mut nodes: Vec<UiNode> = Vec::new();
    let mut next = 1;
    let mut overlay_end = 0;
    for crosshair in [true, false] {
        let data = screens.begin(
            (!crosshair).then_some((&model, HudChanges::ALL, 100)),
            &BTreeMap::new(),
            1,
            engine.catalog(),
        );
        screens
            .paint(
                &engine,
                HudInput {
                    crosshair,
                    renderers_unchanged: false,
                    catalog: engine.catalog(),
                    context: &context,
                    data,
                    paint: &HudPaint {
                        crosshair: crosshair.then_some(sprite),
                        crosshair_blend: ui::UiBlendMode::Invert,
                        ..Default::default()
                    },
                    icons: &[],
                },
                &mut PaintFrame {
                    layouts: &mut layouts,
                    font: &fixture_font(),
                    metrics,
                    solid_page: 0,
                    safe_area: SafeArea::ZERO,
                    content: [1280.0, 720.0],
                    translate: &|_| None,
                    language: [0; 3],
                    now: 0.0,
                    nodes: &mut nodes,
                    next: &mut next,
                    renderers: &mut [],
                },
            )
            .unwrap()
            .unwrap();
        if crosshair {
            overlay_end = nodes.len();
        }
    }
    let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    screens.hide_cancelled_cursors([0.0; 2], px, &mut nodes[..overlay_end]);
    nodes[..overlay_end]
        .iter()
        .map(|node| node.visual().clone())
        .collect()
}

fn shows_crosshair(controls: &Value, title: &str) -> bool {
    overlay(controls, title)
        .iter()
        .any(|visual| matches!(visual, UiVisual::InvertedSprite { .. }))
}

/// Shows a cursor while the title is `hide`, straight from the controller's value.
fn while_hide() -> Value {
    json!([{"binding_name":"(#hud_title_text_string = 'hide')",
        "binding_name_override":"#visible"}])
}

#[test]
fn every_binding_form_that_reads_the_title_can_hide_the_crosshair() {
    let forms = [
        (
            "global expression",
            json!([{"cursor":cursor(16.0, 0.0, while_hide())}]),
        ),
        (
            "own view of the controller",
            json!([{"cursor":cursor(16.0, 0.0, json!([{"binding_type":"view",
                "source_property_name":"(#hud_title_text_string = 'hide')",
                "target_property_name":"#visible"}]))}]),
        ),
        (
            "own view of a renamed value",
            json!([{"cursor":cursor(16.0, 0.0, json!([
                {"binding_name":"#hud_title_text_string", "binding_name_override":"#text"},
                {"binding_type":"view", "source_property_name":"(#text = 'hide')",
                    "target_property_name":"#visible"}]))}]),
        ),
        (
            "views through other controls",
            json!([
                {"cursor":cursor(16.0, 0.0, json!([{"binding_type":"view",
                    "source_control_name":"relay", "source_property_name":"(#kept = 'hide')",
                    "target_property_name":"#visible"}]))},
                {"relay":{"type":"panel", "size":[0, 0], "bindings":[{"binding_type":"view",
                    "source_control_name":"title_data", "source_property_name":"#title",
                    "target_property_name":"#kept"}]}},
                {"title_data":{"type":"panel", "size":[0, 0], "bindings":[
                    {"binding_name":"#hud_title_text_string", "binding_name_override":"#title"}
                ]}}
            ]),
        ),
        (
            "holder",
            json!([{"holder":{"type":"panel", "size":[16, 16], "bindings":while_hide(),
                "controls":[{"cursor":cursor(16.0, 0.0, json!([]))}]}}]),
        ),
    ];
    for (form, controls) in forms {
        assert_eq!(
            ["hide", "show"].map(|title| shows_crosshair(&controls, title)),
            [false, true],
            "{form}"
        );
    }
}

#[test]
fn a_cursor_whose_visibility_no_server_text_decides_leaves_the_crosshair() {
    for bindings in [
        json!([]),
        json!([{"binding_name":"#hud_title_text_string", "binding_name_override":"#text"},
            {"binding_type":"view", "source_property_name":"(not #unset)",
                "target_property_name":"#visible"}]),
    ] {
        let controls = json!([{"cursor":cursor(16.0, 0.0, bindings)}]);
        assert!(shows_crosshair(&controls, "hide"), "{controls}");
    }
}

#[test]
fn a_cursor_of_any_size_cancels_the_crosshair_it_is_centered_on() {
    for size in [0.0, 8.0, 16.0, 32.0] {
        for (offset, shown) in [(0.0, false), (6.0, true)] {
            let controls = json!([{"cursor":cursor(size, offset, while_hide())}]);
            assert_eq!(
                shows_crosshair(&controls, "hide"),
                shown,
                "size={size}, offset={offset}"
            );
        }
    }
}

#[test]
fn hiding_the_crosshair_keeps_the_rest_of_a_pack_overlay() {
    let controls = json!([{"cursor":cursor(16.0, 0.0, while_hide())}]);
    let labels = |title| {
        overlay(&controls, title)
            .into_iter()
            .filter(|visual| matches!(visual, UiVisual::Text { .. }))
            .count()
    };
    assert!(!shows_crosshair(&controls, "hide"));
    assert_eq!(labels("show"), 1);
    assert_eq!(labels("hide"), 1);
}
