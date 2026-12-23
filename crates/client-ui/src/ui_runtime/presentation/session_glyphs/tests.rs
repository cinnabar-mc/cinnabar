use std::sync::Arc;

use super::{FIRST_GLYPH_PAGE, SessionGlyphSheets, observe};
use crate::ui_runtime::presentation::{UiPresentationRuntime, nametag_atlas::GlyphPixels};

/// Builds distinct small rasters, so the atlas cannot hide insufficient capacity by deduplication.
fn cell(codepoint: char, index: usize) -> assets::CellGlyph {
    let mut rgba8 = vec![255; 16 * 16 * 4];
    rgba8[..8].copy_from_slice(&(index as u64).to_le_bytes());
    assets::CellGlyph {
        authored: false,
        codepoint,
        size: [16, 16],
        rgba8: rgba8.into(),
        bearing: [0, 0],
        advance_64: 16 * 64,
        draw_size_64: [16 * 64; 2],
    }
}

#[test]
fn complete_item_font_keeps_its_small_spacing_glyphs() {
    let mut cells: Vec<_> = (0..2000)
        .map(|index| cell(char::from_u32(0xe000 + index as u32).unwrap(), index))
        .collect();
    cells.push(assets::CellGlyph {
        authored: false,
        codepoint: '\u{f800}',
        size: [1, 1],
        rgba8: vec![255; 4].into(),
        bearing: [0, 0],
        advance_64: 16 * 64,
        draw_size_64: [64; 2],
    });
    let sheets = SessionGlyphSheets::with_named(cells, Default::default());
    assert_eq!(sheets.glyphs().len(), 2001);
    assert!(
        sheets
            .glyphs()
            .iter()
            .any(|glyph| glyph.metrics.codepoint == '\u{f800}')
    );
}

#[test]
fn admitted_item_font_retains_its_spacing_and_count_glyphs() {
    let Some(sheets) = crate::ui_runtime::presentation::forms::pack_harness::env_glyphs() else {
        eprintln!(
            "skipping admitted_item_font_retains_its_spacing_and_count_glyphs: missing CINNABAR_FORM_PACK_DIR fixture"
        );
        return;
    };
    let glyphs = sheets.glyphs();
    for codepoint in ['\u{e5ff}', '\u{f800}', '\u{f820}'] {
        assert!(
            glyphs
                .iter()
                .any(|glyph| glyph.metrics.codepoint == codepoint),
            "missing {codepoint:?} from {} packed glyphs",
            glyphs.len()
        );
    }
}

/// Named faces used to start a page each, so a few of them exhausted the session's pages.
#[test]
fn named_faces_share_the_default_font_page() {
    let shared = cell('\u{e000}', 0);
    let named = (1..20).map(|index| {
        let own = cell('\u{e001}', index);
        (format!("face{index}"), vec![shared.clone(), own])
    });
    let sheets = SessionGlyphSheets::with_named(vec![shared.clone()], named.collect());
    assert_eq!(sheets.pages.len(), 1);
    let uv = sheets.glyphs()[0].metrics.uv;
    for glyphs in sheets.named.values() {
        assert_eq!(glyphs.len(), 2);
        assert_eq!(glyphs[0].metrics.uv, uv);
        assert_ne!(glyphs[1].metrics.uv, uv);
    }
}

/// Name tags index a page's pixels with its reported size, which now varies.
#[test]
fn installed_pages_report_their_trimmed_dimensions() {
    let mut runtime = UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    let sheets = Arc::new(SessionGlyphSheets::new(vec![cell('\u{e000}', 3)]));
    observe(&mut runtime, Some(&sheets));
    let start = runtime.textures.dynamic_start();
    let glyph = *runtime.font.glyph('\u{e000}').unwrap();
    assert_eq!(usize::from(glyph.page), start + FIRST_GLYPH_PAGE);
    let page = runtime
        .session_glyphs
        .page(start, usize::from(glyph.page))
        .unwrap();
    assert_eq!([page.width, page.height], [256, 18]);
    let GlyphPixels::Rgba8(pixels) = page.pixels else {
        panic!("server glyphs keep their colors");
    };
    assert_eq!(pixels.len(), 256 * 18 * 4);
    let at = (usize::from(glyph.uv[1]) * 256 + usize::from(glyph.uv[0])) * 4;
    assert_eq!(pixels[at..at + 8], 3u64.to_le_bytes());
    assert!(
        runtime
            .session_glyphs
            .page(start, usize::from(glyph.page) + 1)
            .is_none()
    );
}

/// Packs with the same metrics share a font identity, so only the page can tell their art apart.
#[test]
fn equal_metrics_with_other_art_replace_the_page() {
    let mut runtime = UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    let [first, second] = [1, 2].map(|art| {
        let sheets = Arc::new(SessionGlyphSheets::new(vec![cell('\u{e000}', art)]));
        observe(&mut runtime, Some(&sheets));
        let page = runtime.textures.dynamic_start() + FIRST_GLYPH_PAGE;
        (
            runtime.font.identity(),
            runtime.textures.pages()[page].identity(),
        )
    });
    assert_eq!(first.0, second.0);
    assert_ne!(first.1, second.1);
}
