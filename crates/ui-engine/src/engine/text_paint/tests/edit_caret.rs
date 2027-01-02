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

/// A label font that also draws both carets and the letters of a mixed-direction draft.
fn mixed_font() -> RuntimeFontCatalog {
    let font = fixture_font();
    let glyphs: Vec<_> = [CARET_GLYPH, '|', 'H', 'i', ' ', 'ا', 'ب']
        .into_iter()
        .map(|codepoint| assets::SheetGlyph {
            metrics: GlyphMetrics {
                codepoint,
                ..*font.glyph('0').unwrap()
            },
            draw_size_64: [12 * 64, 16 * 64],
        })
        .collect();
    font.with_glyphs(&glyphs, |_| true)
}

/// Every text node's drawn characters from left to right, with its left edge.
fn labels(text: &str, edit: Option<Feedback>) -> Vec<(String, f32)> {
    let json = serde_json::json!({ "namespace": "fixture", "screen": {
        "type": "edit_box", "size": [200, 100], "text_control": "value", "max_length": 64,
        "anchor_from": "top_left", "anchor_to": "top_left", "controls": [{ "value": {
            "type": "label", "text": text, "localize": false, "size": [200, 100],
            "property_bag": { "#property_field": "#item_name" },
            "anchor_from": "top_left", "anchor_to": "top_left", "shadow": false } }] } })
    .to_string();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let (_, nodes) = paint_fixture_edit(&mixed_font(), metrics, &json, edit, None, None);
    nodes
        .iter()
        .filter_map(|node| match node.visual() {
            UiVisual::Text { layout, .. } => Some((
                layout
                    .glyphs()
                    .iter()
                    .map(|glyph| glyph.codepoint)
                    .collect(),
                node.bounds().min().x(),
            )),
            _ => None,
        })
        .collect()
}

/// A host's caret sits over the draft: the letters never move or change shape under a blink, and
/// each Right press carries the caret further right.
#[test]
fn a_host_caret_overlays_the_unchanged_text_at_its_visual_place() {
    let text = "Hi اب";
    let hidden = labels(text, Some(Feedback::default()));
    let [(drawn, left)] = &hidden[..] else {
        panic!("a hidden caret draws only the text");
    };
    assert_eq!(drawn, "Hi با");
    let mut editor = ui::ChatEditor::new(64).unwrap();
    editor.set_text(text);
    editor.place_cursor(0);
    let (mut bars, mut lines) = (Vec::new(), Vec::new());
    for _ in 0..text.chars().count() {
        for (feedback, glyph, places) in [
            (Feedback::from_chat(&editor, true), "|", &mut bars),
            (Feedback::caret(editor.cursor_byte()), "_", &mut lines),
        ] {
            let painted = labels(text, Some(feedback));
            assert_eq!(painted[0], (drawn.clone(), *left));
            assert_eq!(painted.len(), 2, "{painted:?}");
            assert_eq!(painted[1].0, glyph);
            places.push(painted[1].1);
        }
        editor.move_right();
    }
    for places in [bars, lines] {
        assert!(
            places[1..].is_sorted_by(|left, right| left < right),
            "{places:?}"
        );
    }
}

/// Selecting text replaces the caret, and an empty box still shows one.
#[test]
fn a_host_caret_gives_way_to_a_selection_and_shows_in_an_empty_box() {
    let mut editor = ui::ChatEditor::new(64).unwrap();
    let empty = labels("", Some(Feedback::from_chat(&editor, true)));
    assert!(empty.iter().any(|(drawn, _)| drawn == "|"), "{empty:?}");
    editor.set_text("Hi");
    assert_eq!(
        labels("Hi", Some(Feedback::from_chat(&editor, true))).len(),
        2
    );
    assert_eq!(
        labels("Hi", Some(Feedback::from_chat(&editor, false))).len(),
        1
    );
    editor.select_all();
    assert_eq!(
        labels("Hi", Some(Feedback::from_chat(&editor, true))).len(),
        1
    );
}

/// A form's own caret leaves a right-to-left entry where it was when the blink hid it.
#[test]
fn an_appended_caret_does_not_shift_right_to_left_text() {
    let font = mixed_font();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let painted = |caret: bool| {
        let json = serde_json::json!({ "namespace": "fixture", "screen": {
            "type": "edit_box", "size": [200, 100], "text_control": "value",
            "controls": [{ "value": {
                "type": "label", "text": "اب", "localize": false, "size": [200, 100],
                "#text_edit_selected": true, "#text_edit_caret": caret } }] } })
        .to_string();
        let (_, nodes) = paint_fixture(&font, metrics, &json);
        nodes
            .iter()
            .filter_map(|node| match node.visual() {
                UiVisual::Text { layout, .. } => Some(layout.glyphs().to_vec()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let (hidden, shown) = (painted(false), painted(true));
    assert_eq!(hidden.len(), 1);
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0], hidden[0]);
    assert_eq!(shown[1][0].codepoint, CARET_GLYPH);
}

/// Multiple input fields share label lookup but retain their own hit keys and positions.
#[test]
fn multiple_edits_keep_their_own_labels_and_caret_origins() {
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let controls: Vec<_> = (0..12).map(|index| serde_json::json!({
        format!("field{index}"): {
            "type":"edit_box", "size":[120,12], "text_control":"value",
            "anchor_from":"top_left", "anchor_to":"top_left", "offset":[index * 3, index * 12],
            "controls":[{"value":{"type":"label","text":"02","localize":false,"size":[120,12]}}]
        }
    })).collect();
    let screen = serde_json::json!({"namespace":"fixture","screen":{
        "type":"screen", "controls":controls
    }});
    let (frame, _) = paint_fixture(&fixture_font(), metrics, &screen.to_string());
    assert_eq!(frame.edit_texts.len(), 12);
    let left = |index| {
        frame
            .edit_texts
            .iter()
            .find(|edit| edit.key.ends_with(&format!("/field{index}")))
            .unwrap()
            .left
    };
    for index in 1..12 {
        assert!(left(index) > left(index - 1));
    }
}
