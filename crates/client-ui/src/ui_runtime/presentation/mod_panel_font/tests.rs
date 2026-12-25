use assets::{FontPixels, FontTexturePage, GlyphMetrics, RuntimeFontCatalog, encode_font_catalog};
use sha2::{Digest, Sha256};

use super::*;
use crate::ui_runtime::presentation::SessionGlyphSheets;
use ui_engine::test_support::fixture_font;

/// Supplies the ordinary RGBA atlas used by late-font replacement tests.
fn private_font(marker: u8) -> Arc<RuntimeFontCatalog> {
    private_font_page(marker, UI_LOCAL_FONT_PAGE_SIDE, false)
}

/// Makes a bounded synthetic font with the requested texture layout.
fn private_font_page(marker: u8, side: u32, coverage: bool) -> Arc<RuntimeFontCatalog> {
    let bytes = vec![marker; side as usize * side as usize * if coverage { 1 } else { 4 }]
        .into_boxed_slice();
    let page = FontTexturePage {
        source_path: "font/private-font-fixture.png".into(),
        source_bytes: 1,
        source_sha256: [marker; 32],
        pixels_sha256: Sha256::digest(&bytes).into(),
        width: side,
        height: side,
        pixels: if coverage {
            FontPixels::Coverage(bytes.into())
        } else {
            FontPixels::Rgba8(bytes.into())
        },
    };
    let metrics = GlyphMetrics {
        codepoint: 'A',
        page: 0,
        uv: [0, 0, 4, 8],
        bearing: [0, 0],
        advance_64: 6 * 64,
    };
    let bytes = encode_font_catalog([marker; 32], &[metrics], &[page]).unwrap();
    let font = RuntimeFontCatalog::decode(&bytes, [marker; 32])
        .unwrap()
        .with_linear_sampling();
    Arc::new(font.with_glyphs(
        &[SheetGlyph {
            metrics,
            draw_size_64: [2 * 64, 4 * 64],
        }],
        |_| true,
    ))
}

/// Text and icons share one atlas and must fit the same limit used by rasterization.
#[test]
fn expanded_private_font_installs_without_reallocating_and_rejects_overflow() {
    let source = private_font_page(41, UI_LOCAL_ICON_FONT_PAGE_SIDE, true);
    let metrics = *source.glyph('A').unwrap();
    let font = |count| {
        let glyphs: Vec<_> = (0..count)
            .map(|index| SheetGlyph {
                metrics: GlyphMetrics {
                    codepoint: char::from_u32(0x20 + index as u32).unwrap(),
                    ..metrics
                },
                draw_size_64: [2 * 64, 4 * 64],
            })
            .collect();
        Arc::new(source.with_glyphs(&glyphs, |_| true))
    };
    let mut runtime = UiPresentationRuntime::new(fixture_font()).unwrap();
    let budget = runtime.images.textures.plan().bytes();
    let source = font(ui::mod_panel::MAX_FONT_GLYPHS);
    runtime
        .set_mod_panel_font(Some(Arc::clone(&source)))
        .unwrap();
    assert_eq!(runtime.images.textures.plan().bytes(), budget);
    assert_eq!(
        runtime
            .text
            .font
            .font_named(ui::mod_panel::FONT_NAME)
            .glyphs()
            .len(),
        ui::mod_panel::MAX_FONT_GLYPHS
    );
    let installed = Arc::clone(&runtime.images.textures);
    runtime.set_mod_panel_font(Some(source)).unwrap();
    assert!(Arc::ptr_eq(&runtime.images.textures, &installed));
    assert!(
        runtime
            .set_mod_panel_font(Some(font(ui::mod_panel::MAX_FONT_GLYPHS + 1)))
            .is_err()
    );
    assert!(Arc::ptr_eq(&runtime.images.textures, &installed));
}

