use super::*;
use crate::ui_runtime::presentation::{nametag_atlas::font_page, nametags::tests::anchor};

/// Styled, multiline labels with a mix of camera depths.
fn crowd() -> Vec<NametagAnchor> {
    (0..30)
        .map(|id| {
            let mut tag = anchor(&format!("§e§lPlayer {id}§r\nScore {id}"));
            tag.runtime_id = id;
            tag.depth_tested = true;
            tag.facing = NametagRecord::billboard_facing(Vec3::X);
            tag.view_depth = id as f32;
            tag
        })
        .collect()
}

/// Include cosmetic expansion and the local-player override in the retained output.
fn appearance() -> Appearance {
    Appearance {
        style: Some(NametagStyle {
            scale: 1.75,
            shadow: true,
            border_color: Some([0.1; 4]),
            own_text_color: Some([0.8; 4]),
            ..Default::default()
        }),
        opacity: 0.5,
        local: Some(7),
    }
}

/// Render through the ordinary budget, packing and style passes.
fn assemble(
    tags: &[NametagAnchor],
    atlas: &mut NametagAtlas,
    font: &RuntimeFontCatalog,
) -> NametagScene {
    let look = appearance();
    let mut scene = build_nametag_scene(
        tags,
        look.style.as_ref(),
        font,
        &mut TextLayoutCache::new(128, 1 << 20),
        atlas,
        &|page| font_page(font, page),
    );
    style::background_opacity(&mut scene, look.opacity);
    style::style_scene(&mut scene, look.style.as_ref().unwrap(), look.local);
    scene
}

#[test]
fn moving_crowd_matches_full_assembly_and_only_allocates_owned_output() {
    let mut tags = crowd();
    let mut atlas = NametagAtlas::default();
    let font = ui_engine::test_support::fixture_font();
    let mut cache = Quads::default();
    let first = assemble(&tags, &mut atlas, &font);
    assert_eq!(first.labels.len(), tags.len());
    cache.remember(&tags, appearance(), &first);
    assert_eq!(
        cache.place(&tags, &appearance(), &mut atlas).unwrap(),
        first
    );
    tags.reverse();
    for tag in &mut tags {
        tag.position.x += tag.runtime_id as f32;
        tag.position_remainder = Vec3::splat(0.0001);
        tag.anchor_motion = [tag.runtime_id as f32, 0.25, -0.5, 0.75];
        tag.view_depth = (tag.runtime_id % 4) as f32;
        tag.camera_forward_y = if tag.runtime_id.is_multiple_of(2) {
            0.5
        } else {
            -0.25
        };
        tag.facing = NametagRecord::billboard_facing(tag.position);
    }
    let (moved, allocations) =
        test_alloc::count(|| cache.place(&tags, &appearance(), &mut atlas).unwrap());
    assert_eq!(
        allocations, 2,
        "only the destination record and label vectors"
    );
    assert!(Arc::ptr_eq(&first.atlas, &moved.atlas));
    assert_eq!(moved, assemble(&tags, &mut atlas, &font));
    tags[0].depth_tested = false;
    assert!(cache.place(&tags, &appearance(), &mut atlas).is_none());
}

/// A miss part way through the crowd must not strip the labels it had already matched.
#[test]
fn a_missed_crowd_leaves_every_retained_label_in_place() {
    let tags = crowd();
    let mut atlas = NametagAtlas::default();
    let font = ui_engine::test_support::fixture_font();
    let mut cache = Quads::default();
    let first = assemble(&tags, &mut atlas, &font);
    cache.remember(&tags, appearance(), &first);
    let last = tags.len() - 1;
    let mut changed = tags.clone();
    changed[last].lines = anchor("§aChanged").lines;
    let mut unknown = tags.clone();
    unknown[last].runtime_id = 1_000;
    let mut duplicated = tags.clone();
    duplicated[last] = duplicated[0].clone();
    for missed in [&changed, &unknown, &duplicated] {
        assert!(cache.place(missed, &appearance(), &mut atlas).is_none());
        assert!(cache.order.is_empty());
        assert!(cache.labels.values().all(|(_, range)| !range.is_empty()));
        assert_eq!(
            cache.place(&tags, &appearance(), &mut atlas).unwrap(),
            first
        );
    }
}

