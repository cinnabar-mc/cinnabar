//! Ordered gamma-layer raster replay, optionally restricted to a conservative damage rectangle.
use super::*;
use super::{damage::UiDamage, overlay::retained_batch_ranges};
use bevy::{
    camera::Viewport,
    render::{
        render_resource::{
            LoadOp, Operations, RenderPassDepthStencilAttachment, RenderPassDescriptor, StoreOp,
        },
        renderer::RenderContext,
    },
};
use render_model::UiScissor;
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) struct UiLayerDraw<'a> {
    pub(super) world: &'a World,
    pub(super) gpu: &'a UiGpu,
    pub(super) pipeline_cache: &'a PipelineCache,
    pub(super) alpha: &'a RenderPipeline,
    pub(super) vertices: &'a Buffer,
    pub(super) indices: &'a Buffer,
    pub(super) owner: Entity,
    pub(super) layer: &'a super::composite::UiLayerTexture,
    pub(super) model_depth: Option<&'a super::model_depth::UiModelDepth>,
    pub(super) viewport: Option<&'a Viewport>,
    /// Publication extent before an opt-in reduction of the render target.
    pub(super) output_extent: Option<[u32; 2]>,
    pub(super) skip: Option<&'a Range<u32>>,
    pub(super) clear: Option<&'a RenderPipeline>,
    /// Keeps the layer's earlier pixels instead of clearing it before a full redraw.
    pub(super) keep: bool,
}

impl<'a> UiLayerDraw<'a> {
    /// Uses the same readiness check before partial replay and when encoding each group.
    pub(super) fn pipeline(&self, batch: &UiRenderBatch) -> Option<&'a RenderPipeline> {
        if batch.depth_test == 0 && batch.depth_write == 0 {
            return Some(self.alpha);
        }
        self.model_depth
            .and_then(|_| {
                self.gpu.model_view_pipelines.get(&(
                    self.owner,
                    batch.depth_test != 0,
                    batch.depth_write != 0,
                ))
            })
            .and_then(|pair| self.pipeline_cache.get_render_pipeline(pair.0))
    }
}

/// Clears each isolated model depth lifetime once and preserves its later materials.
pub(super) fn model_depth_attachment<'a>(
    depth: &'a super::model_depth::UiModelDepth,
    lifetime: &super::model_depth::ModelDepthLifetime,
) -> RenderPassDepthStencilAttachment<'a> {
    RenderPassDepthStencilAttachment {
        view: &depth.view,
        depth_ops: Some(Operations {
            load: if lifetime.cleared() {
                LoadOp::Load
            } else {
                LoadOp::Clear(0.0)
            },
            store: StoreOp::Store,
        }),
        stencil_ops: None,
    }
}