/// Dense coverage can replace and unload from the same slot without moving game or server pages.
#[test]
fn dense_private_coverage_replaces_one_slot_with_the_same_byte_budget() {
    let mut runtime = UiPresentationRuntime::new(fixture_font()).unwrap();
    let before = runtime.images.textures.clone();
    let font = private_font_page(19, UI_LOCAL_ICON_FONT_PAGE_SIDE, true);
    runtime.set_mod_panel_font(Some(font)).unwrap();
    let target = before.dynamic_start() + UI_LOCAL_FONT_PAGE_OFFSET;
    assert_eq!(
        runtime.images.textures.plan().bytes(),
        before.plan().bytes()
    );
    assert_eq!(
        runtime.images.textures.fixed_budget_bytes(),
        before.fixed_budget_bytes()
    );
    assert_eq!(
        runtime.images.textures.static_identity(),
        before.static_identity()
    );
    for (index, (old, new)) in before
        .pages()
        .iter()
        .zip(runtime.images.textures.pages())
        .enumerate()
    {
        if index != target {
            assert_eq!(old.identity(), new.identity());
        }
    }
    let installed = runtime.images.textures.clone();
    assert!(
        runtime
            .set_mod_panel_font(Some(private_font_page(
                21,
                UI_LOCAL_ICON_FONT_PAGE_SIDE,
                false
            )))
            .is_err()
    );
    assert!(Arc::ptr_eq(&runtime.images.textures, &installed));
    runtime.set_mod_panel_font(None).unwrap();
    assert_eq!(runtime.images.textures.identity(), before.identity());
}

#[test]
fn late_font_replaces_one_page_without_reallocating_static_or_server_slots() {
    let base = fixture_font();
    let mut runtime = UiPresentationRuntime::new(Arc::clone(&base)).unwrap();
    let textures = runtime.images.textures.clone();
    let built_in = Arc::clone(&runtime.text.base_font);
    let font = private_font(19);
    runtime.set_mod_panel_font(Some(font.clone())).unwrap();
    let target = textures.dynamic_start() + UI_LOCAL_FONT_PAGE_OFFSET;
    assert_eq!(
        runtime.images.textures.static_identity(),
        textures.static_identity()
    );
    assert_eq!(runtime.images.textures.plan(), textures.plan());
    assert_eq!(
        runtime.images.textures.pages().len(),
        textures.pages().len()
    );
    let changed = runtime
        .images
        .textures
        .pages()
        .iter()
        .zip(textures.pages())
        .enumerate()
        .filter_map(|(index, (current, old))| {
            (current.identity() != old.identity()).then_some(index)
        })
        .collect::<Vec<_>>();
    assert_eq!(changed, [target]);
    assert_eq!(runtime.text.font.glyphs(), base.glyphs());
    let alias = runtime.text.font.font_named(ui::mod_panel::FONT_NAME);
    assert_eq!(usize::from(alias.glyph('A').unwrap().page), target);
    assert_eq!(alias.draw_size_64('A'), font.draw_size_64('A'));
    assert!(alias.linear_sampling());
    assert!(!runtime.text.font.linear_sampling());
    let installed = runtime.images.textures.clone();
    runtime.set_mod_panel_font(Some(font)).unwrap();
    assert!(Arc::ptr_eq(&runtime.images.textures, &installed));
    runtime.set_mod_panel_font(None).unwrap();
    assert_eq!(runtime.images.textures.identity(), textures.identity());
    assert_eq!(runtime.text.font.identity(), built_in.identity());
    assert!(Arc::ptr_eq(&runtime.text.base_font, &built_in));
}

