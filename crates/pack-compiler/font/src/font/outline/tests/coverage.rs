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
    let glyph = rasterize(&seven, 'H', 20).unwrap();
    assert!(glyph.alpha.iter().all(|&alpha| alpha == 0 || alpha == 255));
    let (_, _, ten) = source(assets::carriers::FONT_TEN);
    let glyph = rasterize(&ten, 'H', 20).unwrap();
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
                let original = rasterize(&font, codepoint, face.raster_em_pixels()).unwrap();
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
            let original = rasterize(&font, codepoint, face.raster_em_pixels()).unwrap();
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
    let glyph = rasterize(&font, 'A', em).unwrap();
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

/// A transparent sheet with a few opaque source pixels.
fn sheet(width: u32, height: u32, ink: &[(u32, u32)]) -> Vec<u8> {
    let mut image = image::RgbaImage::new(width, height);
    for &(x, y) in ink {
        image.put_pixel(x, y, image::Rgba([255; 4]));
    }
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

/// The null cell has ink, and a later provider repeats A at a different position.
fn bitmaps() -> assets::java_font::Files {
    let definition = serde_json::json!({"providers": [
        {"type":"bitmap", "file":"minecraft:font/letters.png", "ascent":7, "chars":["\0A"]},
        {"type":"bitmap", "file":"minecraft:font/accent.png", "height":12, "ascent":10, "chars":["ÁA"]},
        {"type":"bitmap", "file":"minecraft:font/other.png", "ascent":7, "chars":["Ω�"]},
    ]});
    assets::java_font::Files {
        providers: serde_json::to_vec(&definition).unwrap(),
        sheets: [
            (
                "minecraft:font/letters.png".into(),
                sheet(16, 8, &[(0, 0), (9, 1), (11, 1)]),
            ),
            (
                "minecraft:font/accent.png".into(),
                sheet(18, 12, &[(8, 11), (9, 0)]),
            ),
            (
                "minecraft:font/other.png".into(),
                sheet(16, 8, &[(2, 0), (8, 0)]),
            ),
        ]
        .into(),
    }
}

#[test]
fn java_cells_keep_exact_ink_and_unmapped_outline_glyphs_in_one_catalog() {
    let carrier = assets::carriers::FONT;
    let face = carrier.font_face.unwrap();
    let (path, bytes, font) = source(carrier);
    let manifest = assets::canonical_source_manifest_sha256(face.manifest);
    let java = JavaFont::parse(bitmaps(), face).unwrap();
    assert_eq!(java.glyphs.len(), 3);
    assert!(!java.glyphs.contains_key(&'\0'));
    let config = OutlineFontConfig {
        atlas_side: 2048,
        ..Default::default()
    };
    let compiled =
        compile_outline_with_overlay(&path, &bytes, manifest, config, Some(&java)).unwrap();
    let catalog = assets::RuntimeFontCatalog::decode(&compiled.bytes, manifest).unwrap();
    // A transparent space still draws a quad and must not split an ASCII batch.
    assert_latin_on_first_page(&catalog);
    let a = catalog.glyph('A').unwrap();
    let page = &catalog.pages()[usize::from(a.page)];
    assert!(page.source_path.starts_with("font/java-outline-"));
    let [left, top, right, bottom] = a.uv.map(usize::from);
    for y in top - 1..=bottom {
        for x in left - 1..=right {
            if x < left || x == right || y < top || y == bottom {
                assert_eq!(page.pixels.bytes()[y * page.width as usize + x], 0);
            }
        }
    }
    assert_eq!(a.bearing, [2, -12]);
    assert_eq!(a.advance_64, 10 * 64);
    assert_eq!(
        glyph_pixels(&catalog, 'A'),
        [255, 255, 0, 0, 255, 255].repeat(2)
    );
    let accent = catalog.glyph('Á').unwrap();
    assert_eq!(accent.bearing, [16, 2]);
    assert_eq!(accent.advance_64, 20 * 64);
    assert_eq!(glyph_pixels(&catalog, 'Á'), [255; 4]);
    assert_eq!(catalog.glyph('Ω').unwrap().bearing, [4, -14]);
    for ch in ['世', 'ب', 'Ж', ' ', REQUIRED_REPLACEMENT] {
        let original = rasterize(&font, ch, config.pixel_height).unwrap();
        let actual = catalog.glyph(ch).unwrap();
        assert_eq!(actual.advance_64, original.advance_64);
        assert_eq!(actual.bearing, original.bearing);
        assert_eq!(glyph_pixels(&catalog, ch), original.alpha.as_ref());
    }
}

#[test]
fn java_overlay_rejects_a_different_outline_raster_height() {
    let carrier = assets::carriers::FONT;
    let face = carrier.font_face.unwrap();
    let (path, bytes, _) = source(carrier);
    let manifest = assets::canonical_source_manifest_sha256(face.manifest);
    let java = JavaFont::parse(bitmaps(), face).unwrap();
    let config = OutlineFontConfig {
        pixel_height: face.raster_em_pixels() + 1,
        atlas_side: 2048,
        ..Default::default()
    };
    assert!(compile_outline_with_overlay(&path, &bytes, manifest, config, Some(&java)).is_err());
}

#[test]
fn bad_or_missing_java_sources_leave_no_partial_overlay() {
    let face = assets::carriers::FONT.font_face.unwrap();
    let mut missing = bitmaps();
    missing.sheets.pop_last();
    let mut corrupt = bitmaps();
    corrupt.sheets.values_mut().next_back().unwrap().clear();
    let mut broken_json = bitmaps();
    broken_json.providers.clear();
    for files in [missing, corrupt, broken_json] {
        assert!(JavaFont::parse(files, face).is_err());
    }
    for carrier in assets::carriers::CARRIERS {
        if carrier.name != assets::carriers::FONT.name
            && let Some(face) = carrier.font_face
        {
            assert!(JavaFont::parse(bitmaps(), face).is_err());
        }
    }
}
