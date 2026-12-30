use super::*;

/// Applying new roster publications updates both surfaces, including expired positive answers.
#[test]
fn badge_follows_roster_answers_expiry_and_display_setting() {
    let mut roster = crate::ui_runtime::player_roster::PlayerRoster::default();
    roster.set_entries(vec![("ExamplePlayer".into(), "11".into(), [0; 16])]);
    let mut tag = anchor("ExamplePlayer");
    for (reported, show) in [(true, true), (true, false), (true, true), (false, true)] {
        roster.set_show_badges(show);
        roster.set_cinnabar(Arc::new(if reported {
            HashSet::from(["11".to_owned()])
        } else {
            HashSet::new()
        }));
        tag.set_badge(roster.badge("11", &[0; 16]), 0);
        assert_eq!(roster.rows()[0].badge.is_some(), reported && show);
        assert_eq!(
            scene(std::slice::from_ref(&tag)).records.len(),
            if reported && show { 3 } else { 2 }
        );
    }
}

/// The gem occupies one glyph-height square plus the font's ordinary one-pixel gap.
#[test]
fn badge_widens_the_shared_plate_and_centers_beside_glyphs() {
    let plain = scene(&[anchor("ExamplePlayer\n20")]);
    let mut tag = anchor("ExamplePlayer\n20");
    tag.set_badge(Some(Badge::Gem), 0);
    let badged = scene(&[tag]);
    let size = ui::FONT_INK_TEXELS as f32 / FONT_DESIGN_PIXEL_TEXELS as f32;
    let advance = size + 1.0;
    let old_width = plain.records[0].rect[2] - plain.records[0].rect[0];
    let new_width = badged.records[0].rect[2] - badged.records[0].rect[0];
    assert!((new_width - old_width - advance).abs() <= 1.0);
    assert_eq!(plain.records[2].rect, badged.records[2].rect);
    let text = &badged.records[1];
    let gem = &badged.records[3];
    assert_eq!(gem.rect[2] - gem.rect[0], size);
    assert_eq!((gem.rect[1] + gem.rect[3]) / 2.0, size / 2.0);
    assert_eq!(text.rect[0] - gem.rect[2], 1.0);
    assert_eq!(gem.rect[0], badged.records[0].rect[0] + 1.0);
    assert_eq!(badged.records.len(), plain.records.len() + 1);
}

/// A shorter, lower glyph uses its actual bounds rather than the padded line cell's height.
#[test]
fn badge_tracks_the_fonts_glyph_height_and_vertical_position() {
    let fixture = ui_engine::test_support::fixture_font();
    let mut glyphs = fixture.glyphs().to_vec();
    for glyph in &mut glyphs {
        glyph.uv[3] = glyph.uv[1] + 4;
        glyph.bearing[1] = -6;
    }
    let identity = [9; 32];
    let bytes = assets::encode_font_catalog(identity, &glyphs, fixture.pages()).unwrap();
    let font = RuntimeFontCatalog::decode(&bytes, identity).unwrap();
    let mut tag = anchor("ExamplePlayer");
    tag.set_badge(Some(Badge::Gem), 0);
    let scene = scene_with_font(&[tag], &font);
    let gem = scene.records[2];
    assert_eq!([gem.rect[1], gem.rect[3]], [4.0, 6.0]);
    assert_eq!(gem.rect[2] - gem.rect[0], 2.0);
    assert_eq!(scene.records[1].rect[0] - gem.rect[2], 1.0);
}

/// The gem gets the same through-wall, depth-tested, sneak and cosmetic opacity passes as text.
#[test]
fn badge_shares_text_visibility_and_opacity() {
    for sneaking in [false, true] {
        let mut tag = anchor("ExamplePlayer");
        tag.set_badge(Some(Badge::Gem), 0);
        tag.depth_tested = sneaking;
        tag.sneaking = sneaking;
        tag.text_alpha = if sneaking { DIM_TEXT_ALPHA } else { 1.0 };
        let mut scene = scene(&[tag]);
        let style = ui::mod_presentation::NametagStyle {
            opacity: 0.4,
            ..Default::default()
        };
        style_scene(&mut scene, &style, None);
        let glyphs: Vec<_> = scene
            .records
            .iter()
            .filter(|record| record.text == 1)
            .collect();
        for pair in glyphs.as_chunks::<2>().0 {
            assert_eq!(pair[0].color[3], pair[1].color[3]);
            assert_eq!(pair[0].depth_tested, pair[1].depth_tested);
            assert_eq!(pair[0].anchor, pair[1].anchor);
            assert_eq!(pair[0].line_lift, pair[1].line_lift);
            assert_eq!(pair[0].rect[1], pair[1].rect[1]);
        }
        assert_eq!(glyphs.len(), 2);
    }
}

