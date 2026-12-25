//! Edit boxes keep the line their caret moves to; other labels end at their last break.

use super::*;

/// Paints a content-height label with `text`, `glyphs` wide; `caret` is a selected box's blink.
fn painted(text: &str, glyphs: usize, caret: Option<bool>) -> Arc<ui::TextLayout> {
    let font = drawing_caret();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let mut label = serde_json::json!({
        "type": "label", "text": text, "localize": false,
        "size": [extent(&font, metrics, glyphs)[0], "default"]
    });
    if let Some(caret) = caret {
        label["#text_edit_selected"] = true.into();
        label["#text_edit_caret"] = caret.into();
    }
    let json = serde_json::json!({
        "namespace": "fixture",
        "screen": {
            "type": "edit_box", "size": [300, 100], "text_control": "value",
            "controls": [{"value": label}]
        }
    })
    .to_string();
    let (_, nodes) = paint_fixture(&font, metrics, &json);
    nodes
        .iter()
        .find_map(|node| match node.visual() {
            UiVisual::Text { layout, .. } => Some(Arc::clone(layout)),
            _ => None,
        })
        .unwrap()
}

fn drawing_caret() -> RuntimeFontCatalog {
    let font = fixture_font();
    let caret = assets::SheetGlyph {
        metrics: GlyphMetrics {
            codepoint: CARET_GLYPH,
            ..*font.glyph('0').unwrap()
        },
        draw_size_64: [12 * 64, 16 * 64],
    };
    font.with_glyphs(&[caret], |_| true)
}

fn measure<T>(
    font: &RuntimeFontCatalog,
    metrics: TextMetrics,
    read: impl FnOnce(&Measure<'_, '_>) -> T,
) -> T {
    let mut layouts = TextLayoutCache::new(4, 1 << 20);
    read(&Measure {
        layouts: &RefCell::new(&mut layouts),
        font,
        metrics,
        px: metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32,
        translate: &|_| None,
    })
}

fn extent(font: &RuntimeFontCatalog, metrics: TextMetrics, glyphs: usize) -> [f64; 2] {
    measure(font, metrics, |measure| measure.extent(&"0".repeat(glyphs)))
}

#[test]
fn a_shown_caret_keeps_its_line_after_a_last_break() {
    for text in [
        "0\n", "0\n\n", "\n", "0000 ", "00 0 ", "0000\n", "0000 \n", "00 0 \n",
    ] {
        let shown = painted(text, 4, Some(true));
        let caret = shown.glyphs().last().unwrap();
        assert!(!shown.ellipsized(), "{text:?}");
        assert_eq!(caret.codepoint, CARET_GLYPH, "{text:?}");
        assert_eq!(caret.line + 1, shown.line_count(), "{text:?}");
        assert!(caret.line > 0, "{text:?}");
        assert!(!painted(text, 4, Some(false)).ellipsized(), "{text:?}");
    }
    assert_eq!(painted("0\n", 4, None).line_count(), 1);
}

#[test]
fn a_constrained_edit_box_counts_the_line_its_caret_moves_to() {
    let font = drawing_caret();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let line = extent(&font, metrics, 4);
    let edit = json_ui::EditMeta {
        max_length: 10,
        constrain_to_rect: true,
        text_target: Some(("/value".into(), line, 1.0)),
        ..Default::default()
    };
    measure(&font, metrics, |measure| {
        assert!(edit.fits("0000", Some(measure)));
        assert!(!edit.fits("0\n", Some(measure)));
    });
}
