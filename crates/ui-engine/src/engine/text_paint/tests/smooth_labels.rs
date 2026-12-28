//! Native smooth label sizing and advance measurement.

use super::*;

/// A `smooth` face fixture with Noto Sans advances and line metrics.
fn smooth_font() -> (RuntimeFontCatalog, assets::carriers::FontFace) {
    // Noto Sans advances in thousandths of an em for the measured glyphs.
    let advances = [
        ('A', 639),
        ('J', 273),
        ('P', 605),
        ('R', 622),
        ('a', 561),
        ('c', 480),
        ('e', 564),
        ('h', 618),
        ('i', 258),
        ('j', 258),
        ('l', 258),
        ('n', 618),
        ('o', 605),
        ('r', 413),
        ('t', 361),
        ('u', 618),
        ('v', 508),
        ('\u{fffd}', 600),
    ];
    let em: u32 = 52;
    let pixels: Arc<[u8]> = vec![255; (em * em) as usize].into();
    let page = FontTexturePage {
        source_path: "font/smooth-label-fixture.png".into(),
        source_bytes: pixels.len() as u32,
        source_sha256: [3; 32],
        pixels_sha256: Sha256::digest(&pixels).into(),
        width: em,
        height: em,
        pixels: FontPixels::Coverage(pixels),
    };
    let profile = assets::carriers::FONT_SMOOTH.font_face.unwrap();
    let source = profile.line_metrics_at(em);
    let glyphs = advances
        .iter()
        .map(|&(codepoint, advance)| GlyphMetrics {
            codepoint,
            page: 0,
            uv: [0, 0, em as u16, em as u16],
            bearing: [0, -(source.ascent_64 as i16 / 64)],
            advance_64: (advance as u32 * source.em_64 / profile.units_per_em) as i16,
        })
        .collect::<Vec<_>>();
    let manifest = [4; 32];
    let bytes = encode_font_catalog(manifest, &glyphs, &[page]).unwrap();
    let face = RuntimeFontCatalog::decode(&bytes, manifest)
        .unwrap()
        .with_rendering(FontRendering::NativeSdf)
        .with_line_metrics(source)
        .unwrap();
    let font = fixture_font().with_named_font(profile.name, &face).unwrap();
    (font, profile)
}

/// Two ems fit at either DPI, even when a glyph texel spans multiple output pixels.
#[test]
fn smooth_multiline_capacity_is_independent_of_dpi() {
    let (font, profile) = smooth_font();
    let alias = profile.json_ui_alias.unwrap();
    let options = TextOptions {
        font_type: Some(alias.into()),
        ..Default::default()
    };
    let mut layouts = TextLayoutCache::new(4, 1 << 20);
    for (dpi, factor) in [(1.0, 1.0), (2.0, 1.0), (1.0, 8.0), (2.0, 8.0)] {
        let metrics = TextMetrics::for_gui_scale(DpiScale::new(dpi).unwrap(), 2.0);
        let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        for (height, lines) in [(16.0 * factor, 2), (16.0 * factor - 1.0, 1)] {
            let request = painted_label_request(
                metrics,
                "A\nA",
                [0.0, 0.0, 80.0 * factor * px, height * px],
                &font,
                factor,
                &options,
                TextAlign::Left,
                px,
            );
            assert_eq!(request.font.identity(), font.font_named(alias).identity());
            let layout = layouts.layout(request).unwrap();
            assert_eq!(layout.line_count(), lines, "DPI {dpi}, height {height}");
            assert_eq!(layout.ellipsized(), lines == 1);
            assert!(layout.size_64()[1] as f32 <= height * px * 64.0);
        }
    }
}

/// A `smooth` label measures with the installed smooth face, so a list sorted by that
/// face's widths stays sorted on screen.
#[test]
fn smooth_labels_measure_with_the_smooth_face_advances() {
    let (font, profile) = smooth_font();
    let alias = profile.json_ui_alias.unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    let options = TextOptions {
        font_type: Some(alias.into()),
        ..Default::default()
    };
    let mut layouts = TextLayoutCache::new(8, 1 << 20);
    let mut width = |text: &str| {
        let request = painted_label_request(
            metrics,
            text,
            [0.0, 0.0, 8000.0, 40.0],
            &font,
            1.0,
            &options,
            TextAlign::Left,
            px,
        );
        assert_eq!(
            request.font.identity(),
            font.font_named(alias).identity(),
            "{text} must lay out in the smooth face"
        );
        layouts.layout(request).unwrap().size_64()[0]
    };
    // By character count ProjectilePath is longer; by Noto Sans advances it is narrower.
    assert!(width("AutoReconnect") > width("ProjectilePath"));
    assert!(width("Java") < width("ProjectilePath"));
}

