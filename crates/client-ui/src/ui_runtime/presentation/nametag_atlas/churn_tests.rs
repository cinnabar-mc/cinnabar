use super::super::nametags::{
    MAX_PRESENTED_NAMETAGS, NametagAnchor, build_nametag_scene, style::style_scene, tests::anchor,
};
use super::eviction_tests::{full_atlas, seed_cell};
use super::*;
use std::cell::Cell;

#[test]
fn moving_a_warm_crowd_keeps_pixels_and_bounds_publication_allocations() {
    let font = ui_engine::test_support::fixture_font();
    let mut atlas = NametagAtlas::default();
    let mut layouts = TextLayoutCache::new(256, 1 << 20);
    let mut anchors: Vec<_> = (1..=MAX_PRESENTED_NAMETAGS)
        .map(|id| {
            let mut tag = anchor(&format!("Player {id}"));
            tag.runtime_id = id as u64;
            tag.view_depth = id as f32;
            tag
        })
        .collect();
    let style = ui::mod_presentation::NametagStyle {
        shadow: true,
        ..Default::default()
    };
    let mut build = |tags: &[NametagAnchor]| {
        let mut scene = build_nametag_scene(
            tags,
            Some(&style),
            &font,
            &mut layouts,
            &mut atlas,
            &|page| font_page(&font, page),
        );
        style_scene(&mut scene, &style, None);
        scene
    };
    let original = build(&anchors);
    let (_, single) = test_alloc::count(|| build(&anchors[..1]));
    for tag in &mut anchors {
        tag.position.x += 1.0;
    }
    let (moved, crowd) = test_alloc::count(|| build(&anchors));
    // The depth sorts may need scratch space, but line requests should not grow in stages.
    assert!(
        crowd <= single + 2,
        "{crowd} crowd allocations, {single} for one player"
    );
    assert!(Arc::ptr_eq(&original.atlas, &moved.atlas));
    assert_eq!(original.atlas_revision, moved.atlas_revision);
    assert_eq!(moved.labels.len(), anchors.len());
    assert_eq!(original.labels, moved.labels);
    let mut expected = original.records;
    for record in &mut expected {
        record.anchor[0] += 1.0;
    }
    assert_eq!(expected, moved.records);
}

#[test]
fn repeated_same_height_misses_do_not_replan_the_entire_atlas() {
    let mut atlas = NametagAtlas::default();
    let height = NAMETAG_ATLAS_SIDE / 32;
    for index in 0..32 {
        seed_cell(
            &mut atlas,
            format!("old {index}").into(),
            NAMETAG_ATLAS_SIDE,
            height,
        );
    }
    let requests: Vec<Arc<str>> = (0..32).map(|index| format!("new {index}").into()).collect();
    atlas.begin_frame(requests.iter());
    for (index, text) in requests.iter().enumerate() {
        let (reclaimed, allocations) =
            test_alloc::count(|| atlas.reclaim_shelf(Some([NAMETAG_ATLAS_SIDE, height])));
        assert!(reclaimed);
        if index > 0 {
            assert!(
                allocations <= 2,
                "reclaiming one row allocated {allocations} times"
            );
        }
        seed_cell(&mut atlas, Arc::clone(text), NAMETAG_ATLAS_SIDE, height);
        assert_eq!(
            atlas.cells[atlas.lines[text]].line.cell[1],
            index as u32 * height
        );
    }
    assert!(!atlas.reclaim_shelf(None));
    assert!(requests.iter().all(|text| atlas.lines.contains_key(text)));
}

#[test]
fn first_and_later_reclamations_protect_predicted_and_late_lines() {
    let mut atlas = full_atlas();
    let font = ui_engine::test_support::fixture_font();
    let mut layouts = TextLayoutCache::new(4, 1 << 20);
    let pages = |page| font_page(&font, page);
    let before = atlas.publish().0;
    let predicted = Arc::from("C");
    atlas.begin_frame(std::iter::once(&predicted));
    // B was admitted beyond the prediction before A needs a free slot.
    for name in ["B", "A", "unused 1"] {
        atlas
            .line(&name.into(), &font, &mut layouts, &pages)
            .unwrap();
    }
    // The second shelf's last hit arrived after the first eviction.
    assert!(!atlas.reclaim_shelf(None));
    let after = atlas.publish().0;
    for old in [&before[0], &before[2], &before[3]] {
        assert!(
            after
                .iter()
                .any(|cell| cell.cell == old.cell && Arc::ptr_eq(&cell.rgba8, &old.rgba8))
        );
    }
}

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
    atlas.prepare_frame(texts.iter(), false, &font, &mut layouts, &pages);
    let mut before = atlas.publish().0;
    assert!(
        atlas.cells.len() < texts.len(),
        "fixture must exhaust the atlas"
    );
    for tick in 1..=3 {
        texts[0] = format!("{}{}", "B".repeat(320), "§r".repeat(tick)).into();
        reads.set(0);
        atlas.prepare_frame(texts.iter(), false, &font, &mut layouts, &pages);
        let after = atlas.publish().0;
        assert_eq!(reads.get(), 320, "only the changed line samples its glyphs");
        assert_eq!(NametagAtlasRect::updates(&after, &before).count(), 1);
        before = after;
    }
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

#[test]
fn fragmented_names_repack_before_publication_and_keep_every_changing_suffix() {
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
