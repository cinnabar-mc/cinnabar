use super::*;

/// Makes a depth-free alpha batch suitable for the first raster pass.
fn batch() -> UiRenderBatch {
    UiRenderBatch::new(
        0,
        UiScissor::new(0, 0, 40, 40),
        0,
        3,
        render_model::UI_BLEND_ALPHA,
    )
}

#[test]
fn partial_clear_waits_for_its_pipeline_and_an_ordinary_first_pass() {
    let rect = UiDamage::Rect(UiScissor::new(2, 3, 4, 5));
    let first = batch();
    assert_eq!(damage_for_passes(rect, [&first], true, |_| true), rect);
    assert_eq!(
        damage_for_passes(rect, [&first], false, |_| true),
        UiDamage::Full
    );
    assert_eq!(damage_for_passes(rect, [], true, |_| true), UiDamage::Full);
    assert_eq!(
        damage_for_passes(rect, [&first], true, |_| false),
        UiDamage::Full
    );
    for change in 0..3 {
        let mut first = batch();
        match change {
            0 => first.depth_test = 1,
            1 => first.depth_write = 1,
            2 => first.isolated_depth_scope = Some(1),
            _ => unreachable!(),
        }
        assert_eq!(
            damage_for_passes(rect, [&first], true, |_| true),
            UiDamage::Full
        );
    }
    assert_eq!(
        damage_for_passes(UiDamage::Unchanged, [], false, |_| false),
        UiDamage::Unchanged
    );
}

#[test]
fn replay_scissors_never_expand_authored_clipping_or_dirty_coverage() {
    let scissor = UiScissor::new(10, 20, 30, 40);
    assert_eq!(clipped_scissor(scissor, None), Some(scissor));
    assert_eq!(
        clipped_scissor(scissor, Some(UiScissor::new(0, 0, 20, 30))),
        Some(UiScissor::new(10, 20, 10, 10))
    );
    assert_eq!(
        clipped_scissor(scissor, Some(UiScissor::new(40, 20, 3, 3))),
        None
    );
    assert_eq!(
        clipped_scissor(scissor, Some(UiScissor::new(u32::MAX, 0, 2, 30))),
        None
    );
}

#[test]
fn publication_content_outside_a_resized_attachment_cannot_dismiss_loading() {
    for blend in [render_model::UI_BLEND_ALPHA, render_model::UI_BLEND_INVERT] {
        let mut batch = batch();
        batch.blend_mode = blend;
        batch.scissor = UiScissor::new(40, 40, 8, 8);
        assert!(content_commands(&batch, [64; 2], None, None, None).is_some());
        assert!(content_commands(&batch, [32; 2], None, None, None).is_none());
        batch.scissor = UiScissor::new(24, 24, 16, 16);
        let (scissor, _) = content_commands(&batch, [32; 2], None, None, None).unwrap();
        assert_eq!(scissor, UiScissor::new(24, 24, 8, 8));
        assert!(content_commands(&batch, [32; 2], Some(&(0..3)), None, None).is_none());
        batch.index_count = 0;
        assert!(content_commands(&batch, [32; 2], None, None, None).is_none());
    }
}

#[test]
fn camera_viewport_and_batch_coverage_must_intersect_before_counting_content() {
    let viewport = Viewport {
        physical_size: bevy::math::UVec2::splat(32),
        ..Default::default()
    };
    for blend in [render_model::UI_BLEND_ALPHA, render_model::UI_BLEND_INVERT] {
        let mut batch = batch();
        batch.blend_mode = blend;
        batch.scissor = UiScissor::new(40, 40, 8, 8);
        assert!(content_commands(&batch, [64; 2], None, None, None).is_some());
        assert!(content_commands(&batch, [64; 2], None, None, Some(&viewport)).is_none());
        batch.scissor = UiScissor::new(24, 24, 16, 16);
        let (scissor, _) = content_commands(&batch, [64; 2], None, None, Some(&viewport)).unwrap();
        assert_eq!(scissor, UiScissor::new(24, 24, 8, 8));
        assert!(
            content_commands(
                &batch,
                [64; 2],
                None,
                Some(UiScissor::new(32, 32, 8, 8)),
                Some(&viewport)
            )
            .is_none()
        );
    }
}

