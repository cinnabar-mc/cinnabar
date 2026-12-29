//! HUD cursors a pack switches with server text hide only the crosshair their art repeats.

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

/// An engine whose HUD holds `controls`, under a crosshair overlay with a label of the pack's own.
fn engine(controls: &Value) -> FormEngine {
    crisp_tests::engine_with_screens(
        &json!({"namespace":"hud", "hud_screen":{"type":"screen", "controls":controls}})
            .to_string(),
        &json!({"namespace":"hud_crosshair", "hud_crosshair_screen":{"type":"screen", "controls":[
            {"cursor":{"type":"custom", "renderer":"cursor_renderer", "size":[16, 16]}},
            {"aim":{"type":"label", "text":"02"}}
        ]}})
        .to_string(),
    )
}

/// The painted visuals of the crosshair overlay and of the HUD of `controls` over it, once the
/// server's title is `title`.
fn paint(controls: &Value, title: &str) -> [Vec<UiVisual>; 2] {
    paint_with_title_hidden(controls, title, false)
}

fn paint_with_title_hidden(controls: &Value, title: &str, hidden: bool) -> [Vec<UiVisual>; 2] {
    let engine = engine(controls);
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
    let mut screens = HudScreens {
        hidden: ui::mod_hud::HiddenElements::from_elements(
            hidden.then_some(ui::mod_hud::VanillaElement::Title),
        ),
        ..Default::default()
    };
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
    let hid_all = screens.hide_cancelled_cursors([1280.0, 720.0], px, &mut nodes[..overlay_end]);
    let (overlay, hud) = nodes.split_at(overlay_end);
    let painted = [overlay, hud].map(|nodes| {
        let visuals = nodes.iter().map(|node| node.visual().clone());
        visuals.collect::<Vec<_>>()
    });
    assert_eq!(hid_all, !holds_crosshair(&painted[0]));
    painted
}

fn holds_crosshair(visuals: &[UiVisual]) -> bool {
    visuals
        .iter()
        .any(|visual| matches!(visual, UiVisual::InvertedSprite { .. }))
}

fn shows_crosshair(controls: &Value, title: &str) -> bool {
    holds_crosshair(&paint(controls, title)[0])
}

fn labels(visuals: &[UiVisual]) -> usize {
    visuals
        .iter()
        .filter(|visual| matches!(visual, UiVisual::Text { .. }))
        .count()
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

// Bedrock draws the art at a place that depends on the control's size alone.
#[test]
fn a_cursor_with_the_crosshairs_size_hides_it_wherever_its_control_is() {
    let corner = json!([{"corner":{"type":"panel", "size":[40, 40],
        "anchor_from":"top_left", "anchor_to":"top_left",
        "controls":[{"cursor":cursor(16.0, 0.0, while_hide())}]}}]);
    let moved = |offset| json!([{"cursor":cursor(16.0, offset, while_hide())}]);
    for controls in [moved(0.0), moved(6.0), moved(-200.0), corner] {
        assert!(!shows_crosshair(&controls, "hide"), "{controls}");
    }
}

#[test]
fn a_centered_cursor_whose_size_moves_its_art_leaves_the_crosshair() {
    // The GUI is 640 by 360 here, so a side of 15 starts on the same whole pixel as 16.
    for (size, shown) in [
        (0.0, true),
        (8.0, true),
        (15.0, false),
        (16.0, false),
        (17.0, true),
        (32.0, true),
    ] {
        let controls = json!([{"cursor":cursor(size, 0.0, while_hide())}]);
        assert_eq!(shows_crosshair(&controls, "hide"), shown, "size={size}");
    }
}

#[test]
fn the_art_starts_from_a_window_rounded_up_to_whole_gui_pixels() {
    let painted = |size| {
        [PaintedCursor {
            size: [size, 16.0],
            nodes: 0..0,
        }]
    };
    // 1280 pixels are 426.67 GUI pixels at scale 3, where only 427 starts both on one pixel.
    for (px, hidden) in [(2.0, false), (3.0, true)] {
        assert_eq!(
            pack_cursor::blank_cancelled(
                &painted(17.0),
                &painted(16.0),
                [1280.0, 720.0],
                px,
                &mut []
            ),
            hidden,
            "px={px}"
        );
    }
}

#[test]
fn a_second_pack_cursor_brings_the_crosshair_back() {
    let controls = json!([
        {"first":cursor(16.0, 0.0, while_hide())},
        {"second":cursor(16.0, 40.0, while_hide())}
    ]);
    assert!(shows_crosshair(&controls, "hide"));
}

#[test]
fn hiding_the_crosshair_keeps_the_rest_of_a_pack_overlay() {
    let controls = json!([{"cursor":cursor(16.0, 0.0, while_hide())}]);
    assert!(!shows_crosshair(&controls, "hide"));
    for title in ["show", "hide"] {
        assert_eq!(labels(&paint(&controls, title)[0]), 1, "{title}");
    }
}

#[test]
fn a_fixed_cursor_keeps_its_children() {
    let mut fixed = cursor(16.0, 0.0, json!([]));
    fixed["controls"] = json!([{"aim":{"type":"label", "text":"02"}}]);
    let [overlay, hud] = paint(&json!([{"cursor":fixed}]), "hide");
    assert!(holds_crosshair(&overlay));
    assert_eq!(labels(&hud), 1);
}

// Prepared trees are shared with later resolves, and copying one stalls the frame.
#[test]
fn only_a_hud_with_a_cursor_copies_its_shared_tree() {
    for (controls, copies) in [
        (json!([{"aim":{"type":"label", "text":"02"}}]), false),
        (json!([{"cursor":cursor(16.0, 0.0, json!([]))}]), true),
    ] {
        let resolved = json_ui::resolve(
            engine(&controls).catalog(),
            Reference::HudHudScreen.as_str(),
            &Context::desktop(),
        );
        let shared = Arc::new(resolved.control.unwrap());
        let mut tree = Arc::clone(&shared);
        pack_cursor::drop_fixed(&mut tree);
        assert_eq!(Arc::ptr_eq(&tree, &shared), !copies, "{controls}");
    }
}

#[test]
fn a_suppressed_title_cursor_cannot_cancel_the_crosshair() {
    let controls = json!([{"hud_title_text":{"type":"panel","size":[16,16],
        "controls":[{"cursor":cursor(16., 0., while_hide())}]}}]);
    assert!(!shows_crosshair(&controls, "hide"));
    assert!(holds_crosshair(
        &paint_with_title_hidden(&controls, "hide", true)[0]
    ));
}