/// Material passes load the same gamma layer in authored order; each control owns
/// a fresh model-depth clear, shared by its later translucent/read-only materials.
pub(super) fn draw_ui_layer(
    context: &mut RenderContext,
    draw: &UiLayerDraw<'_>,
    batches: &[(usize, &UiRenderBatch, render_model::UiTextureLocation)],
    lifetime: &mut super::model_depth::ModelDepthLifetime,
    damage: Option<UiScissor>,
) -> LayerDrawn {
    let extent = crate::render_bounds::extent(&draw.layer.view);
    let damage = match damage {
        Some(rect) => match crate::render_bounds::scissor(rect, extent) {
            Some(rect) => Some(rect),
            None => {
                return LayerDrawn {
                    encoded: false,
                    nonempty: false,
                    complete: true,
                };
            }
        },
        None => None,
    };
    let mut encoded = false;
    let mut nonempty = false;
    let mut complete = true;
    let mut start = 0;
    while let Some((_, first, _)) = batches.get(start) {
        let mode = (
            first.isolated_depth_scope,
            first.depth_test,
            first.depth_write,
        );
        let length = batches[start..]
            .iter()
            .take_while(|(_, batch, _)| {
                (
                    batch.isolated_depth_scope,
                    batch.depth_test,
                    batch.depth_write,
                ) == mode
            })
            .count();
        let group = &batches[start..start + length];
        start += length;
        lifetime.enter(mode.0);
        let needs_depth = mode.1 != 0 || mode.2 != 0;
        // The rest of a partly replayed layer keeps content its damage may not touch.
        nonempty |= damage.is_some()
            && group_draws(
                group,
                extent,
                draw.output_extent,
                draw.skip,
                None,
                draw.viewport,
            );
        let Some(pipeline) = draw.pipeline(first) else {
            complete = false;
            continue;
        };
        // The first pass clears the layer or the damage even when it draws nothing. Skipping a
        // later one leaves its scope's depth uncleared, so the scope's next group clears it.
        if encoded
            && !group_draws(
                group,
                extent,
                draw.output_extent,
                draw.skip,
                damage,
                draw.viewport,
            )
        {
            continue;
        }
        let attachments = [Some(
            bevy::render::render_resource::RenderPassColorAttachment {
                view: &draw.layer.view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: if encoded || damage.is_some() || draw.keep {
                        LoadOp::Load
                    } else {
                        LoadOp::Clear(Default::default())
                    },
                    store: StoreOp::Store,
                },
            },
        )];
        let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("ordered gamma-space UI/model material layer"),
            color_attachments: &attachments,
            depth_stencil_attachment: needs_depth
                .then(|| model_depth_attachment(draw.model_depth.unwrap(), lifetime)),
            timestamp_writes: crate::gpu_timing::ui_pass_timestamps(
                draw.world,
                if mode.0.is_some() {
                    render_scene::RuntimeStage::GpuUiModel
                } else {
                    render_scene::RuntimeStage::GpuUiRaster
                },
            ),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if !encoded && let Some(rect) = damage {
            pass.set_render_pipeline(
                draw.clear
                    .expect("partial replay requires the clear pipeline"),
            );
            pass.set_scissor_rect(rect.x, rect.y, rect.width, rect.height);
            pass.draw(0..3, 0..1);
            if let Some(profile) = draw.world.get_resource::<super::profile::UiProfile>() {
                profile.record_draw(render_scene::RuntimeStage::GpuUiRaster, 0);
            }
        }
        pass.set_render_pipeline(pipeline);
        let profile = draw
            .world
            .get_resource::<super::profile::UiProfile>()
            .map(|profile| {
                (
                    profile,
                    if mode.0.is_some() {
                        render_scene::RuntimeStage::GpuUiModel
                    } else {
                        render_scene::RuntimeStage::GpuUiRaster
                    },
                )
            });
        if let Some((profile, stage)) = profile {
            profile.record_pass(stage);
        }
        nonempty |= draw_batches(
            &mut pass,
            draw.gpu,
            draw.vertices,
            draw.indices,
            draw.viewport,
            extent,
            draw.output_extent,
            group,
            draw.skip,
            damage,
            profile,
        );
        if needs_depth {
            lifetime.encoded();
        }
        encoded = true;
    }
    LayerDrawn {
        encoded,
        nonempty,
        complete,
    }
}

pub(super) struct LayerDrawn {
    /// Whether at least one nonempty content command survived clipping and range removal.
    pub(super) nonempty: bool,
    pub(super) encoded: bool,
    /// False when a still-compiling pipeline left a group out, so the layer must not be retained.
    pub(super) complete: bool,
}