#[test]
fn a_new_contributor_frame_invalidates_only_the_styled_scene() {
    let mut tag = anchor("Player\nScore");
    tag.set_badge(Some(Badge::Contributor), 0);
    let mut atlas = NametagAtlas::default();
    let font = ui_engine::test_support::fixture_font();
    let mut cache = Quads::default();
    let first = assemble(std::slice::from_ref(&tag), &mut atlas, &font);
    cache.remember(std::slice::from_ref(&tag), appearance(), &first);
    assert_eq!(
        cache
            .place(std::slice::from_ref(&tag), &appearance(), &mut atlas)
            .unwrap(),
        first
    );
    tag.set_badge(Some(Badge::Contributor), 1);
    assert!(
        cache
            .place(std::slice::from_ref(&tag), &appearance(), &mut atlas)
            .is_none()
    );
    let next = assemble(&[tag], &mut atlas, &font);
    assert_ne!(next.records, first.records);
    assert_eq!(next.atlas_revision, first.atlas_revision);
}

/// Every badge has the same size and atlas cell, so a stale one would keep drawing unnoticed. The
/// sparkle runs for all tags and may retire only a contributor's.
#[test]
fn placed_quads_follow_each_badge_and_only_contributors_sparkle() {
    let font = ui_engine::test_support::fixture_font();
    let mut atlas = NametagAtlas::default();
    let mut cache = Quads::default();
    let badges = [
        None,
        Some(Badge::Gem),
        Some(Badge::Contributor),
        Some(Badge::Unverified),
    ];
    let tagged = |badge, sparkle| {
        let mut tag = anchor("Player\nScore");
        tag.set_badge(badge, sparkle);
        [tag]
    };
    for shown in badges {
        let first = assemble(&tagged(shown, 0), &mut atlas, &font);
        cache.remember(&tagged(shown, 0), appearance(), &first);
        for next in badges {
            for sparkle in [0, 1] {
                let placed = cache.place(&tagged(next, sparkle), &appearance(), &mut atlas);
                let same = next == shown && (sparkle == 0 || next != Some(Badge::Contributor));
                assert_eq!(placed.is_some(), same, "{shown:?} to {next:?} at {sparkle}");
                assert!(placed.is_none_or(|placed| placed == first));
            }
        }
    }
}

#[test]
fn only_visible_obfuscated_lines_limit_atlas_reuse_to_one_seed() {
    let font = ui_engine::test_support::fixture_font();
    let mut atlas = NametagAtlas::default();
    let step = crate::ui_runtime::presentation::frame::OBFUSCATION_STEP_MILLIS;
    assemble(&[anchor("§kName")], &mut atlas, &font);
    atlas.set_animation_time(step - 1);
    assert!(atlas.reusable(&font));
    atlas.set_animation_time(step);
    assert!(!atlas.reusable(&font));
    assemble(&[anchor("Name")], &mut atlas, &font);
    atlas.set_animation_time(step * 2);
    assert!(atlas.reusable(&font));
}

#[test]
fn changed_text_style_visibility_or_font_retires_placed_quads() {
    let mut tags = crowd();
    let mut atlas = NametagAtlas::default();
    let font = ui_engine::test_support::fixture_font();
    let mut cache = Quads::default();
    let first = assemble(&tags, &mut atlas, &font);
    cache.remember(&tags, appearance(), &first);
    assert!(cache.place(&tags[1..], &appearance(), &mut atlas).is_none());
    let mut look = appearance();
    look.style.as_mut().unwrap().shadow = false;
    assert!(cache.place(&tags, &look, &mut atlas).is_none());
    tags[0].lines = anchor("§aChanged").lines;
    assert!(cache.place(&tags, &appearance(), &mut atlas).is_none());
    let changed = assemble(&tags, &mut atlas, &font);
    assert_ne!(first.records, changed.records);
    cache.remember(&tags, appearance(), &changed);
    let mut glyph = *font.glyph('0').unwrap();
    glyph.advance_64 *= 2;
    let replacement = font.with_glyphs(
        &[assets::SheetGlyph {
            metrics: glyph,
            draw_size_64: [12 * 64, 16 * 64],
        }],
        |_| true,
    );
    assert!(!atlas.reusable(&replacement));
    let refreshed = assemble(&tags, &mut atlas, &replacement);
    assert_ne!(changed.atlas_revision, refreshed.atlas_revision);
    assert_ne!(changed.records, refreshed.records);
    assert!(cache.place(&tags, &appearance(), &mut atlas).is_none());
}
