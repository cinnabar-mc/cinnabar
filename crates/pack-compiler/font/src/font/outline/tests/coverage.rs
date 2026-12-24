use super::*;

/// Reads a shipped face from its pinned manifest for coverage and raster regressions.
fn source(carrier: assets::carriers::Carrier) -> (std::path::PathBuf, Vec<u8>, Font) {
    let profile = carrier.font_face.unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(profile.manifest).unwrap();
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../assets/fonts")
        .join(manifest["font_file"].as_str().unwrap());
    let bytes = std::fs::read(&path).unwrap();
    let font = source::parse(&path, &bytes).unwrap();
    (path, bytes, font)
}

#[test]
fn shipped_faces_keep_their_native_stem_coverage() {
    let (_, _, seven) = source(assets::carriers::FONT_SEVEN);
    let glyph = rasterize(&seven, 'H', 20, GlyphAdvances::Source).unwrap();
    assert!(glyph.alpha.iter().all(|&alpha| alpha == 0 || alpha == 255));
    let (_, _, ten) = source(assets::carriers::FONT_TEN);
    let glyph = rasterize(&ten, 'H', 20, GlyphAdvances::Source).unwrap();
    assert!(glyph.alpha.iter().any(|&alpha| alpha > 0 && alpha < 255));
}

#[test]
fn complete_carriers_keep_every_mapped_scalar_and_styled_motd_letters() {
    for carrier in assets::carriers::CARRIERS
        .iter()
        .filter(|carrier| carrier.font_face.is_some_and(|face| !face.native_raster))
    {
        let (path, bytes, font) = source(*carrier);
        let face = carrier.font_face.unwrap();
        let manifest = assets::canonical_source_manifest_sha256(face.manifest);
        let compiled = compile_outline_font(
            &path,
            &bytes,
            manifest,
            OutlineFontConfig {
                pixel_height: face.raster_em_pixels(),
                atlas_side: 2048,
                synthesize_mathematical_letters: true,
                include_original_symbols: true,
                space_advance_64: face.space_advance_64(),
                ascii_bearing: face.ascii_bearing,
                ..OutlineFontConfig::default()
            },
        )
        .unwrap();
        let catalog = assets::RuntimeFontCatalog::decode(&compiled.bytes, manifest).unwrap();
        for &codepoint in font.chars().keys() {
            assert!(
                catalog.glyph(codepoint).is_some(),
                "{} missing U+{:04X}",
                face.name,
                codepoint as u32
            );
        }
        for glyph in catalog.glyphs() {
            assert_eq!(
                catalog.draws(glyph.codepoint),
                glyph_pixels(&catalog, glyph.codepoint)
                    .iter()
                    .any(|&alpha| alpha > 0),
                "{} U+{:04X}",
                face.name,
                glyph.codepoint as u32
            );
        }
        assert!(!catalog.draws(' '));
        assert!(catalog.draws('\u{a0}') && catalog.draws('\u{2002}'));
        assert!(catalog.glyph('\u{e000}').is_none());
        assert!(catalog.draws('\u{e000}'), "the replacement box");
        for codepoint in [
            '\u{2b50}',
            '\u{a000}',
            '\u{ac00}',
            '𝑩',
            '𝗦',
            '𝟭',
            symbols::BED_CODEPOINT,
        ] {
            assert!(
                catalog.glyph(codepoint).is_some(),
                "{} missing U+{:04X}",
                face.name,
                codepoint as u32
            );
        }
        let bed = catalog.glyph(symbols::BED_CODEPOINT).unwrap();
        assert!(bed.advance_64 > 0);
        let bed_pixels = glyph_pixels(&catalog, symbols::BED_CODEPOINT);
        assert!(bed_pixels.contains(&255));
        assert!(bed_pixels.contains(&0));
        assert_ne!(bed_pixels, glyph_pixels(&catalog, REQUIRED_REPLACEMENT));
        if let Some(advance) = face.space_advance_64() {
            assert_eq!(catalog.glyph(' ').unwrap().advance_64, advance);
            assert_eq!(catalog.glyph('\u{a0}').unwrap().advance_64, advance);
        }
        if let Some(bearing) = face.ascii_bearing {
            for codepoint in ['A', 'I', ')', '}'] {
                let original = rasterize(
                    &font,
                    codepoint,
                    face.raster_em_pixels(),
                    GlyphAdvances::Source,
                )
                .unwrap();
                let adjusted = catalog.glyph(codepoint).unwrap();
                assert_eq!(
                    adjusted.bearing[0],
                    original.bearing[0] + bearing.offset(codepoint)
                );
                assert_eq!(adjusted.advance_64, original.advance_64);
            }
        }
        assert!(catalog.glyphs().len() >= font.chars().len());
        assert!(catalog.pages().len() > 1);
        assert_latin_on_first_page(&catalog);
        for codepoint in ['A', 'é', 'Ω', 'Я'] {
            let original = rasterize(
                &font,
                codepoint,
                face.raster_em_pixels(),
                GlyphAdvances::Source,
            )
            .unwrap();
            let glyph = catalog.glyph(codepoint).unwrap();
            let page = &catalog.pages()[usize::from(glyph.page)];
            let pixels: Vec<_> = (glyph.uv[1]..glyph.uv[3])
                .flat_map(|y| {
                    let start = usize::from(y) * page.width as usize + usize::from(glyph.uv[0]);
                    page.pixels.bytes()[start..start + usize::from(glyph.uv[2] - glyph.uv[0])]
                        .iter()
                        .copied()
                })
                .collect();
            assert_eq!(pixels, original.alpha.as_ref(), "{} {codepoint}", face.name);
        }
    }
}

