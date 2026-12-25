//! Which face a label draws in when its own cannot draw its text.

use super::*;

/// The base font completes a pack face's drawing, not its coverage: a label with a character the
/// pack never drew, or left as a hole, measures as the default font throughout.
#[test]
fn a_label_a_pack_font_cannot_draw_moves_to_the_default_font() {
    let mut presentation = UiPresentationRuntime::new(independent_font(&[64, 64])).unwrap();
    let cell = |codepoint, side: u32| assets::CellGlyph {
        authored: false,
        codepoint,
        size: [side; 2],
        rgba8: vec![200; (side * side * 4) as usize].into(),
        bearing: [0, 0],
        advance_64: side as i16 * 64,
        draw_size_64: [side * 64; 2],
    };
    let sheets = Arc::new(SessionGlyphSheets::with_named(
        Vec::new(),
        std::collections::BTreeMap::from([
            ("caption".into(), vec![cell('A', 4)]),
            ("holed".into(), vec![cell('A', 4), cell('一', 0)]),
        ]),
    ));
    session_glyphs::observe(&mut presentation, Some(&sheets));
    let mut layouts = ui::TextLayoutCache::new(8, 1 << 20);
    let layouts = std::cell::RefCell::new(&mut layouts);
    let measure = ui_engine::engine::text_paint::Measure {
        layouts: &layouts,
        font: &presentation.text.font,
        metrics: ui_engine::text_metrics::TextMetrics::for_viewport(
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
            Some(2),
        ),
        px: 2.0,
        translate: &|_| None,
    };
    let shape = json_ui::LabelShape {
        scale: 1.0,
        line_padding: 0.0,
        hide_hyphen: false,
        caret_line: false,
    };
    let width = |text: &str, face: &str| {
        json_ui::TextMeasure::named_label(&measure, text, face, None, None, shape)[0]
    };
    for face in ["caption", "holed"] {
        assert!(width("AA", face) < width("AA", "default"));
        assert_eq!(width("AAA一", face), width("AAA一", "default"));
    }
}

/// A blank sheet cell draws nothing, so it neither keeps a label in a pack face nor makes the
/// default font a usable backup, and named faces have no sheet glyphs of their own.
#[test]
fn a_label_moves_only_to_a_face_that_draws_its_missing_characters() {
    let ten = assets::carriers::FONT_TEN.font_face.unwrap();
    let line_metrics = assets::FontLineMetrics {
        em_64: 40 * 64,
        ascent_64: 30 * 64,
        descent_64: 10 * 64,
    };
    let base = independent_font(&[64, 64]);
    let shipped = |codepoint| assets::SheetGlyph {
        metrics: GlyphMetrics {
            codepoint,
            ..*base.glyph('A').unwrap()
        },
        draw_size_64: [8 * 64, 16 * 64],
    };
    let sans = base
        .with_glyphs(&[shipped('♥')], |_| true)
        .with_line_metrics(line_metrics)
        .unwrap();
    let face = (*independent_font(&[32]))
        .clone()
        .with_line_metrics(line_metrics)
        .unwrap();
    let startup = base
        .with_named_face(ten.name, &face, &Default::default(), Some(&Arc::new(sans)))
        .unwrap();
    let mut presentation = UiPresentationRuntime::new(Arc::new(startup)).unwrap();
    let inked = |codepoint| assets::CellGlyph {
        authored: false,
        codepoint,
        size: [4; 2],
        rgba8: vec![200; 4 * 4 * 4].into(),
        bearing: [0, 0],
        advance_64: 4 * 64,
        draw_size_64: [4 * 64; 2],
    };
    let blank = |codepoint, advance_64| assets::CellGlyph {
        size: [0; 2],
        rgba8: Arc::default(),
        advance_64,
        draw_size_64: [0; 2],
        ..inked(codepoint)
    };
    let spacer = assets::CellGlyph {
        authored: true,
        ..blank('\u{2800}', 128)
    };
    let sheets = Arc::new(SessionGlyphSheets::with_named(
        vec![inked('☃'), inked('♥'), inked('\u{2800}'), blank('一', 0)],
        std::collections::BTreeMap::from([
            ("caption".into(), vec![inked('A')]),
            (
                "holed".into(),
                vec![inked('A'), blank('☃', 128), blank('\u{a0}', 128), spacer],
            ),
        ]),
    ));
    session_glyphs::observe(&mut presentation, Some(&sheets));
    let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
        [1280, 720],
        ui::DpiScale::new(1.0).unwrap(),
        Some(2),
    );
    let ten = ten.json_ui_alias.unwrap();
    let mut misplaced = Vec::new();
    for (text, name, expected) in [
        ("A☃", "holed", "default"),
        ("A\u{a0}\u{2800}", "holed", "holed"),
        ("A一", "caption", "caption"),
        ("A☃", ten, "default"),
        ("A♥", ten, ten),
    ] {
        let options = json_ui::TextOptions {
            font_type: Some(name.into()),
            ..Default::default()
        };
        let request = ui_engine::engine::text_paint::painted_label_request(
            metrics,
            text,
            [0.0, 0.0, 400.0, 40.0],
            &presentation.text.font,
            1.0,
            &options,
            json_ui::TextAlign::Left,
            2.0,
        );
        if !std::ptr::eq(request.font, presentation.text.font.font_named(expected)) {
            misplaced.push((text, name, expected));
        }
    }
    assert!(misplaced.is_empty(), "{misplaced:?}");
}
