//! Named startup and pack faces over session glyph sheets.

use super::*;

/// A server HUD label in a named outline face still draws built-in emoticons, in their own
/// colours and at the size a default-font label gives them.
#[test]
fn named_label_faces_draw_builtin_emoticons_like_the_default_font() {
    let face = (*independent_font(&[32]))
        .clone()
        .with_rendering(assets::FontRendering::NativeCoverage)
        .with_line_metrics(assets::FontLineMetrics {
            em_64: 40 * 64,
            ascent_64: 30 * 64,
            descent_64: 10 * 64,
        })
        .unwrap();
    let startup = Arc::new(
        independent_font(&[64])
            .with_named_font("MinecraftTen", &face)
            .unwrap(),
    );
    let mut presentation = UiPresentationRuntime::new(startup).unwrap();
    session_glyphs::observe(&mut presentation, Some(SessionGlyphSheets::builtin()));
    let emoticon = assets::emoticons::EmoticonList::builtin()
        .get("xbox_face_button_down")
        .unwrap();
    let text = emoticon.to_string();
    let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
        [1280, 720],
        ui::DpiScale::new(1.0).unwrap(),
        Some(2),
    );
    let mut drawn = Vec::new();
    for font_type in [None, Some("MinecraftTen")] {
        let options = json_ui::TextOptions {
            font_type: font_type.map(Into::into),
            backup_font_type: font_type.map(Into::into),
            ..Default::default()
        };
        let font = Arc::clone(&presentation.text.font);
        let request = ui_engine::engine::text_paint::painted_label_request(
            metrics,
            &text,
            [0.0, 0.0, 400.0, 40.0],
            &font,
            1.0,
            &options,
            json_ui::TextAlign::Left,
            metrics.scale.get() * ui::FONT_DESIGN_PIXEL_TEXELS as f32,
        );
        let layout = presentation.text.layouts.layout(request).unwrap();
        let glyph = &layout.glyphs()[0];
        assert_eq!(glyph.resolved_codepoint, emoticon, "{font_type:?}");
        assert_eq!(glyph.rendering, assets::FontRendering::Coverage);
        drawn.push([
            glyph.bounds_64[2] - glyph.bounds_64[0],
            glyph.bounds_64[3] - glyph.bounds_64[1],
        ]);
    }
    for side in 0..2 {
        assert!(
            (drawn[0][side] - drawn[1][side]).abs() <= 64,
            "named {:?} against default {:?}",
            drawn[1],
            drawn[0]
        );
    }
}

/// A pack sheet glyph a startup face lacks draws in that face ahead of its shipped fallback,
/// as it does in default-font labels.
#[test]
fn startup_faces_draw_pack_sheet_glyphs_before_their_shipped_fallback() {
    let icon = '\u{26cf}';
    let base = independent_font(&[64]);
    let line_metrics = assets::FontLineMetrics {
        em_64: 40 * 64,
        ascent_64: 30 * 64,
        descent_64: 10 * 64,
    };
    // The shipped fallback also maps the icon, but only as a blank cell on the base page.
    let blank = assets::SheetGlyph {
        metrics: GlyphMetrics {
            codepoint: icon,
            page: 0,
            uv: [0, 0, 8, 16],
            bearing: [0, -14],
            advance_64: 8 * 64,
        },
        draw_size_64: [8 * 64, 16 * 64],
    };
    let mut symbol = blank;
    symbol.metrics.codepoint = '≥';
    let mut space = blank;
    space.metrics.codepoint = '\u{3000}';
    let mut ideograph = blank;
    ideograph.metrics.codepoint = '中';
    let fallback = Arc::new(
        base.with_glyphs(&[blank, ideograph, symbol, space], |_| true)
            .with_line_metrics(line_metrics)
            .unwrap(),
    );
    let face = (*independent_font(&[32]))
        .clone()
        .with_line_metrics(line_metrics)
        .unwrap();
    let startup = Arc::new(
        base.with_named_face("smooth", &face, &Default::default(), Some(&fallback))
            .unwrap(),
    );
    let mut presentation = UiPresentationRuntime::new(startup).unwrap();
    let cell = assets::CellGlyph {
        authored: false,
        codepoint: icon,
        size: [8, 8],
        rgba8: vec![255; 8 * 8 * 4].into(),
        bearing: [0, 0],
        advance_64: 8 * 64,
        draw_size_64: [8 * 64, 8 * 64],
    };
    let empty = assets::CellGlyph {
        authored: false,
        codepoint: '中',
        size: [0, 0],
        rgba8: Arc::default(),
        bearing: [0, 0],
        advance_64: 0,
        draw_size_64: [0, 0],
    };
    let spacing = assets::CellGlyph {
        authored: false,
        codepoint: '≥',
        size: [0, 0],
        rgba8: Arc::default(),
        bearing: [0, 0],
        advance_64: 64,
        draw_size_64: [0, 0],
    };
    let spacer = assets::CellGlyph {
        authored: true,
        codepoint: '\u{2800}',
        ..spacing.clone()
    };
    let gap = assets::CellGlyph {
        codepoint: '\u{3000}',
        ..empty.clone()
    };
    let sheets = Arc::new(SessionGlyphSheets::new(vec![
        cell, empty, spacing, spacer, gap,
    ]));
    session_glyphs::observe(&mut presentation, Some(&sheets));
    let first_glyph_page =
        presentation.images.textures.dynamic_start() + ui_engine::pages::FIRST_GLYPH_PAGE;
    let (_, drawn) = presentation
        .text
        .font
        .font_named("smooth")
        .glyph_source(icon)
        .unwrap();
    assert_eq!(usize::from(drawn.page), first_glyph_page);
    let (_, fallback_glyph) = presentation
        .text
        .font
        .font_named("smooth")
        .glyph_source('中')
        .unwrap();
    let (_, mapped) = presentation
        .text
        .font
        .font_named("smooth")
        .glyph_source('≥')
        .unwrap();
    assert_eq!(mapped.advance_64, symbol.metrics.advance_64);
    let smooth = presentation.text.font.font_named("smooth");
    assert_eq!(
        smooth.glyph_source('\u{3000}').unwrap().1.advance_64,
        assets::texel_size_64(0, 1) as i16
    );
    assert_eq!(smooth.glyph_source('\u{3000}').unwrap().1.uv, [0; 4]);
    assert_eq!(smooth.glyph_source('\u{2800}').unwrap().1.advance_64, 64);
    assert_eq!(fallback_glyph.page, ideograph.metrics.page);
    assert_eq!(fallback_glyph.advance_64, ideograph.metrics.advance_64);
    assert_eq!(
        presentation.text.font.glyph(icon).map(|glyph| glyph.page),
        Some(drawn.page)
    );
}

