//! Coalesces contiguous water references only after the complete transparent order is known.

mod sheets;

use crate::chunk::{
    ActiveFrameProbe, ChunkGpuArena, DrawTransparentLiquidCommands,
    DrawTransparentLiquidDirectCommands, GpuChunkAllocation, TransparentSortRuntime,
    TransparentUploadBudget, transparent_ref_offset,
};
use crate::queue_writes::ProfiledQueue as _;
use bevy::{
    core_pipeline::core_3d::{Transparent3d, TransparentSortingInfo3d},
    prelude::{Query, Res, ResMut},
    render::{
        render_phase::{
            DrawFunctionId, DrawFunctions, PhaseItemExtraIndex, SortedRenderPhase,
            ViewSortedRenderPhases,
        },
        renderer::{RenderDevice, RenderQueue},
        view::ExtractedView,
    },
};
use render_scene::TransparentSortMetrics;
pub(in crate::chunk) use sheets::SheetBatches;

/// Merges water runs without moving them across another draw, pipeline or native layer.
#[allow(clippy::too_many_arguments)]
pub(in crate::chunk) fn batch_adjacent_water(
    mut phases: ResMut<ViewSortedRenderPhases<Transparent3d>>,
    functions: Res<DrawFunctions<Transparent3d>>,
    mut runtime: ResMut<TransparentSortRuntime>,
    views: Query<&ExtractedView>,
    allocations: Query<&GpuChunkAllocation>,
    probe: Res<ActiveFrameProbe>,
    arena: Res<ChunkGpuArena>,
    mut budget: ResMut<TransparentUploadBudget>,
    metrics: Res<TransparentSortMetrics>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    let functions = functions.read();
    let Some(draw) = functions.get_id::<DrawTransparentLiquidCommands>() else {
        return;
    };
    for phase in phases.values_mut() {
        coalesce(phase, draw);
    }
    if arena.allocations.is_empty() {
        runtime.state.sheets = None;
        return;
    }
    // Probes must accept and record each section separately.
    if probe.is_active() {
        return;
    }
    let Some(view) = runtime
        .view_entity
        .and_then(|entity| views.get(entity).ok())
    else {
        return;
    };
    let Some(phase) = phases.get_mut(&view.retained_view_entity) else {
        return;
    };
    let Some(snapshot) = runtime.state.committed() else {
        return;
    };
    let (slot, sorted) = (snapshot.buffer_slot(), snapshot.refs().len());
    let stride = arena.transparent_slot_refs;
    let buffer = &arena.transparent_ref_buffer;
    let mut bytes = 0;
    runtime.state.sheets.get_or_insert_default().batch(
        phase,
        functions.id::<DrawTransparentLiquidDirectCommands>(),
        |entity| allocations.get(entity).ok(),
        buffer.id(),
        stride,
        sorted,
        &mut budget,
        |start, refs| {
            let offset = transparent_ref_offset(slot, stride, start);
            let data = bytemuck::cast_slice(refs);
            let size = data.len() as u64;
            let written = crate::gpu_allocation::checked(&device, "water sheet refs", size, || {
                queue.profiled_write_buffer(buffer, offset, data);
            });
            if written.is_some() {
                bytes += size;
            }
            written.is_some()
        },
    );
    if bytes != 0 {
        metrics.update(|m| m.upload_bytes = m.upload_bytes.saturating_add(bytes));
    }
}

/// Compacts consecutive compatible draws in place, retaining the first item's position.
fn coalesce(phase: &mut SortedRenderPhase<Transparent3d>, draw: DrawFunctionId) {
    let mut kept = 0_usize;
    for next in 0..phase.items.len() {
        let end = kept
            .checked_sub(1)
            .and_then(|previous| joined_end(&phase.items[previous], &phase.items[next], draw));
        if let Some(end) = end {
            if let PhaseItemExtraIndex::IndirectParametersIndex { range, .. } =
                &mut phase.items[kept - 1].extra_index
            {
                range.end = end;
            }
        } else {
            phase.items.swap_indices(kept, next);
            kept += 1;
        }
    }
    // Transient keys may still name removed items; Bevy's next-frame cleanup tolerates that.
    phase.items.truncate(kept);
}

/// Returns the union's end only when drawing the union preserves the exact reference order.
fn joined_end(left: &Transparent3d, right: &Transparent3d, draw: DrawFunctionId) -> Option<u32> {
    if left.draw_function != draw
        || right.draw_function != draw
        || left.pipeline != right.pipeline
        || left.entity != right.entity
        || !left.indexed
        || !right.indexed
        || left.batch_range != (0..1)
        || right.batch_range != (0..1)
        || !matches!(left.sorting_info, TransparentSortingInfo3d::AlwaysOnTop)
        || !matches!(right.sorting_info, TransparentSortingInfo3d::AlwaysOnTop)
    {
        return None;
    }
    match (&left.extra_index, &right.extra_index) {
        (
            PhaseItemExtraIndex::IndirectParametersIndex {
                range: first,
                batch_set_index: None,
            },
            PhaseItemExtraIndex::IndirectParametersIndex {
                range: second,
                batch_set_index: None,
            },
        ) if !first.is_empty() && !second.is_empty() && first.end == second.start => {
            Some(second.end)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
