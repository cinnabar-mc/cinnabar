use render_model::{UI_BLEND_INVERT, UiRenderBatch, UiScissor};
use std::ops::Range;

/// What a UI draw binds besides its pipeline and buffers. The texture layer is not part of it,
/// since each vertex names its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct UiDrawState {
    /// The texture array holding the batch's page.
    pub(super) bucket: usize,
    pub(super) scissor: UiScissor,
    /// First bone of the batch's model palette, passed as the instance index.
    pub(super) palette_base: u32,
}

/// Joins consecutive draws of equal state whose index ranges meet, keeping their order. A range
/// with a partial triangle stays alone, so its leftover indices never join another range's.
pub(super) fn merge_draws<S: PartialEq>(
    draws: impl Iterator<Item = (S, Range<u32>)>,
) -> impl Iterator<Item = (S, Range<u32>)> {
    let whole_triangles = |range: &Range<u32>| range.len().is_multiple_of(3);
    let mut draws = draws.peekable();
    std::iter::from_fn(move || {
        let (state, mut range) = draws.next()?;
        while let Some((_, next)) = draws.next_if(|(other, next)| {
            *other == state
                && next.start == range.end
                && whole_triangles(&range)
                && whole_triangles(next)
        }) {
            range.end = next.end;
        }
        Some((state, range))
    })
}

/// How many draws `batches` cost before clipping.
pub(super) fn draw_count(
    batches: &[UiRenderBatch],
    locations: &[render_model::UiTextureLocation],
) -> usize {
    merge_draws(batches.iter().enumerate().map(|(index, batch)| {
        let state = UiRenderBatch {
            texture_page: 0,
            first_index: 0,
            index_count: 0,
            ..*batch
        };
        // The HUD draws each invert batch on its own; world-projected ones still merge.
        let hud_invert =
            (batch.blend_mode == UI_BLEND_INVERT && batch.world_projection == 0).then_some(index);
        let bucket = locations[batch.texture_page as usize].bucket;
        (
            (bucket, state, hud_invert),
            batch.first_index..batch.first_index + batch.index_count,
        )
    }))
    .count()
}

/// Resolve the entire ordered frame before emitting any batch command.
pub(super) fn resolved_batches<'a>(
    accepted_revision: Option<u64>,
    batches: &'a [UiRenderBatch],
    locations: &'a [render_model::UiTextureLocation],
    buckets: &[render_model::UiTextureBucket],
) -> Option<impl Iterator<Item = (usize, &'a UiRenderBatch, render_model::UiTextureLocation)> + Clone>
{
    if accepted_revision.is_none()
        || batches.iter().any(|batch| {
            locations
                .get(batch.texture_page as usize)
                .is_none_or(|location| {
                    buckets
                        .get(location.bucket)
                        .is_none_or(|bucket| location.layer >= bucket.layers)
                })
        })
    {
        return None;
    }
    Some(
        batches
            .iter()
            .enumerate()
            .map(move |(index, batch)| (index, batch, locations[batch.texture_page as usize])),
    )
}
