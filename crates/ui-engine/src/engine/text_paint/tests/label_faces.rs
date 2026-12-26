//! Which face labels and edit boxes measure, paint and report when theirs lacks a character.

use super::*;

/// Draws `characters` with the metrics of `face`'s `0`.
fn drawing(face: &RuntimeFontCatalog, characters: &str) -> RuntimeFontCatalog {
    let glyphs: Vec<_> = characters
        .chars()
        .map(|codepoint| assets::SheetGlyph {
            metrics: GlyphMetrics {
                codepoint,
                ..*face.glyph('0').unwrap()
            },
            draw_size_64: [12 * 64, 16 * 64],
        })
        .collect();
    face.with_glyphs(&glyphs, |_| true)
}

/// Matched retail labels: a pixel face has no line feed and no named face has sheet glyphs, so
/// the whole label moves to its backup, or stays when the backup cannot draw it either.
#[test]
fn a_label_its_face_cannot_draw_uses_the_backup_face() {
    let ten = assets::carriers::FONT_TEN.font_face.unwrap();
    let smooth = assets::carriers::FONT_SMOOTH.font_face.unwrap();
    let font = drawing(&fixture_font(), "§☺\u{e100}")
        .with_named_font(ten.name, &native_font(26))
        .unwrap()
        .with_named_font(smooth.name, &native_font(26))
        .unwrap()
        .with_named_font("pack", &native_font(26))
        .unwrap()
        .with_named_font("heart", &drawing(&native_font(26), "♥"))
        .unwrap()
        .with_named_font(ui::mod_panel::FONT_NAME, &native_font(26))
        .unwrap()
        .with_named_font(ui::mod_panel::SANS_FONT_NAME, &native_font(26))
        .unwrap();
    let ten = ten.json_ui_alias.unwrap();
    let smooth = smooth.json_ui_alias.unwrap();
    for (text, primary, backup, expected) in [
        ("0", ten, None, ten),
        ("§l§c0§r", ten, None, ten),
        ("0§", ten, None, "default"),
        ("0\n0", ten, None, "default"),
        ("0\r\n0", ten, None, "default"),
        ("0\n", ten, None, "default"),
        ("0\n0", ten, Some("default"), "default"),
        ("0\n0", ten, Some("unavailable"), "default"),
        ("0\n0", ten, Some(smooth), smooth),
        ("0\n0", smooth, None, smooth),
        ("0☺", ten, None, "default"),
        ("0☺", ten, Some(smooth), ten),
        ("0☺", smooth, None, "default"),
        ("0☺", smooth, Some(ten), smooth),
        ("0♥", ten, None, ten),
        ("0♥", ten, Some("unavailable"), ten),
        ("0♥", smooth, None, smooth),
        ("0♥", ten, Some("heart"), "heart"),
        ("0♥", "default", Some("heart"), "heart"),
        ("\u{e100} 0", ten, None, "default"),
        ("\u{e100} 0", ten, Some(smooth), ten),
        ("\u{e100} 0", smooth, None, "default"),
        ("0 0\n0", "pack", None, "pack"),
        ("0☺", "pack", None, "default"),
        ("0♥", "pack", Some("heart"), "heart"),
        ("0♥", "pack", None, "pack"),
        ("\u{e100} 0", "pack", None, "default"),
        (
            "0\n☺",
            ui::mod_panel::FONT_NAME,
            None,
            ui::mod_panel::FONT_NAME,
        ),
        (
            "0\n☺",
            ui::mod_panel::SANS_FONT_NAME,
            None,
            ui::mod_panel::SANS_FONT_NAME,
        ),
    ] {
        assert_eq!(
            face_for_text(&font, text, primary, backup),
            expected,
            "{text:?} in {primary} with {backup:?}"
        );
    }
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let screen = |face: &str| {
        serde_json::json!({
            "namespace": "fixture",
            "screen": {"type":"button", "size":["100%c","100%c"], "controls":[
                {"caption":{"type":"label", "text":"00\n§l00", "localize":false, "font_type":face}}
            ]}
        })
        .to_string()
    };
    let painted = |face: &str| {
        let (frame, nodes) = paint_fixture(&font, metrics, &screen(face));
        let glyphs = nodes
            .iter()
            .find_map(|node| match node.visual() {
                UiVisual::Text { layout, .. } => Some(layout.glyphs().to_vec()),
                _ => None,
            })
            .unwrap();
        (frame.hits[0].rect, glyphs)
    };
    assert_eq!(painted(ten), painted("default"));
}

