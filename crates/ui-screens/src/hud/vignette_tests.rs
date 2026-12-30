//! The vignette control paints through the production HUD layers.

use super::*;
use ui::{DpiScale, SafeArea, TextLayoutCache, UiNode, UiScale, UiTree, UiVisual};
use ui_engine::{engine::rect, test_support::fixture_font, text_metrics::TextMetrics};

/// The window every HUD paints in, in logical px.
const WINDOW: [f32; 2] = [1280.0, 720.0];

/// A centred 100x50 vignette control with `property_bag`.
fn control(property_bag: &str) -> String {
    format!(
        r#"{{"vignette":{{"type":"custom","renderer":"vignette_renderer",
        "size":[100,50],"property_bag":{property_bag}}}}}"#
    )
}

/// The nodes a HUD screen holding `control` paints at `light` inside `safe_area`.
fn painted(light: Option<f32>, control: &str, safe_area: SafeArea) -> Vec<UiNode> {
    let engine = color_tests::engine_over(
        format!(
            r#"{{"namespace":"hud","hud_screen":{{"type":"screen","size":["100%","100%"],
            "controls":[{control}]}}}}"#
        )
        .as_bytes(),
    );
    let mut screens = HudScreens::default();
    let context = screens.context(&Context::desktop(), Default::default(), 320.0);
    let data = screens.begin(None, &BTreeMap::new(), 1, engine.catalog());
    let font = fixture_font();
    let mut layouts = TextLayoutCache::new(32, 1024 * 1024);
    let mut nodes = Vec::new();
    let mut next = 1;
    let mut frame = PaintFrame {
        layouts: &mut layouts,
        font: &font,
        metrics: TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2)),
        solid_page: 0,
        safe_area,
        content: [
            WINDOW[0] - safe_area.left() - safe_area.right(),
            WINDOW[1] - safe_area.top() - safe_area.bottom(),
        ],
        translate: &|_| None,
        language: [0; 3],
        now: 0.0,
        nodes: &mut nodes,
        next: &mut next,
        renderers: &mut [],
    };
    screens
        .paint(
            &engine,
            HudInput {
                renderers_unchanged: false,
                crosshair: false,
                catalog: engine.catalog(),
                context: &context,
                data,
                paint: &HudPaint {
                    vignette: light,
                    ..HudPaint::default()
                },
                icons: &[],
            },
            &mut frame,
        )
        .unwrap()
        .expect("the HUD screen resolves");
    nodes
}

/// The window rectangles `[left, top, right, bottom]` the vignette in `nodes` covers and is
/// clipped to.
fn drawn(nodes: Vec<UiNode>, safe_area: SafeArea) -> [[f32; 4]; 2] {
    let window = rect(0.0, 0.0, WINDOW[0], WINDOW[1]).unwrap();
    let mut tree = UiTree::new(nodes).unwrap();
    tree.layout(window, UiScale::default(), safe_area).unwrap();
    let draw = tree.build_draw_list().unwrap();
    let [batch] = draw.batches.as_slice() else {
        panic!("one vignette batch draws");
    };
    let points = || draw.vertices.iter().map(|vertex| vertex.position);
    let low = |axis: usize| points().map(|at| at[axis]).fold(f32::INFINITY, f32::min);
    let high = |axis: usize| {
        points()
            .map(|at| at[axis])
            .fold(f32::NEG_INFINITY, f32::max)
    };
    let covered = [low(0), low(1), high(0), high(1)];
    let (min, max) = (batch.clip.min(), batch.clip.max());
    [covered, [min.x(), min.y(), max.x(), max.y()]]
}

fn assert_close(actual: [f32; 4], expected: [f32; 4]) {
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(actual, expected)| (actual - expected).abs() < 1e-2),
        "{actual:?} is not {expected:?}"
    );
}

/// The painted corner alpha, or `None` when nothing painted.
fn corner_alpha(light: Option<f32>, property_bag: &str) -> Option<u8> {
    let nodes = painted(light, &control(property_bag), SafeArea::ZERO);
    let mut meshes = nodes.iter().filter_map(|node| match node.visual() {
        UiVisual::Mesh(mesh) => Some(mesh.vertices()[0].color[3]),
        _ => None,
    });
    let alpha = meshes.next();
    assert_eq!(meshes.next(), None, "at most one mesh paints");
    alpha
}

/// A display cutout insets the HUD's layout but must not leave a bright strip beside the vignette.
#[test]
fn vignette_covers_the_window_past_the_safe_area() {
    for [left, top, right, bottom] in [
        [0.0; 4],
        [120.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 96.0, 0.0],
        [12.5, 48.0, 36.0, 20.0],
    ] {
        let safe_area = SafeArea::new(left, top, right, bottom).unwrap();
        let nodes = painted(Some(0.0), &control("{}"), safe_area);
        let [covered, clip] = drawn(nodes, safe_area);
        let window = [0.0, 0.0, WINDOW[0], WINDOW[1]];
        assert_close(covered, window);
        assert_close(clip, window);
    }
}

/// Only the safe area stops clipping the vignette: a pack's clipping panel still cuts it.
#[test]
fn a_clipping_panel_still_cuts_the_vignette() {
    let safe_area = SafeArea::new(120.0, 0.0, 0.0, 40.0).unwrap();
    let panel = format!(
        r#"{{"panel":{{"type":"panel","size":[100,50],"clips_children":true,
        "controls":[{}]}}}}"#,
        control("{}")
    );
    let [covered, clip] = drawn(painted(Some(0.0), &panel, safe_area), safe_area);
    assert_close(covered, [0.0, 0.0, WINDOW[0], WINDOW[1]]);
    let width = clip[2] - clip[0];
    assert!(width > 0.0 && width < WINDOW[0] / 2.0);
    // The panel is centred in the safe area and twice as wide as it is high.
    assert_close(
        clip,
        [
            700.0 - width / 2.0,
            340.0 - width / 4.0,
            700.0 + width / 2.0,
            340.0 + width / 4.0,
        ],
    );
}

#[test]
fn bright_or_disabled_vignettes_paint_nothing() {
    assert_eq!(corner_alpha(Some(1.0), "{}"), None);
    assert_eq!(corner_alpha(Some(0.99), "{}"), None);
    assert_eq!(corner_alpha(None, "{}"), None);
    assert_eq!(corner_alpha(None, r#"{"opacity_override":0.0}"#), None);
}

#[test]
fn opacity_override_replaces_the_smoothed_light() {
    let full = r#"{"opacity_override":0.0}"#;
    assert_eq!(corner_alpha(Some(1.0), full), Some(229));
    assert_eq!(corner_alpha(Some(0.0), r#"{"opacity_override":1}"#), None);
    let half = r#"{"opacity_override":0.5}"#;
    assert_eq!(corner_alpha(Some(0.0), half), Some(114));
    let null = r#"{"opacity_override":null}"#;
    assert_eq!(corner_alpha(Some(0.0), null), Some(229));
}