#[test]
fn late_font_and_unload_keep_live_server_glyphs_and_other_named_fonts() {
    let mut runtime = UiPresentationRuntime::new(fixture_font()).unwrap();
    let cell = assets::CellGlyph {
        authored: false,
        codepoint: 'A',
        size: [3, 4],
        bearing: [0, 0],
        advance_64: 4 * 64,
        draw_size_64: [3 * 64, 4 * 64],
        rgba8: vec![255; 3 * 4 * 4].into(),
    };
    let sheets = Arc::new(SessionGlyphSheets::with_named(
        vec![cell.clone()],
        std::collections::BTreeMap::from([
            ("server-font".into(), vec![cell.clone()]),
            (ui::mod_panel::FONT_NAME.into(), vec![cell]),
        ]),
    ));
    session_glyphs::observe(&mut runtime, Some(&sheets));
    let default = *runtime.text.font.glyph('A').unwrap();
    let server = runtime.text.font.font_named("server-font").identity();
    let overridden = runtime
        .text
        .font
        .font_named(ui::mod_panel::FONT_NAME)
        .identity();
    let page = runtime.images.session_glyphs.pages[0].clone();
    runtime.set_mod_panel_font(Some(private_font(23))).unwrap();
    assert_eq!(*runtime.text.font.glyph('A').unwrap(), default);
    assert_eq!(
        runtime.text.font.font_named("server-font").identity(),
        server
    );
    assert_ne!(
        runtime
            .text
            .font
            .font_named(ui::mod_panel::FONT_NAME)
            .identity(),
        overridden
    );
    assert_eq!(
        runtime.images.session_glyphs.pages[0].identity(),
        page.identity()
    );
    session_glyphs::observe(&mut runtime, None);
    assert!(
        runtime
            .text
            .font
            .named_fonts()
            .contains_key(ui::mod_panel::FONT_NAME)
    );
    session_glyphs::observe(&mut runtime, Some(&sheets));
    runtime.set_mod_panel_font(None).unwrap();
    assert_eq!(*runtime.text.font.glyph('A').unwrap(), default);
    assert_eq!(
        runtime.text.font.font_named("server-font").identity(),
        server
    );
    assert_eq!(
        runtime
            .text
            .font
            .font_named(ui::mod_panel::FONT_NAME)
            .identity(),
        overridden
    );
}

/// A label never draws a server font the panel's replaces, so its glyphs stop counting as ink.
#[test]
fn a_replaced_server_font_draws_nothing_until_the_panel_font_unloads() {
    let mut runtime = UiPresentationRuntime::new(fixture_font()).unwrap();
    let space = |side: u32| assets::CellGlyph {
        authored: false,
        codepoint: '\u{2002}',
        size: [side; 2],
        bearing: [0, 0],
        advance_64: 4 * 64,
        draw_size_64: [side * 64; 2],
        rgba8: vec![255; (side * side * 4) as usize].into(),
    };
    let named = [(ui::mod_panel::FONT_NAME.to_owned(), vec![space(3)])].into();
    let sheets = Arc::new(SessionGlyphSheets::with_named(vec![space(0)], named));
    session_glyphs::observe(&mut runtime, Some(&sheets));
    for (font, draws) in [(None, true), (Some(private_font(29)), false), (None, true)] {
        runtime.set_mod_panel_font(font).unwrap();
        assert_eq!(runtime.installed_font_draws('\u{2002}'), draws);
    }
}

#[test]
fn invalid_late_font_retains_the_installed_catalog_and_pixels() {
    let mut runtime = UiPresentationRuntime::new(fixture_font()).unwrap();
    runtime.set_mod_panel_font(Some(private_font(37))).unwrap();
    let font = runtime.text.font.clone();
    let textures = runtime.images.textures.clone();
    assert!(runtime.set_mod_panel_font(Some(fixture_font())).is_err());
    let source = private_font(41);
    let mut metrics = *source.glyph('A').unwrap();
    metrics.uv = [2, 2, 1, 1];
    let invalid = Arc::new(source.with_glyphs(
        &[SheetGlyph {
            metrics,
            draw_size_64: [1; 2],
        }],
        |_| true,
    ));
    assert!(runtime.set_mod_panel_font(Some(invalid)).is_err());
    assert!(Arc::ptr_eq(&runtime.text.font, &font));
    assert!(Arc::ptr_eq(&runtime.images.textures, &textures));
}