/// Draw `batches` into `pass` in order, sharing a draw between those of equal state.
///
/// `profile` counts draws only; the caller that began `pass` counts it.
#[allow(clippy::too_many_arguments)] // Optional diagnostics accompany the existing draw state.
pub(super) fn draw_batches<'w>(
    pass: &mut bevy::render::render_phase::TrackedRenderPass<'w>,
    gpu: &'w UiGpu,
    vertices: &'w Buffer,
    indices: &'w Buffer,
    viewport: Option<&Viewport>,
    extent: [u32; 2],
    output_extent: Option<[u32; 2]>,
    batches: &[(usize, &UiRenderBatch, render_model::UiTextureLocation)],
    skip: Option<&Range<u32>>,
    damage: Option<UiScissor>,
    profile: Option<(&super::profile::UiProfile, render_scene::RuntimeStage)>,
) -> bool {
    let mut nonempty = false;
    if let Some(viewport) = viewport {
        let Some(viewport) = crate::render_bounds::viewport(viewport, extent) else {
            return false;
        };
        pass.set_camera_viewport(&viewport);
    }
    pass.set_vertex_buffer(0, vertices.slice(..));
    pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
    // A held HUD still inverts its crosshair over the new scene. Its native
    // clip and complete index range are already resolved in the screen plan.
    if let [(index, batch, location)] = batches
        && batch.blend_mode == UI_BLEND_INVERT
        && viewport.is_none()
        && damage.is_none()
        && skip.is_none()
        && extent == gpu.viewport_size
        && output_extent.is_none_or(|output| output == extent)
        && let Some(Some(plan)) = gpu.screen.get()
        && let Ok(at) = plan.inverts.binary_search_by_key(index, |entry| entry.0)
        && plan.inverts[at].1.bucket == location.bucket
        && gpu.batches.get(*index) == Some(*batch)
    {
        let (_, state, range) = &plan.inverts[at];
        state.bind(&mut None, pass, gpu);
        if let Some((profile, stage)) = profile {
            profile.record_draw(stage, range.end - range.start);
        }
        pass.draw_indexed(range.clone(), 0, 0..1);
        return true;
    }
    let draws = merged_draws(
        batches,
        |batch| batch_commands(batch, extent, output_extent, skip, damage, viewport),
        |batch| gpu.models.palette_base(batch),
    );
    let mut previous = None;
    for (state, range) in draws {
        state.bind(&mut previous, pass, gpu);
        if let Some((profile, stage)) = profile {
            profile.record_draw(stage, range.end - range.start);
        }
        pass.draw_indexed(range, 0, state.palette_base..state.palette_base + 1);
        nonempty = true;
    }
    nonempty
}

/// The draws `batches` need after `commands` clips each and removes hidden ranges. Pages of one
/// texture array share a draw, so text spread over several font pages costs one.
fn merged_draws(
    batches: &[(usize, &UiRenderBatch, render_model::UiTextureLocation)],
    commands: impl Fn(&UiRenderBatch) -> Option<(UiScissor, [Option<Range<u32>>; 2])>,
    palette_base: impl Fn(&UiRenderBatch) -> u32,
) -> impl Iterator<Item = (UiDrawState, Range<u32>)> {
    let draws = batches.iter().filter_map(move |(_, batch, location)| {
        let (scissor, ranges) = commands(batch)?;
        let state = UiDrawState {
            bucket: location.bucket,
            scissor,
            palette_base: palette_base(batch),
        };
        let ranges = ranges.into_iter().flatten();
        Some(
            ranges
                .filter(|range| !range.is_empty())
                .map(move |range| (state, range)),
        )
    });
    merge_draws(draws.flatten())
}

/// Whether any batch of `group` still has something to draw after clipping and range removal.
fn group_draws<L>(
    group: &[(usize, &UiRenderBatch, L)],
    extent: [u32; 2],
    output_extent: Option<[u32; 2]>,
    skip: Option<&Range<u32>>,
    damage: Option<UiScissor>,
    viewport: Option<&Viewport>,
) -> bool {
    group.iter().any(|(_, batch, _)| {
        batch_commands(batch, extent, output_extent, skip, damage, viewport).is_some()
    })
}

