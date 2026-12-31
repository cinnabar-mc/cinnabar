use render_model::{UI_BLEND_INVERT, UiRenderBatch, UiScissor};
use std::ops::Range;

use super::{UiGpu, damage::UiDamage, segments::UiPassPlan};

type ScreenBatch = (usize, UiRenderBatch, render_model::UiTextureLocation);

/// A resolved draw order for one admitted batch list and its resident pages. View-dependent
/// clipping, pipeline readiness and hand coverage are checked at draw time.
pub(super) struct ScreenPlan {
    pub batches: Vec<ScreenBatch>,
    pub backdrops: Vec<ScreenBatch>,
    pub passes: UiPassPlan,
    pub complete: bool,
    pub animation: Vec<UiDamage>,
    /// Depth-free inverts still draw over the scene when the alpha raster is held.
    pub inverts: Vec<(usize, UiDrawState, Range<u32>)>,
}

impl ScreenPlan {
    /// Resolves once across views and repeated frames, including partially resident pages.
    pub(super) fn get(gpu: &UiGpu) -> Option<&Self> {
        gpu.screen
            .get_or_init(|| {
                let resolved = resolved_batches(
                    gpu.accepted_revision,
                    &gpu.batches,
                    &gpu.textures.locations,
                    gpu.textures.allocated_buckets(),
                )?;
                let (backdrops, batches): (Vec<_>, Vec<_>) = resolved
                    .filter(|(_, batch, _)| {
                        batch.world_projection == 0
                            && gpu
                                .textures
                                .page_binding(batch.texture_page as usize)
                                .is_some()
                    })
                    .map(|(index, batch, location)| (index, *batch, location))
                    .partition(|(_, batch, _)| super::backdrop::is_backdrop(batch));
                let passes = super::segments::plan_ui_passes(&batches, true);
                let inverts = passes
                    .segments
                    .iter()
                    .filter_map(|segment| {
                        let (index, batch, location) = batches[segment.inverted?];
                        if batch.isolated_depth_scope.is_some() || batch.index_count == 0 {
                            return None;
                        }
                        let state = UiDrawState {
                            bucket: location.bucket,
                            scissor: crate::render_bounds::scissor(
                                batch.scissor,
                                gpu.viewport_size,
                            )?,
                            palette_base: 0,
                        };
                        Some((
                            index,
                            state,
                            batch.first_index..batch.first_index + batch.index_count,
                        ))
                    })
                    .collect();
                let animation = passes
                    .segments
                    .iter()
                    .map(|segment| {
                        batches[segment.layered.clone()].iter().fold(
                            UiDamage::Unchanged,
                            |damage, (index, _, _)| {
                                damage.union(
                                    gpu.animation_damage
                                        .get(*index)
                                        .copied()
                                        .unwrap_or(UiDamage::Full),
                                )
                            },
                        )
                    })
                    .collect();
                Some(Self {
                    batches,
                    backdrops,
                    passes,
                    complete: super::overlay::screen_pages_complete(gpu),
                    animation,
                    inverts,
                })
            })
            .as_ref()
    }
}

/// Borrows the batch records only when a raster needs replay.
pub(super) fn borrowed(
    batches: &[ScreenBatch],
) -> Vec<(usize, &UiRenderBatch, render_model::UiTextureLocation)> {
    batches
        .iter()
        .map(|(index, batch, location)| (*index, batch, *location))
        .collect()
}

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

impl UiDrawState {
    /// Reuse the page binding and clip independently across palette changes and index gaps.
    pub(super) fn bind<'w>(
        self,
        previous: &mut Option<Self>,
        pass: &mut bevy::render::render_phase::TrackedRenderPass<'w>,
        gpu: &'w UiGpu,
    ) {
        if previous.is_none_or(|old| old.bucket != self.bucket) {
            pass.set_bind_group(0, gpu.textures.bucket_binding(self.bucket).unwrap(), &[]);
        }
        let scissor = self.scissor;
        if previous.is_none_or(|old| old.scissor != scissor) {
            pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
        }
        *previous = Some(self);
    }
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