/// An edit box reports the face its translated text is painted in.
#[test]
fn a_localized_edit_label_reports_the_painted_face() {
    let ten = assets::carriers::FONT_TEN.font_face.unwrap();
    let font = fixture_font()
        .with_named_font(ten.name, &native_font(26))
        .unwrap();
    let alias = ten.json_ui_alias.unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let edit_font = |localize: bool| {
        let json = serde_json::json!({
            "namespace": "fixture",
            "screen": {
                "type": "edit_box", "size": [300, 100], "text_control": "value",
                "controls": [{"value": {
                    "type": "label", "text": "000", "localize": localize,
                    "size": [300, 100], "font_type": alias
                }}]
            }
        })
        .to_string();
        let (frame, _) = paint_fixture(&font, metrics, &json);
        let [edit] = frame.edit_texts.as_slice() else {
            panic!("one edit box");
        };
        edit.font.clone()
    };
    assert_eq!(edit_font(false).as_deref(), Some(alias));
    assert_eq!(edit_font(true), None);
}

/// Only the shipped substitute stands for a native face without a line feed.
#[test]
fn a_pack_face_named_like_the_substitute_keeps_its_lines() {
    let ten = assets::carriers::FONT_TEN.font_face.unwrap();
    let alias = ten.json_ui_alias.unwrap();
    let font = fixture_font()
        .with_named_font(ten.name, &native_font(26))
        .unwrap()
        .with_named_font(alias, &native_font(52))
        .unwrap();
    assert_eq!(face_for_text(&font, "0\n0", alias, None), alias);
    assert_eq!(face_for_text(&font, "0/", alias, None), "default");
}

/// A formatter that adds a line cannot move the painted text away from the face that sized the
/// label, placed it and described its edit box.
#[test]
fn a_formatted_label_paints_in_the_face_that_measured_it() {
    let ten = assets::carriers::FONT_TEN.font_face.unwrap();
    let font = fixture_font()
        .with_named_font(ten.name, &native_font(26))
        .unwrap();
    let alias = ten.json_ui_alias.unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let json = serde_json::json!({
        "namespace": "fixture",
        "screen": {
            "type": "edit_box", "size": [300, 100], "text_control": "value",
            "controls": [{"value": {
                "type": "label", "text": "0", "localize": false,
                "size": [300, 100], "font_type": alias
            }}]
        }
    })
    .to_string();
    let format = |_: &json_ui::DrawNode, text: &str| Some(format!("{text}\n{text}"));
    let (frame, nodes) = paint_fixture_selection(&font, metrics, &json, None, None, Some(&format));
    let layout = nodes
        .iter()
        .find_map(|node| match node.visual() {
            UiVisual::Text { layout, .. } => Some(layout),
            _ => None,
        })
        .unwrap();
    assert_eq!(layout.line_count(), 2);
    assert_eq!(frame.edit_texts[0].font.as_deref(), Some(alias));
    assert_eq!(layout.rendering(), font.font_named(alias).rendering());
}