/// [`content_commands`] with the batch's clip first scaled from `output_extent`, if reduced.
fn batch_commands(
    batch: &UiRenderBatch,
    extent: [u32; 2],
    output_extent: Option<[u32; 2]>,
    skip: Option<&Range<u32>>,
    damage: Option<UiScissor>,
    viewport: Option<&Viewport>,
) -> Option<(UiScissor, [Option<Range<u32>>; 2])> {
    let mut clipped = *batch;
    if let Some(output) = output_extent {
        clipped.scissor = scaled_scissor(batch.scissor, output, extent)?;
    }
    content_commands(&clipped, extent, skip, damage, viewport)
}

/// Produces content commands only for surviving attachment coverage and index ranges.
fn content_commands(
    batch: &UiRenderBatch,
    extent: [u32; 2],
    skip: Option<&Range<u32>>,
    damage: Option<UiScissor>,
    viewport: Option<&Viewport>,
) -> Option<(UiScissor, [Option<Range<u32>>; 2])> {
    let scissor = clipped_scissor(batch.scissor, damage)
        .and_then(|rect| crate::render_bounds::scissor(rect, extent))?;
    let scissor = if let Some(viewport) = viewport {
        let viewport = crate::render_bounds::viewport(viewport, extent)?;
        clipped_scissor(
            scissor,
            Some(UiScissor::new(
                viewport.physical_position.x,
                viewport.physical_position.y,
                viewport.physical_size.x,
                viewport.physical_size.y,
            )),
        )?
    } else {
        scissor
    };
    let ranges = retained_batch_ranges(batch, skip);
    ranges
        .iter()
        .flatten()
        .any(|range| !range.is_empty())
        .then_some((scissor, ranges))
}

/// Maps authored clipping to a reduced target, rounding outward to retain edge coverage.
pub(super) fn scaled_scissor(
    rect: UiScissor,
    output: [u32; 2],
    extent: [u32; 2],
) -> Option<UiScissor> {
    let rect = crate::render_bounds::scissor(rect, output)?;
    if extent.contains(&0) {
        return None;
    }
    let floor = |pixel, axis: usize| {
        (u64::from(pixel) * u64::from(extent[axis]) / u64::from(output[axis])) as u32
    };
    let ceil = |pixel, axis: usize| {
        (u64::from(pixel) * u64::from(extent[axis])).div_ceil(u64::from(output[axis])) as u32
    };
    let left = floor(rect.x, 0);
    let top = floor(rect.y, 1);
    let right = ceil(rect.x + rect.width, 0);
    let bottom = ceil(rect.y + rect.height, 1);
    Some(UiScissor::new(left, top, right - left, bottom - top))
}

/// Filter composites blend the whole group, even when only an unrelated triangle changed.
pub(super) fn damage_for_passes<'a>(
    damage: UiDamage,
    batches: impl IntoIterator<Item = &'a UiRenderBatch>,
    clear_ready: bool,
    ready: impl Fn(&UiRenderBatch) -> bool,
) -> UiDamage {
    if !matches!(damage, UiDamage::Rect(_)) {
        return damage;
    }
    let mut batches = batches.into_iter().peekable();
    if clear_ready
        && batches.peek().is_some_and(|batch| {
            batch.isolated_depth_scope.is_none() && batch.depth_test == 0 && batch.depth_write == 0
        })
        && batches.all(|batch| !super::filter::filtered(batch) && ready(batch))
    {
        damage
    } else {
        UiDamage::Full
    }
}

/// Intersects the batch scissor with damage without widening either draw's coverage.
pub(super) fn clipped_scissor(scissor: UiScissor, damage: Option<UiScissor>) -> Option<UiScissor> {
    let Some(damage) = damage else {
        return Some(scissor);
    };
    let left = scissor.x.max(damage.x);
    let top = scissor.y.max(damage.y);
    let right = scissor
        .x
        .checked_add(scissor.width)?
        .min(damage.x.checked_add(damage.width)?);
    let bottom = scissor
        .y
        .checked_add(scissor.height)?
        .min(damage.y.checked_add(damage.height)?);
    (left < right && top < bottom).then(|| UiScissor::new(left, top, right - left, bottom - top))
}

#[cfg(test)]
#[path = "layer_tests.rs"]
mod tests;
