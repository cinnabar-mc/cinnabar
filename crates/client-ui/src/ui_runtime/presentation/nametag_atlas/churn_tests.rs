use super::super::nametags::{NametagAnchor, build_nametag_scene, tests::anchor};
use super::eviction_tests::seed_cell;
use super::*;
use std::cell::Cell;

#[test]
fn changing_one_line_in_a_full_atlas_rasterizes_only_that_line() {
    let font = tests::stem_font();
    let mut texts: Vec<Arc<str>> = (0..220)
        .map(|index| format!("{}{}", "A".repeat(320), "§r".repeat(index)).into())
        .collect();
    let reads = Cell::new(0);
    let pages = |page| {
        reads.set(reads.get() + 1);
        font_page(&font, page)
    };
    let mut layouts = TextLayoutCache::new(512, 8 << 20);
    let mut atlas = NametagAtlas::default();
    atlas.prepare_frame(&texts, false, &font, &mut layouts, &pages);
    let mut before = atlas.publish().0;
    assert!(
        atlas.cells.len() < texts.len(),
        "fixture must exhaust the atlas"
    );
    assert!(!atlas.reusable(&font), "missing lines still need a packing");
    for tick in 1..=3 {
        texts[0] = format!("{}{}", "B".repeat(320), "§r".repeat(tick)).into();
        reads.set(0);
        atlas.prepare_frame(&texts, false, &font, &mut layouts, &pages);
        let after = atlas.publish().0;
        assert_eq!(reads.get(), 320, "only the changed line samples its glyphs");
        assert_eq!(NametagAtlasRect::updates(&after, &before).count(), 1);
        before = after;
    }
}

/// Scenes compare atlases by revision, so every cell change must advance it and nothing else may.
#[test]
fn the_revision_advances_only_when_cells_change() {
    let font = tests::stem_font();
    let pages = |page| font_page(&font, page);
    let mut layouts = TextLayoutCache::new(8, 1 << 20);
    let mut atlas = NametagAtlas::default();
    let mut last = 0;
    let mut advances = |atlas: &mut NametagAtlas, text: &str| {
        let texts: [Arc<str>; 1] = [Arc::from(text)];
        atlas.prepare_frame(&texts, false, &font, &mut layouts, &pages);
        let (cells, revision) = atlas.publish();
        assert!(revision > last, "{text}: {revision} after {last}");
        last = revision;
        for _ in 0..3 {
            atlas.prepare_frame(&texts, false, &font, &mut layouts, &pages);
            let (steady, repeated) = atlas.publish();
            assert!(Arc::ptr_eq(&steady, &cells));
            assert_eq!(repeated, revision);
        }
    };
    advances(&mut atlas, "A");
    advances(&mut atlas, "B");
    atlas.repack();
    advances(&mut atlas, "B");
    atlas.set_palette(ui::FormattingPalette::from_globals(|_| {
        Some([0.0, 1.0, 0.0])
    }));
    advances(&mut atlas, "B");
    atlas.reset();
    advances(&mut atlas, "B");
}

#[test]
fn repacked_pixels_retire_when_the_font_or_palette_changes() {
    let font = tests::stem_font();
    let text = Arc::from("§cAA");
    let mut atlas = NametagAtlas::default();
    let mut layouts = TextLayoutCache::new(8, 1 << 20);
    let reads = Cell::new(0);
    let pages = |page| {
        reads.set(reads.get() + 1);
        font_page(&font, page)
    };
    atlas.line(&text, &font, &mut layouts, &pages).unwrap();
    let before = atlas.publish().0;
    atlas.repack();
    reads.set(0);
    atlas.line(&text, &font, &mut layouts, &pages).unwrap();
    assert_eq!(reads.get(), 0);
    assert!(Arc::ptr_eq(&before[0].rgba8, &atlas.publish().0[0].rgba8));

    atlas.repack();
    atlas.set_palette(ui::FormattingPalette::from_globals(|_| {
        Some([0.0, 1.0, 0.0])
    }));
    atlas.line(&text, &font, &mut layouts, &pages).unwrap();
    assert_eq!(reads.get(), 2);
    assert_ne!(before[0].rgba8, atlas.publish().0[0].rgba8);

    atlas.repack();
    atlas.reset();
    reads.set(0);
    atlas.line(&text, &font, &mut layouts, &pages).unwrap();
    assert_eq!(reads.get(), 2);
}

