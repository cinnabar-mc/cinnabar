//! One instanced draw per fragmented section, using the idle water slot until staging needs it.

use super::plan::{MixedStream, model_reference, water_reference};
use super::*;
use crate::queue_writes::ProfiledQueue as _;
use render_scene::TransparentSortMetrics;

/// A plan fixes both face order and absolute addresses. Weak pointers let invisible plans expire.
#[derive(Debug)]
pub(in crate::chunk) struct MixedUpload {
    buffer: BufferId,
    /// Absolute start and plan at each batched draw, in submission order.
    plans: Vec<(u32, Weak<CachedMixedPlan>)>,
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

    /// Rewrites one span from the first changed section through the last.
    /// A failed write invalidates the slot and falls back to the original segments.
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
        let resident = state
            .mixed_upload
            .as_ref()
            .filter(|last| last.buffer == buffer);
        let mut count = 0;
        let mut saved = 0;
        let mut batched = 0;
        let mut dirty = capacity..0;
        for draw in &mut self.frame {
            let end = count + draw.plan.face_count();
            if draw.plan.fragmented() && end <= capacity {
                let start = base + count as u32;
                let unchanged = resident
                    .and_then(|last| last.plans.get(batched))
                    .is_some_and(|(offset, plan)| {
                        *offset == start && plan.as_ptr() == Arc::as_ptr(&draw.plan)
                    });
                if !unchanged {
                    dirty.start = dirty.start.min(count);
                    dirty.end = end;
                }
                draw.batch = Some((pipeline, start..base + end as u32));
                saved += draw.plan.segments.len() - 1;
                count = end;
                batched += 1;
            }
        }
        if !dirty.is_empty() {
            if !budget.consume(dirty.len()) {
                for draw in &mut self.frame {
                    draw.batch = None;
                }
                return;
            }
            self.batch_refs.clear();
            self.batch_refs.reserve(dirty.len());
            let mut last = state.mixed_upload.take().unwrap_or_else(|| MixedUpload {
                buffer,
                plans: Vec::with_capacity(batched),
            });
            last.buffer = buffer;
            last.plans.clear();
            for draw in &self.frame {
                if let Some((_, range)) = &draw.batch {
                    last.plans.push((range.start, Arc::downgrade(&draw.plan)));
                    if dirty.contains(&((range.start - base) as usize)) {
                        draw.plan.append(&mut self.batch_refs);
                    }
                }
            }
            debug_assert_eq!(self.batch_refs.len(), dirty.len());
            if !upload(
                transparent_ref_offset(slot, slot_refs, dirty.start),
                &self.batch_refs,
            ) {
                for draw in &mut self.frame {
                    draw.batch = None;
                }
                return;
            }
            state.mixed_upload = Some(last);
        }
        self.stats.draws_saved = saved;
    }
}