/// Returns the glyph's coverage pixels without the atlas shelf padding.
fn glyph_pixels(catalog: &assets::RuntimeFontCatalog, codepoint: char) -> Vec<u8> {
    let glyph = catalog.glyph(codepoint).unwrap();
    let page = &catalog.pages()[usize::from(glyph.page)];
    (glyph.uv[1]..glyph.uv[3])
        .flat_map(|y| {
            let start = usize::from(y) * page.width as usize + usize::from(glyph.uv[0]);
            page.pixels.bytes()[start..start + usize::from(glyph.uv[2] - glyph.uv[0])]
                .iter()
                .copied()
        })
        .collect()
}

#[test]
fn high_glyph_indices_remain_mapped_in_shipped_faces() {
    for carrier in [assets::carriers::FONT] {
        let (_, _, font) = source(carrier);
        for codepoint in ['\u{a95f}', '\u{aa5c}', '\u{aa5f}', '\u{a640}'] {
            assert_ne!(
                font.lookup_glyph_index(codepoint),
                0,
                "{} lost mapped U+{:04X}",
                carrier.name,
                codepoint as u32
            );
        }
    }
}

#[test]
fn source_advances_retain_fractional_atlas_texels() {
    let (_, _, font) = source(assets::carriers::FONT_TEN);
    let em = assets::carriers::FONT_TEN
        .font_face
        .unwrap()
        .raster_em_pixels();
    let metrics = font.metrics('A', em as f32);
    let glyph = rasterize(&font, 'A', em, GlyphAdvances::Source).unwrap();
    let quantum = 1.0 / FIXED_POINT_DENOMINATOR as f64;
    let advance = f64::from(glyph.advance_64) * quantum;
    assert!((advance - f64::from(metrics.advance_width)).abs() <= quantum / 2.0);
    assert_ne!(i64::from(glyph.advance_64) % FIXED_POINT_DENOMINATOR, 0);
}

/// Fails unless every printable ASCII and Latin-1 glyph is on page 0.
fn assert_latin_on_first_page(catalog: &assets::RuntimeFontCatalog) {
    for codepoint in (' '..='~').chain('\u{a0}'..='\u{ff}') {
        let glyph = catalog.glyph(codepoint).unwrap();
        assert_eq!(glyph.page, 0, "{codepoint:?}");
    }
}

/// Height-only packing put tall and short letters of one word on different pages.
#[test]
fn latin_glyphs_share_the_first_page_of_a_split_atlas() {
    let carrier = assets::carriers::FONT_SEVEN;
    let (path, bytes, _) = source(carrier);
    let manifest = assets::canonical_source_manifest_sha256(carrier.font_face.unwrap().manifest);
    let compiled = compile_outline_font(
        &path,
        &bytes,
        manifest,
        OutlineFontConfig {
            pixel_height: 20,
            atlas_side: 256,
            ..OutlineFontConfig::default()
        },
    )
    .unwrap();
    let catalog = assets::RuntimeFontCatalog::decode(&compiled.bytes, manifest).unwrap();
    assert!(catalog.pages().len() > 1);
    assert_latin_on_first_page(&catalog);
}