/// The blinking caret sizes nothing, so it cannot move an edit box away from the face that
/// measured its text, translated or not.
#[test]
fn a_blinking_caret_keeps_the_edit_label_face() {
    let font = drawing(&fixture_font(), "_")
        .with_named_font("pack", &native_font(26))
        .unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let blink = |text: &str, localize: bool, caret: bool| {
        let json = serde_json::json!({
            "namespace": "fixture",
            "screen": {
                "type": "edit_box", "size": [300, 100], "text_control": "value",
                "controls": [{"value": {
                    "type": "label", "text": text, "localize": localize,
                    "size": [300, 100], "font_type": "pack", "#text_edit_caret": caret
                }}]
            }
        })
        .to_string();
        let (frame, nodes) = paint_fixture(&font, metrics, &json);
        let (glyphs, rendering) = nodes
            .iter()
            .find_map(|node| match node.visual() {
                UiVisual::Text { layout, .. } => Some((layout.glyphs().len(), layout.rendering())),
                _ => None,
            })
            .unwrap();
        (glyphs, rendering, frame.edit_texts[0].font.clone())
    };
    let pack = font.font_named("pack").rendering();
    for (text, localize) in [("00", false), ("000", true)] {
        let hidden = blink(text, localize, false);
        let shown = blink(text, localize, true);
        assert_eq!((hidden.1, hidden.2.as_deref()), (pack, Some("pack")));
        assert_eq!((shown.1, shown.2.as_deref()), (pack, Some("pack")));
        // The caret follows the translation rather than joining its key.
        assert_eq!(shown.0, hidden.0 + 1);
    }
    assert_eq!(blink("00", false, true).0, 3);
    // A typed underscore is text, and a caret alone draws in a face that has it.
    assert_eq!(blink("0_", false, true).2, None);
    assert_eq!(blink("", false, true).2, None);
}

/// An edit box that falls back to an installed `default` face hit-tests with that face.
#[test]
fn an_edit_label_reports_an_installed_default_face() {
    let font = fixture_font()
        .with_named_font("pack", &native_font(26))
        .unwrap()
        .with_named_font("default", &drawing(&native_font(52), "/"))
        .unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let (frame, nodes) = paint_edit_label(&font, metrics, 1.0, "pack", "0/");
    let edit = &frame.edit_texts[0];
    let layout = nodes
        .iter()
        .find_map(|node| match node.visual() {
            UiVisual::Text { layout, .. } => Some(layout),
            _ => None,
        })
        .unwrap();
    let spot = TextSpot {
        layout: None,
        field: (),
        bounds: rect(0.0, 0.0, 1.0, 1.0).unwrap(),
        left: edit.left,
        factor: edit.scale,
        effect_scale_1024: edit.effect_scale_1024,
        font: edit.font.clone(),
        letter_spacing_64: 0,
        metrics,
    };
    let measured = spot
        .text_layout(&mut TextLayoutCache::new(4, 1 << 20), &font, "0/")
        .unwrap();
    assert_eq!(
        measured.carets("0/").stop(1).x_64,
        layout.carets("0/").stop(1).x_64
    );
}

#[test]
fn a_measured_label_fitting_its_paint_rect_shapes_once() {
    let font = fixture_font();
    let metrics = TextMetrics::for_viewport([800, 600], DpiScale::new(1.0).unwrap(), Some(1));
    let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    let mut layouts = TextLayoutCache::new(4, 1 << 20);
    let text = "00";
    let extent = Measure {
        layouts: &RefCell::new(&mut layouts),
        font: &font,
        metrics,
        px,
        translate: &|_| None,
    }
    .wrapped(text, 80.0);
    let request = painted_label_request(
        metrics,
        text,
        [0., 0., 80. * px, extent[1] as f32 * px],
        &font,
        1.,
        &TextOptions::default(),
        TextAlign::Center,
        px,
    );
    let painted = layouts.layout(request).unwrap();
    assert_eq!(layouts.built_layout_count(), 1);
    let cold = TextLayoutCache::new(0, 0).layout(request).unwrap();
    assert_eq!(painted.key(), cold.key());
    assert_eq!(painted.glyphs(), cold.glyphs());
    assert_eq!(painted.size_64(), cold.size_64());
}