/// A later group opens no pass when damage, the hidden hand or a reduced target leaves nothing.
#[test]
fn groups_draw_only_while_a_batch_survives_clipping() {
    let mut model = batch();
    model.isolated_depth_scope = Some(7);
    model.depth_write = 1;
    let mut far = model;
    far.scissor = UiScissor::new(50, 50, 8, 8);
    let group = [(0, &model, ()), (1, &far, ())];
    let damaged = |x, y| Some(UiScissor::new(x, y, 4, 4));
    let full = [64; 2];
    assert!(group_draws(&group, full, None, None, None, None));
    assert!(group_draws(&group, full, None, None, damaged(8, 8), None));
    // The second batch alone keeps the pass.
    assert!(group_draws(&group, full, None, None, damaged(50, 50), None));
    assert!(!group_draws(
        &group,
        full,
        None,
        None,
        damaged(42, 42),
        None
    ));
    assert!(!group_draws(
        &group[..1],
        full,
        None,
        Some(&(0..3)),
        None,
        None
    ));
    assert!(!group_draws(&group[..0], full, None, None, None, None));
    // Damage is in the reduced target's pixels, where the first batch ends at 20.
    let (half, output) = ([32; 2], Some(full));
    assert!(group_draws(
        &group,
        half,
        output,
        None,
        damaged(16, 16),
        None
    ));
    assert!(!group_draws(
        &group,
        half,
        output,
        None,
        damaged(20, 20),
        None
    ));
}

#[test]
fn scaled_clipping_preserves_offset_edges_and_odd_sized_targets() {
    assert_eq!(
        scaled_scissor(UiScissor::new(101, 51, 199, 99), [800, 600], [400, 300]),
        Some(UiScissor::new(50, 25, 100, 50))
    );
    assert_eq!(
        scaled_scissor(UiScissor::new(800, 600, 1, 1), [801, 601], [401, 301]),
        Some(UiScissor::new(400, 300, 1, 1))
    );
    assert_eq!(
        scaled_scissor(UiScissor::new(0, 0, 801, 601), [801, 601], [401, 301]),
        Some(UiScissor::new(0, 0, 401, 301))
    );
    let authored = UiScissor::new(101, 51, 199, 99);
    assert_eq!(
        scaled_scissor(authored, [800, 600], [800, 600]),
        Some(authored)
    );
    // Cropped and override views retain the ordinary physical intersection path.
    assert_eq!(
        crate::render_bounds::scissor(authored, [400, 300]),
        Some(authored)
    );
}

#[test]
fn scaled_clipping_rejects_empty_targets_and_clamps_before_integer_mapping() {
    let full = UiScissor::new(0, 0, u32::MAX, u32::MAX);
    assert_eq!(
        scaled_scissor(full, [800, 600], [400, 300]),
        Some(UiScissor::new(0, 0, 400, 300))
    );
    assert_eq!(scaled_scissor(full, [0, 600], [400, 300]), None);
    assert_eq!(scaled_scissor(full, [800, 600], [400, 0]), None);
    assert_eq!(
        scaled_scissor(UiScissor::new(800, 0, 1, 1), [800, 600], [400, 300]),
        None
    );
    assert_eq!(
        scaled_scissor(full, [u32::MAX; 2], [u32::MAX; 2]),
        Some(full)
    );
}

const TEXT_CLIP: UiScissor = UiScissor::new(0, 0, 64, 64);

/// A white sprite page, then three pages of one font.
fn font_plan() -> render_model::UiTexturePlan {
    use render_model::UiTextureFormat::{Coverage, Rgba8};
    let font = ([1024; 2], Coverage);
    render_model::UiTexturePlan::with_formats(&[([1; 2], Rgba8), font, font, font]).unwrap()
}

/// One quad per page in `rows`, clipped to its row's scissor.
fn quads(rows: &[(UiScissor, &[u32])]) -> Vec<UiRenderBatch> {
    rows.iter()
        .flat_map(|(scissor, pages)| pages.iter().map(move |&page| (*scissor, page)))
        .zip(0..)
        .map(|((scissor, page), quad)| {
            UiRenderBatch::new(page, scissor, quad * 6, 6, render_model::UI_BLEND_ALPHA)
        })
        .collect()
}