/// A plate sized `100%sm + 10px` leaves five GUI pixels on each side of right-aligned ink.
#[test]
fn smooth_labels_size_to_an_eight_gui_pixel_em_and_one_em_line_box() {
    let (font, profile) = smooth_font();
    let alias = profile.json_ui_alias.unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    let factor = 1.2_f32;
    let options = TextOptions {
        font_type: Some(alias.into()),
        ..Default::default()
    };
    let selected = font.font_named(alias);
    let source = selected.line_metrics().unwrap();
    let label = label_metrics(metrics, &font, selected, factor);
    let height_64 = f64::from(label.metrics.line_height_64) * f64::from(label.metrics.scale.get());
    let expected_em_64 = 8.0 * f64::from(factor) * f64::from(px) * 64.0;
    assert!(
        (height_64 - expected_em_64).abs() <= 1.0,
        "smooth line height {height_64}, expected {expected_em_64}"
    );
    let ascent = f64::from(source.ascent_64);
    let height = ascent + f64::from(source.descent_64);
    let baseline = f64::from(label.metrics.baseline_64) * f64::from(label.metrics.scale.get())
        / 64.0
        + f64::from(px);
    let expected_baseline =
        8.0 * f64::from(factor) * f64::from(px) * ascent / height + f64::from(px);
    assert!(
        (baseline - expected_baseline).abs() <= 0.05,
        "smooth baseline {baseline}, expected {expected_baseline}"
    );
    let mut layouts = TextLayoutCache::new(8, 1 << 20);
    let text = "AutoReconnect";
    let [measured, _] = Measure {
        layouts: &RefCell::new(&mut layouts),
        font: &font,
        metrics,
        px,
        translate: &|_| None,
    }
    .named_label(
        text,
        alias,
        None,
        None,
        LabelShape {
            scale: f64::from(factor),
            line_padding: 0.0,
            hide_hyphen: false,
            caret_line: false,
        },
    );
    let padding = 5.0 * px;
    let plate_width = (measured as f32 + 10.0) * px;
    let request = painted_label_request(
        metrics,
        text,
        [0.0, 0.0, plate_width - padding, 40.0],
        &font,
        factor,
        &options,
        TextAlign::Right,
        px,
    );
    let layout = layouts.layout(request).unwrap();
    let [left, _, right, _] = glyph_ink(layout.glyphs()).unwrap();
    assert_eq!([left, plate_width - right], [padding; 2]);
    let line_height = layout.size_64()[1];
    assert!(
        (f64::from(line_height) - expected_em_64).abs() <= 2.0,
        "smooth layout height {line_height}, expected {expected_em_64}"
    );
    let width = layout.glyphs().last().unwrap().pen_64[1] - layout.glyphs()[0].pen_64[0];
    let expected_width = 7.135 * expected_em_64;
    assert!(
        (f64::from(width) - expected_width).abs() <= 16.0,
        "smooth layout width {width}, expected {expected_width}"
    );
}

/// Sheet glyphs a smooth label draws through its fallback keep their default-font texel size.
#[test]
fn smooth_sheet_fallbacks_keep_default_texel_size() {
    let (font, profile) = smooth_font();
    let alias = profile.json_ui_alias.unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    let selected = font.font_named(alias);
    let source = selected.line_metrics().unwrap();
    let fallback_metrics = default_texel_fallback_metrics(source, true).unwrap();
    assert_eq!(fallback_metrics.em_64, FONT_INK_TEXELS * 64);

    let em: u32 = 26;
    let pixels: Arc<[u8]> = vec![255; (em * em) as usize].into();
    let page = FontTexturePage {
        source_path: "font/smooth-sheet-fallback.png".into(),
        source_bytes: pixels.len() as u32,
        source_sha256: [5; 32],
        pixels_sha256: Sha256::digest(&pixels).into(),
        width: em,
        height: em,
        pixels: FontPixels::Coverage(pixels),
    };
    let glyphs = [GlyphMetrics {
        codepoint: '\u{e100}',
        page: 0,
        uv: [0, 0, em as u16, em as u16],
        bearing: [0, -10],
        advance_64: em as i16 * 64,
    }];
    let manifest = [6; 32];
    let bytes = encode_font_catalog(manifest, &glyphs, &[page]).unwrap();
    let sheets = Arc::new(
        RuntimeFontCatalog::decode(&bytes, manifest)
            .unwrap()
            .with_rendering(FontRendering::NativeSdf)
            .with_line_metrics(fallback_metrics)
            .unwrap(),
    );
    let face = font
        .font_named(alias)
        .with_first_fallback(&|_| Some(Arc::clone(&sheets)));
    let catalog = fixture_font().with_named_font(profile.name, &face).unwrap();
    let options = TextOptions {
        font_type: Some(alias.into()),
        backup_font_type: Some(alias.into()),
        ..Default::default()
    };
    let mut layouts = TextLayoutCache::new(8, 1 << 20);
    let request = painted_label_request(
        metrics,
        "\u{e100}",
        [0.0, 0.0, 400.0, 40.0],
        &catalog,
        1.0,
        &options,
        TextAlign::Left,
        px,
    );
    assert_eq!(
        request.font.identity(),
        catalog.font_named(alias).identity(),
        "the sheet glyph must stay in the smooth face's fallback chain"
    );
    let layout = layouts.layout(request).unwrap();
    let glyph = &layout.glyphs()[0];
    assert_eq!(glyph.resolved_codepoint, '\u{e100}');
    let expected_advance = f64::from(em as i32 * 64) * f64::from(metrics.scale.get());
    let advance = f64::from(glyph.pen_64[1] - glyph.pen_64[0]);
    assert!(
        (advance - expected_advance).abs() <= 4.0,
        "smooth sheet fallback advance {advance}, expected {expected_advance}"
    );
}
