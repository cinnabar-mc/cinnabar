//! The vignette control paints through the production HUD layers.

use super::*;
use ui::{DpiScale, SafeArea, TextLayoutCache, UiMesh, UiVisual};
use ui_engine::{test_support::fixture_font, text_metrics::TextMetrics};

/// The meshes, with their logical sizes, that a 100x50 vignette control with `property_bag`
/// paints at `light`.
fn painted(light: Option<f32>, property_bag: &str) -> Vec<(Arc<UiMesh>, [f32; 2])> {
    let engine = color_tests::engine_over(
        format!(
            r#"{{"namespace":"hud","hud_screen":{{"type":"screen","size":["100%","100%"],
            "controls":[{{"vignette":{{"type":"custom","renderer":"vignette_renderer",
            "size":[100,50],"property_bag":{property_bag}}}}}]}}}}"#
        )
        .as_bytes(),
    );
    let mut screens = HudScreens::default();
    let context = screens.context(&Context::desktop(), Default::default());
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
        safe_area: SafeArea::ZERO,
        content: [1280.0, 720.0],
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
        .iter()
        .filter_map(|node| match node.visual() {
            UiVisual::Mesh(mesh) => Some((
                Arc::clone(mesh),
                [node.bounds().width(), node.bounds().height()],
            )),
            _ => None,
        })
        .collect()
}

/// The painted corner alpha, or `None` when nothing painted.
fn corner_alpha(light: Option<f32>, property_bag: &str) -> Option<u8> {
    let meshes = painted(light, property_bag);
    assert!(meshes.len() <= 1);
    meshes.first().map(|(mesh, _)| mesh.vertices()[0].color[3])
}

#[test]
fn vignette_fills_its_control() {
    let meshes = painted(Some(0.0), "{}");
    let [(mesh, [width, height])] = meshes.as_slice() else {
        panic!("one vignette mesh paints");
    };
    assert!(*width > 0.0 && (width - 2.0 * height).abs() < 1e-3);
    assert_eq!(mesh.indices().len(), 36);
    assert_eq!(mesh.vertices()[0].color, [0, 0, 0, 229]);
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
