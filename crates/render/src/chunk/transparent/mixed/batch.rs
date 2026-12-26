//! One instanced draw per fragmented section, using the idle water slot until staging needs it.

use super::plan::{MixedStream, model_reference, water_reference};
use super::*;
use crate::queue_writes::ProfiledQueue as _;
use render_scene::TransparentSortMetrics;
use std::sync::Weak;

/// A plan fixes both face order and absolute addresses. Weak pointers let invisible plans expire.
#[derive(Debug)]
pub(in crate::chunk) struct MixedUpload {
    buffer: BufferId,
    plans: Vec<Weak<CachedMixedPlan>>,
}

impl CachedMixedPlan {
    /// Leave short runs on the common pipeline to avoid two extra switches.
    fn fragmented(&self) -> bool {
        self.segments.len() > 3
    }

    /// Each model draw reference occupies two geometry words.
    fn face_count(&self) -> usize {
        self.identity.model.draw_range.len() / 2 + self.water_refs.len()
    }

    /// Expands the same segment sequence as the direct draws, including stale sort indices.
    fn append(&self, refs: &mut Vec<[u32; 2]>) {
        let first_model = self.identity.model.draw_range.start / 2;
        for segment in &self.segments {
            match segment.stream {
                MixedStream::Model => {
                    refs.extend(segment.range.clone().map(|i| {
                        model_reference(first_model + i, self.identity.water.metadata_index)
                    }))
                }
                MixedStream::Water => {
                    refs.extend(segment.range.clone().map(|i| {
                        water_reference(self.water_refs[i as usize].liquid_record_index())
                    }))
                }
            }
        }
    }
}

impl MixedTerrainRuntime {
    /// Ordinary water and model draws never need the ordered face pipeline.
    pub(in crate::chunk) fn has_fragmented_draws(&self) -> bool {
        self.frame.iter().any(|draw| draw.plan.fragmented())
    }

    /// Water and model sorting have first claim on both storage and the frame's upload budget.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::chunk) fn batch(
        &mut self,
        state: &mut TransparentSortState,
        arena: &ChunkGpuArena,
        pipeline: CachedRenderPipelineId,
        budget: &mut TransparentUploadBudget,
        metrics: &TransparentSortMetrics,
        device: &RenderDevice,
        queue: &RenderQueue,
    ) {
        let buffer = &arena.transparent_ref_buffer;
        self.prepare_batch(
            state,
            arena.transparent_slot_refs,
            buffer.id(),
            pipeline,
            budget,
            |offset, refs| {
                let bytes = bytemuck::cast_slice(refs);
                let size = bytes.len() as u64;
                if crate::gpu_allocation::checked(device, "mixed terrain faces", size, || {
                    queue.profiled_write_buffer(buffer, offset, bytes);
                })
                .is_none()
                {
                    return false;
                }
                metrics.update(|m| m.upload_bytes = m.upload_bytes.saturating_add(size));
                true
            },
        );
    }

    /// Publishes ranges only for a complete upload or an identical resident sequence.
    pub(super) fn prepare_batch(
        &mut self,
        state: &mut TransparentSortState,
        slot_refs: usize,
        buffer: BufferId,
        pipeline: CachedRenderPipelineId,
        budget: &mut TransparentUploadBudget,
        upload: impl FnOnce(u64, &[[u32; 2]]) -> bool,
    ) {
        let Some(snapshot) = state.committed().filter(|_| state.staged.is_none()) else {
            return;
        };
        let slot = 1 - snapshot.buffer_slot();
        let base = u32::from(slot) * slot_refs as u32;
        let capacity = slot_refs.min(DEFAULT_TRANSPARENT_UPLOAD_REFS_PER_FRAME);
        let mut count = 0;
        let mut saved = 0;
        for draw in &mut self.frame {
            let end = count + draw.plan.face_count();
            if draw.plan.fragmented() && end <= capacity {
                draw.batch = Some((pipeline, base + count as u32..base + end as u32));
                saved += draw.plan.segments.len() - 1;
                count = end;
            }
        }
        if count == 0 {
            return;
        }
        let plans = || {
            self.frame
                .iter()
                .filter(|draw| draw.batch.is_some())
                .map(|draw| &draw.plan)
        };
        let resident = state.mixed_upload.as_ref().is_some_and(|last| {
            last.buffer == buffer
                && last
                    .plans
                    .iter()
                    .map(Weak::as_ptr)
                    .eq(plans().map(Arc::as_ptr))
        });
        if !resident {
            if !budget.consume(count) {
                for draw in &mut self.frame {
                    draw.batch = None;
                }
                return;
            }
            self.batch_refs.clear();
            self.batch_refs.reserve(count);
            for plan in plans() {
                plan.append(&mut self.batch_refs);
            }
            debug_assert_eq!(self.batch_refs.len(), count);
            state.mixed_upload = None;
            if !upload(transparent_ref_offset(slot, slot_refs, 0), &self.batch_refs) {
                for draw in &mut self.frame {
                    draw.batch = None;
                }
                return;
            }
            state.mixed_upload = Some(MixedUpload {
                buffer,
                plans: plans().map(Arc::downgrade).collect(),
            });
        }
        self.stats.draws_saved = saved;
    }
}