/// A pack font named after the smooth face's family keeps its own glyphs.
#[test]
fn pack_font_named_noto_sans_is_not_shadowed_by_the_shipped_smooth_face() {
    let smooth = assets::carriers::FONT_SMOOTH.font_face.unwrap();
    let base = independent_font(&[64]);
    let startup = Arc::new(
        base.with_named_font(smooth.name, &independent_font(&[32]))
            .unwrap(),
    );
    let mut presentation = UiPresentationRuntime::new(startup).unwrap();
    let cell = assets::CellGlyph {
        authored: false,
        codepoint: 'A',
        size: [4, 4],
        rgba8: vec![200; 4 * 4 * 4].into(),
        bearing: [0, 0],
        advance_64: 4 * 64,
        draw_size_64: [4 * 64, 4 * 64],
    };
    let sheets = Arc::new(SessionGlyphSheets::with_named(
        Vec::new(),
        std::collections::BTreeMap::from([("Noto Sans".into(), vec![cell])]),
    ));
    session_glyphs::observe(&mut presentation, Some(&sheets));
    let first_glyph_page =
        presentation.images.textures.dynamic_start() + ui_engine::pages::FIRST_GLYPH_PAGE;
    let drawn = presentation
        .text
        .font
        .font_named("Noto Sans")
        .glyph('A')
        .unwrap();
    assert!(usize::from(drawn.page) >= first_glyph_page);
    assert_eq!(drawn.advance_64, 4 * 64);
}

/// Sheet glyphs a smooth label falls back to keep the default font's size, not 12-pixel
/// outline normalization.
#[test]
fn smooth_face_sheet_fallback_keeps_default_font_size() {
    let profile = assets::carriers::FONT_SMOOTH.font_face.unwrap();
    let face = (*independent_font(&[32]))
        .clone()
        .with_line_metrics(profile.line_metrics())
        .unwrap();
    let startup = Arc::new(
        independent_font(&[64])
            .with_named_font(profile.name, &face)
            .unwrap(),
    );
    let mut presentation = UiPresentationRuntime::new(startup).unwrap();
    let icon = '\u{e100}';
    let text = icon.to_string();
    let cell = assets::CellGlyph {
        authored: false,
        codepoint: icon,
        size: [8, 8],
        rgba8: vec![255; 8 * 8 * 4].into(),
        bearing: [0, 0],
        advance_64: 8 * 64,
        draw_size_64: [8 * 64, 8 * 64],
    };
    let sheets = Arc::new(SessionGlyphSheets::new(vec![cell]));
    session_glyphs::observe(&mut presentation, Some(&sheets));
    let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
        [1280, 720],
        ui::DpiScale::new(1.0).unwrap(),
        Some(2),
    );
    let mut advances = Vec::new();
    for font_type in [None, Some(profile.json_ui_alias.unwrap())] {
        let options = json_ui::TextOptions {
            font_type: font_type.map(Into::into),
            backup_font_type: font_type.map(Into::into),
            ..Default::default()
        };
        let font = Arc::clone(&presentation.text.font);
        let request = ui_engine::engine::text_paint::painted_label_request(
            metrics,
            &text,
            [0.0, 0.0, 400.0, 40.0],
            &font,
            1.0,
            &options,
            json_ui::TextAlign::Left,
            metrics.scale.get() * ui::FONT_DESIGN_PIXEL_TEXELS as f32,
        );
        if let Some(alias) = font_type {
            assert_eq!(
                request.font.identity(),
                font.font_named(alias).identity(),
                "the sheet glyph must stay in the smooth face's fallback chain"
            );
        }
        let layout = presentation.text.layouts.layout(request).unwrap();
        let glyph = &layout.glyphs()[0];
        assert_eq!(glyph.resolved_codepoint, icon, "{font_type:?}");
        advances.push(glyph.pen_64[1] - glyph.pen_64[0]);
    }
    assert!(
        (advances[0] - advances[1]).abs() <= 4,
        "default and smooth sheet fallback advances differ: {advances:?}"
    );
}
