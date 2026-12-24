use render_model::{UiRenderBatch, UiScissor};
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

/// Joins consecutive draws of equal state whose index ranges meet, keeping their order.
pub(super) fn merge_draws<S: PartialEq>(
    draws: impl Iterator<Item = (S, Range<u32>)>,
) -> impl Iterator<Item = (S, Range<u32>)> {
    let mut draws = draws.peekable();
    std::iter::from_fn(move || {
        let (state, mut range) = draws.next()?;
        while let Some((_, next)) =
            draws.next_if(|(other, next)| *other == state && next.start == range.end)
        {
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
    merge_draws(batches.iter().map(|batch| {
        let state = UiRenderBatch {
            texture_page: 0,
            first_index: 0,
            index_count: 0,
            ..*batch
        };
        (
            (locations[batch.texture_page as usize].bucket, state),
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