/// A full atlas whose short names pin a cell on every row, with one more name as wide as the
/// atlas that only a repacking can place.
fn fragmented_crowd() -> (RuntimeFontCatalog, NametagAtlas, Vec<NametagAnchor>) {
    let fixture = ui_engine::test_support::fixture_font();
    let mut wide = *fixture.glyph('0').unwrap();
    wide.codepoint = 'W';
    let font = fixture.with_glyphs(
        &[
            assets::SheetGlyph {
                metrics: *fixture.glyph('0').unwrap(),
                draw_size_64: [128 * 64, 36 * 64],
            },
            assets::SheetGlyph {
                metrics: wide,
                draw_size_64: [NAMETAG_ATLAS_SIDE * 64, 36 * 64],
            },
        ],
        |_| true,
    );
    let mut atlas = NametagAtlas::default();
    let mut anchors = Vec::new();
    for index in 0..32 {
        let mut tag = anchor(&format!("0{}", "§r".repeat(index)));
        tag.runtime_id = index as u64 + 1;
        tag.position.x = index as f32;
        seed_cell(&mut atlas, Arc::clone(&tag.lines[0]), 128, 36);
        seed_cell(
            &mut atlas,
            format!("unused {index}").into(),
            NAMETAG_ATLAS_SIDE - 128,
            64,
        );
        anchors.push(tag);
    }
    let mut wide = anchor("W");
    wide.runtime_id = 100;
    wide.position.x = 100.0;
    wide.view_depth = 2.0;
    anchors.push(wide);
    (font, atlas, anchors)
}

/// A crowd that fits only after a repacking is as settled as one that always fit.
#[test]
fn a_repacked_crowd_is_reused_while_its_order_holds() {
    let (font, mut atlas, mut anchors) = fragmented_crowd();
    let mut layouts = TextLayoutCache::new(64, 1 << 20);
    let reads = Cell::new(0);
    let pages = |page| {
        reads.set(reads.get() + 1);
        font_page(&font, page)
    };
    let mut build = |atlas: &mut NametagAtlas, anchors: &[NametagAnchor]| {
        reads.set(0);
        let scene = build_nametag_scene(anchors, None, &font, &mut layouts, atlas, &pages);
        assert_eq!(scene.labels.len(), anchors.len());
        (scene, reads.get())
    };
    let (packed, _) = build(&mut atlas, &anchors);
    assert!(atlas.previous.is_some(), "fixture must repack");
    for _ in 0..3 {
        assert!(atlas.reusable(&font));
        let (again, sampled) = build(&mut atlas, &anchors);
        assert_eq!(again, packed);
        assert_eq!(sampled, 0);
    }
    // A changed name still packs and publishes.
    anchors.last_mut().unwrap().lines = vec![Arc::from("W§r")].into();
    let (changed, _) = build(&mut atlas, &anchors);
    assert_ne!(changed.atlas_revision, packed.atlas_revision);
    assert!(atlas.reusable(&font));
}

#[test]
fn fragmented_names_repack_before_publication_and_keep_every_changing_suffix() {
    let (font, mut atlas, mut anchors) = fragmented_crowd();
    let mut layouts = TextLayoutCache::new(64, 1 << 20);
    for tick in 0..32 {
        anchors.last_mut().unwrap().lines =
            vec![Arc::from(format!("W{}", "§r".repeat(tick)))].into();
        let scene = build_nametag_scene(&anchors, None, &font, &mut layouts, &mut atlas, &|page| {
            font_page(&font, page)
        });
        assert_eq!(
            scene
                .records
                .iter()
                .filter(|record| record.text != 0)
                .count(),
            anchors.len(),
            "tick {tick}"
        );
        assert_eq!(scene.labels.len(), anchors.len());
        assert!(scene.records.iter().all(|record| record.line_lift == 0.0));
    }
}

#[test]
fn stable_order_reuses_pinned_lines_until_reset() {
    let font = tests::stem_font();
    let pages = |page| font_page(&font, page);
    let mut atlas = NametagAtlas::default();
    let mut layouts = TextLayoutCache::new(32, 1 << 20);
    let texts: [Arc<str>; 2] = ["A".into(), "§lA".into()];
    atlas.prepare_frame(&texts, false, &font, &mut layouts, &pages);
    let first = atlas.prepared_lines.clone();
    assert_eq!(first.len(), 2);
    for _ in 0..2 {
        for (index, text) in texts.iter().enumerate() {
            assert_eq!(
                atlas.line(text, &font, &mut layouts, &pages),
                Some(first[index])
            );
        }
        atlas.prepare_frame(&texts, false, &font, &mut layouts, &pages);
        assert_eq!(atlas.prepared_lines, first);
    }
    atlas.reset();
    assert!(atlas.prepared_lines.is_empty());
}