/// A contributor's badge takes the gem's place and draws its own frame of the pinned sheet.
#[test]
fn contributor_badge_replaces_the_gem_and_sparkles() {
    use ui_screens::contributor_badge::FRAMES;
    let mut tag = anchor("ExamplePlayer");
    tag.set_badge(Some(Badge::Gem), 0);
    let plain = scene(std::slice::from_ref(&tag));
    let gem = plain.records[2];
    let side = gem.uv[2] - gem.uv[0];
    let mut shown = vec![gem.uv];
    for frame in 0..FRAMES {
        tag.set_badge(Some(Badge::Contributor), frame);
        let own = scene(std::slice::from_ref(&tag));
        assert_eq!(own.records[..2], plain.records[..2]);
        let badge = own.records[2];
        assert_eq!(
            NametagRecord {
                uv: gem.uv,
                ..badge
            },
            gem
        );
        let left = gem.uv[0] + side * (frame + 1) as f32;
        assert_eq!(badge.uv, [left, gem.uv[1], left + side, gem.uv[3]]);
        assert!(!shown.contains(&badge.uv));
        shown.push(badge.uv);
    }
    for frame in [FRAMES, u32::MAX] {
        tag.set_badge(Some(Badge::Contributor), frame);
        let badge = scene(std::slice::from_ref(&tag)).records[2];
        assert_eq!(badge.uv, shown[1], "a frame past the sheet rests");
        tag.set_badge(Some(Badge::Unverified), frame);
        let grey = scene(std::slice::from_ref(&tag)).records[2];
        let left = gem.uv[0] + side * (FRAMES + 1) as f32;
        assert_eq!(grey.uv, [left, gem.uv[1], left + side, gem.uv[3]]);
        assert!(!shown.contains(&grey.uv));
    }
    tag.set_badge(None, 0);
    assert_eq!(scene(&[tag]).records.len(), 2, "no badge, no sparkle");
}

/// A player whose build turns out unverified must lose the red gem at once, while a sparkle no
/// tag draws must not republish the crowd.
#[test]
fn a_published_scene_follows_the_badge_but_no_unseen_sparkle() {
    let mut runtime =
        super::super::super::UiPresentationRuntime::new(ui_engine::test_support::fixture_font())
            .unwrap();
    let mut publish = |badge, sparkle, revision| {
        let mut tag = anchor("ExamplePlayer");
        tag.set_badge(badge, sparkle);
        runtime.set_nametag_anchors(vec![tag]);
        runtime.nametag_scene_if_changed(revision)
    };
    let gem = publish(Some(Badge::Gem), 0, None).unwrap();
    let revision = Some(gem.atlas_revision);
    assert!(publish(Some(Badge::Gem), 1, revision).is_none());
    let grey = publish(Some(Badge::Unverified), 1, revision).unwrap();
    assert_eq!(grey.records.len(), gem.records.len());
    assert_ne!(grey.records, gem.records);
    assert_eq!(grey.atlas_revision, gem.atlas_revision);
    assert!(publish(Some(Badge::Unverified), 2, revision).is_none());
    let resting = publish(Some(Badge::Contributor), 0, revision).unwrap();
    let sparkling = publish(Some(Badge::Contributor), 1, revision).unwrap();
    assert_ne!(resting.records, sparkling.records);
    assert!(publish(Some(Badge::Contributor), 1, revision).is_none());
    assert_eq!(publish(Some(Badge::Gem), 1, revision).unwrap(), gem);
}

/// Badged tags must still respect the shared GPU draw-record limit for either depth policy.
#[test]
fn badge_records_fit_the_scene_budget() {
    for sneaking in [false, true] {
        let mut tag = anchor("ExamplePlayer");
        tag.set_badge(Some(Badge::Gem), 0);
        tag.depth_tested = sneaking;
        tag.sneaking = sneaking;
        let scene = scene(&vec![tag; MAX_NAMETAG_RECORDS]);
        let per_tag = 3;
        assert_eq!(scene.records.len(), MAX_NAMETAG_RECORDS / per_tag * per_tag);
    }
}

/// Badge display reuses the existing scene buffers' allocation count after atlas warmup.
#[test]
fn badge_adds_no_frame_allocations_or_atlas_uploads() {
    let font = ui_engine::test_support::fixture_font();
    let mut layouts = TextLayoutCache::new(8, 1 << 20);
    let mut atlas = NametagAtlas::default();
    let mut tag = anchor("ExamplePlayer");
    tag.set_badge(Some(Badge::Gem), 0);
    let build = |tag: &NametagAnchor, layouts: &mut TextLayoutCache, atlas: &mut NametagAtlas| {
        build_nametag_scene(
            std::slice::from_ref(tag),
            None,
            &font,
            layouts,
            atlas,
            &|page| super::super::super::nametag_atlas::font_page(&font, page),
        )
    };
    let warm = build(&tag, &mut layouts, &mut atlas);
    let (badged, badged_allocs) = test_alloc::count(|| build(&tag, &mut layouts, &mut atlas));
    assert!(Arc::ptr_eq(&warm.atlas, &badged.atlas));
    assert_eq!(warm.atlas_revision, badged.atlas_revision);
    tag.set_badge(None, 0);
    let (_, plain_allocs) = test_alloc::count(|| build(&tag, &mut layouts, &mut atlas));
    assert_eq!(badged_allocs, plain_allocs);
}

/// UUID answers badge both the roster row and the rendered name tag when XUIDs are absent.
#[test]
fn uuid_answer_badges_tab_row_and_name_tag() {
    let uuid = "00112233-4455-6677-8899-aabbccddeeff";
    let mut roster = crate::ui_runtime::player_roster::PlayerRoster::default();
    roster.set_entries(vec![(
        "ExamplePlayer".into(),
        "".into(),
        uuid::Uuid::parse_str(uuid).unwrap().into_bytes(),
    )]);
    roster.set_cinnabar(Arc::new(std::collections::HashSet::from([uuid.into()])));
    assert_eq!(roster.rows()[0].badge, Some(Badge::Gem));
    let mut tag = anchor("ExamplePlayer");
    tag.set_badge(
        roster.badge("", &uuid::Uuid::parse_str(uuid).unwrap().into_bytes()),
        0,
    );
    assert!(scene(&[tag]).records.len() > scene(&[anchor("ExamplePlayer")]).records.len());
}