/// The bucket, scissor and indices of every draw `batches` become.
fn draws(
    batches: &[UiRenderBatch],
    skip: Option<Range<u32>>,
) -> Vec<(usize, UiScissor, Range<u32>)> {
    let plan = font_plan();
    let resolved: Vec<_> = resolved_batches(Some(1), batches, plan.locations(), plan.buckets())
        .unwrap()
        .collect();
    merged_draws(
        &resolved,
        |batch| content_commands(batch, [64; 2], skip.as_ref(), None, None),
        |_| 0,
    )
    .map(|(state, range)| (state.bucket, state.scissor, range))
    .collect()
}

/// Letters of one word, and the rows of a chat or debug screen, alternate between font pages.
#[test]
fn text_spread_over_font_pages_is_one_draw() {
    let word: &[u32] = &[1, 2, 2, 3, 1, 2];
    let label = quads(&[(TEXT_CLIP, word)]);
    assert_eq!(draws(&label, None), [(1, TEXT_CLIP, 0..36)]);
    let screen = quads(&[(TEXT_CLIP, word); 40]);
    assert_eq!(draws(&screen, None), [(1, TEXT_CLIP, 0..40 * 36)]);
    assert_eq!(draw_count(&screen, font_plan().locations()), 1);
}

/// Another texture array, clip or hidden range between quads still separates their draws.
#[test]
fn draws_split_where_bindings_clips_or_indices_change() {
    let other = UiScissor::new(8, 8, 16, 16);
    let batches = quads(&[(TEXT_CLIP, &[0, 1, 2]), (other, &[3, 1]), (TEXT_CLIP, &[2])]);
    assert_eq!(
        draws(&batches, None),
        [
            (0, TEXT_CLIP, 0..6),
            (1, TEXT_CLIP, 6..18),
            (1, other, 18..30),
            (1, TEXT_CLIP, 30..36),
        ]
    );
    let word = quads(&[(TEXT_CLIP, &[1, 2, 3, 1])]);
    assert_eq!(
        draws(&word, Some(6..12)),
        [(1, TEXT_CLIP, 0..6), (1, TEXT_CLIP, 12..24)]
    );
}

/// Skinned draws index their own bones, so palettes never share one.
#[test]
fn draws_split_between_model_palettes() {
    let plan = font_plan();
    let mut batches = quads(&[(TEXT_CLIP, &[1, 2, 3])]);
    batches[2].isolated_depth_scope = Some(9);
    let resolved: Vec<_> = resolved_batches(Some(1), &batches, plan.locations(), plan.buckets())
        .unwrap()
        .collect();
    let draws: Vec<_> = merged_draws(
        &resolved,
        |batch| content_commands(batch, [64; 2], None, None, None),
        |batch| batch.isolated_depth_scope.unwrap_or(0),
    )
    .map(|(state, range)| (state.palette_base, range))
    .collect();
    assert_eq!(draws, [(0, 0..12), (9, 12..18)]);
}

/// The HUD draws invert batches one at a time, while world-projected ones share a draw.
#[test]
fn draw_count_keeps_hud_invert_batches_apart() {
    let plan = font_plan();
    let mut batches = quads(&[(TEXT_CLIP, &[1, 2, 3])]);
    for batch in &mut batches {
        batch.blend_mode = render_model::UI_BLEND_INVERT;
    }
    assert_eq!(draw_count(&batches, plan.locations()), 3);
    for batch in &mut batches {
        batch.world_projection = 1;
    }
    assert_eq!(draw_count(&batches, plan.locations()), 1);
}

/// Leftover indices of one batch never form a triangle with the next batch's.
#[test]
fn partial_triangles_never_share_a_draw() {
    let mut batches = quads(&[(TEXT_CLIP, &[1, 2, 3, 1])]);
    batches[0].index_count = 7;
    batches[1].first_index = 7;
    batches[1].index_count = 5;
    assert_eq!(
        draws(&batches, None),
        [
            (1, TEXT_CLIP, 0..7),
            (1, TEXT_CLIP, 7..12),
            (1, TEXT_CLIP, 12..24),
        ]
    );
    assert_eq!(draw_count(&batches, font_plan().locations()), 3);
}
