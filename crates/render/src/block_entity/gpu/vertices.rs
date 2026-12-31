//! Retained vertex buffers upload bounded disjoint changes through reusable staging.

use super::*;
use crate::upload_staging::FrameUploads;

/// Maximum copy ranges per list, bounding preparation and staging metadata.
const MAX_UPLOAD_RANGES: usize = 16;
/// Whole vertices compared together before refining each dirty page's endpoints.
const COMPARE_VERTICES: usize = COMPARE_BLOCK_BYTES / VERTEX_BYTES as usize;

/// The blended queue reads retained lists before the current upload.
pub(super) fn has_blended_lists(gpu: Res<BlockEntityGpu>) -> bool {
    gpu.overlay.count != 0
        || gpu.outline.count != 0
        || gpu.crack.count != 0
        || gpu.additive.count != 0
}

/// Bindings are needed only for nonempty lists after upload.
pub(super) fn has_draws(gpu: Res<BlockEntityGpu>) -> bool {
    gpu.solid.count != 0 || gpu.decal.count != 0 || gpu.portal.count != 0 || has_blended_lists(gpu)
}

/// One storage buffer of vertices with its live count and bind group.
pub(super) struct VertexList {
    pub(super) buffer: Option<Buffer>,
    capacity_vertices: u64,
    pub(super) count: u32,
    pub(super) bind_group: Option<BindGroup>,
    pub(super) runs: Vec<render_model::block_entity::draw_ranges::DrawRun>,
    dirty: Vec<Range<usize>>,
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
impl BlockEntityGpu {
    /// Apply the same view-cone clipping to retained solid, decal and portal lists.
    pub(crate) fn capture(
        &self,
        out: &mut crate::fast_replay::draws::Capture,
        id: DrawFunctionId,
        f: &bevy::render::render_phase::DrawFunctionsInternal<Opaque3d>,
        pipeline: &RenderPipeline,
    ) -> Option<()> {
        let lists = [
            (f.get_id::<DrawSolidCommands>(), &self.solid),
            (f.get_id::<DrawDecalCommands>(), &self.decal),
            (f.get_id::<DrawPortalCommands>(), &self.portal),
        ];
        let (_, list) = lists.into_iter().find(|(draw, _)| *draw == Some(id))?;
        Self::capture_list(out, pipeline, list, false, 0..list.count)
    }

    /// Selection edges expand in the vertex shader. Damage and highlight share storage.
    pub(crate) fn capture_transparent(
        &self,
        out: &mut crate::fast_replay::draws::Capture,
        id: DrawFunctionId,
        f: &bevy::render::render_phase::DrawFunctionsInternal<Transparent3d>,
        pipeline: &RenderPipeline,
    ) -> Option<()> {
        let id = Some(id);
        let outline = id == f.get_id::<DrawOutlineCommands>();
        let highlight = id == f.get_id::<DrawHighlightCommands>();
        let crack = highlight || id == f.get_id::<DrawCrackCommands>();
        let list = if outline {
            &self.outline
        } else if id == f.get_id::<DrawOverlayCommands>() {
            &self.overlay
        } else if id == f.get_id::<DrawAdditiveCommands>() {
            &self.additive
        } else if crack {
            &self.crack
        } else {
            return None;
        };
        let keep = if crack {
            crack_vertices(list.count, self.frame_crack_count, highlight)
        } else {
            0..list.count
        };
        Self::capture_list(out, pipeline, list, outline, keep)
    }

    /// Use the same fallback matrix as DrawList when extraction omitted the combined matrix.
    fn capture_list(
        out: &mut crate::fast_replay::draws::Capture,
        pipeline: &RenderPipeline,
        list: &VertexList,
        outline: bool,
        keep: Range<u32>,
    ) -> Option<()> {
        let view = out.world.get::<ExtractedView>(out.entity)?;
        let groups: [&wgpu::BindGroup; 2] = [list.bind_group.as_ref()?, out.light?];
        let matrix = view
            .clip_from_world
            .unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
        Self::replay_ranges(&list.runs, matrix, outline, keep, |range| {
            out.push(pipeline, &groups, range, 0..1);
        });
        Some(())
    }

    /// Preserve shader-expanded outlines and clip visible runs to the selected sublist.
    pub(crate) fn replay_ranges(
        runs: &[render_model::block_entity::draw_ranges::DrawRun],
        matrix: bevy::math::Mat4,
        outline: bool,
        keep: Range<u32>,
        mut emit: impl FnMut(Range<u32>),
    ) {
        if outline {
            emit(0..keep.end / 2 * BLOCK_SELECTION_VERTICES_PER_EDGE);
            return;
        }
        for range in render_model::block_entity::draw_ranges::visible_ranges(runs, matrix) {
            let range = range.start.max(keep.start)..range.end.min(keep.end);
            if !range.is_empty() {
                emit(range);
            }
        }
    }
}

impl VertexList {
    pub(super) const fn new() -> Self {
        Self {
            buffer: None,
            capacity_vertices: 0,
            count: 0,
            bind_group: None,
            runs: Vec::new(),
            dirty: Vec::new(),
        }
    }

    /// Keeps the live prefix current, writing only bounded dirty ranges unless storage grows.
    /// False when out of memory left the previous list in place; the caller keeps `previous`.
    #[must_use]
    pub(super) fn upload(
        &mut self,
        previous: &[BlockEntityVertex],
        vertices: &[BlockEntityVertex],
        upload: &FrameUploads<'_>,
        label: &'static str,
    ) -> bool {
        self.upload_spans(previous, vertices, None, upload, label)
    }

    /// A matching layout version limits byte comparisons to its animated spans.
    #[must_use]
    pub(super) fn upload_spans(
        &mut self,
        previous: &[BlockEntityVertex],
        vertices: &[BlockEntityVertex],
        spans: Option<&[Range<usize>]>,
        upload: &FrameUploads<'_>,
        label: &'static str,
    ) -> bool {
        if vertices.is_empty() {
            self.count = 0;
            render_model::block_entity::draw_ranges::rebuild_runs(&mut self.runs, vertices);
            return true;
        }
        let needed = vertices.len() as u64;
        let reallocated = self.buffer.is_none() || self.capacity_vertices < needed;
        if reallocated {
            let capacity = needed.next_power_of_two().max(MIN_BUFFER_VERTICES);
            let Some(buffer) = crate::gpu_allocation::buffer(
                &upload.device,
                &BufferDescriptor {
                    label: Some(label),
                    size: capacity * VERTEX_BYTES,
                    usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            ) else {
                // Out of memory keeps drawing the previous list; the next call reallocates.
                return false;
            };
            self.buffer = Some(buffer);
            self.capacity_vertices = capacity;
            self.bind_group = None;
            self.dirty.clear();
            self.dirty.push(0..vertices.len());
        } else {
            let changed = if let Some(spans) = spans.filter(|_| previous.len() == vertices.len()) {
                animated_changes(previous, vertices, spans, &mut self.dirty)
            } else {
                changed_ranges(previous, vertices, &mut self.dirty)
            };
            if !changed {
                return true;
            }
        }
        self.count = u32::try_from(vertices.len()).unwrap_or(0);
        render_model::block_entity::draw_ranges::rebuild_runs(&mut self.runs, vertices);
        if let Some(buffer) = &self.buffer {
            let mut writes = [(&**buffer, 0, &[][..]); MAX_UPLOAD_RANGES];
            for (write, range) in writes.iter_mut().zip(&self.dirty) {
                *write = (
                    buffer,
                    range.start as u64 * VERTEX_BYTES,
                    bytemuck::cast_slice(&vertices[range.clone()]),
                );
            }
            upload.write_batch(&writes[..self.dirty.len()]);
        }
        true
    }
}

/// Vertices of `vertices` that must be written over a buffer holding `previous`, or `None`
/// when both lists are bytewise identical. Bytes, not float values, are compared, so signed
/// zeros and NaN payloads are never skipped.
#[cfg(test)]
pub(super) fn changed_span(
    previous: &[BlockEntityVertex],
    vertices: &[BlockEntityVertex],
) -> Option<Range<usize>> {
    let start = matching_prefix(previous, vertices);
    if previous.len() != vertices.len() {
        return Some(start..vertices.len());
    }
    if start == vertices.len() {
        return None;
    }
    let end = vertices.len() - matching_suffix(&previous[start..], &vertices[start..]);
    Some(start..end)
}

/// Number of leading vertices whose bytes are equal in both lists.
fn matching_prefix(left: &[BlockEntityVertex], right: &[BlockEntityVertex]) -> usize {
    let shared = left.len().min(right.len());
    let left: &[u8] = bytemuck::cast_slice(&left[..shared]);
    let right: &[u8] = bytemuck::cast_slice(&right[..shared]);
    let mut start = 0;
    while start < left.len() {
        #[cfg(test)]
        PREFIX_PAGES.with(|count| count.set(count.get() + 1));
        let end = (start + COMPARE_BLOCK_BYTES).min(left.len());
        if left[start..end] != right[start..end] {
            let byte = left[start..end]
                .iter()
                .zip(&right[start..end])
                .position(|(a, b)| a != b)
                .map_or(end, |offset| start + offset);
            return byte / VERTEX_BYTES as usize;
        }
        start = end;
    }
    shared
}

/// Number of trailing vertices whose bytes are equal in two lists of the same length.
fn matching_suffix(left: &[BlockEntityVertex], right: &[BlockEntityVertex]) -> usize {
    debug_assert_eq!(left.len(), right.len());
    let left: &[u8] = bytemuck::cast_slice(left);
    let right: &[u8] = bytemuck::cast_slice(right);
    let mut end = left.len();
    while end > 0 {
        let start = end.saturating_sub(COMPARE_BLOCK_BYTES);
        if left[start..end] != right[start..end] {
            let byte = left[start..end]
                .iter()
                .zip(&right[start..end])
                .rposition(|(a, b)| a != b)
                .map_or(start, |offset| start + offset);
            return (left.len() - byte - 1) / VERTEX_BYTES as usize;
        }
        end = start;
    }
    left.len() / VERTEX_BYTES as usize
}

/// Merges touching writes and keeps the last slot for all remaining changes.
fn record(ranges: &mut Vec<Range<usize>>, range: Range<usize>) {
    let full = ranges.len() == MAX_UPLOAD_RANGES;
    if let Some(last) = ranges.last_mut()
        && (last.end == range.start || full)
    {
        last.end = range.end;
    } else {
        ranges.push(range);
    }
}

/// Compares against the actual uploaded frame, even if extraction skipped intermediate poses.
fn animated_changes(
    previous: &[BlockEntityVertex],
    vertices: &[BlockEntityVertex],
    spans: &[Range<usize>],
    ranges: &mut Vec<Range<usize>>,
) -> bool {
    ranges.clear();
    for span in spans {
        let left = &previous[span.clone()];
        let right = &vertices[span.clone()];
        let skip = matching_prefix(left, right);
        if skip < right.len() {
            let end = span.end - matching_suffix(&left[skip..], &right[skip..]);
            record(ranges, span.start + skip..end);
        }
    }
    !ranges.is_empty()
}

/// Finds disjoint dirty pages without allocating after warmup; byte equality preserves NaNs
/// and signed zeros. Length changes write the shifted tail. Excess ranges join the last one.
fn changed_ranges(
    previous: &[BlockEntityVertex],
    vertices: &[BlockEntityVertex],
    ranges: &mut Vec<Range<usize>>,
) -> bool {
    ranges.clear();
    if previous.len() != vertices.len() {
        let start = matching_prefix(previous, vertices);
        if start < vertices.len() {
            ranges.push(start..vertices.len());
        }
        return true;
    }
    let mut first = 0;
    while first < vertices.len() {
        let end = (first + COMPARE_VERTICES).min(vertices.len());
        let left = &previous[first..end];
        let right = &vertices[first..end];
        let skip = matching_prefix(left, right);
        if skip < right.len() {
            let start = first + skip;
            let end = end - matching_suffix(&left[skip..], &right[skip..]);
            record(ranges, start..end);
        }
        first = end;
    }
    !ranges.is_empty()
}

#[cfg(test)]
thread_local! {
    static PREFIX_PAGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versioned_animation_skips_settled_pages_between_moving_spans() {
        let previous = vec![BlockEntityVertex::default(); COMPARE_VERTICES * 30];
        let mut current = previous.clone();
        let last = current.len() - 1;
        current[2].position[1] = 1.0;
        current[last].uv[0] = -0.0;
        let mut dirty = Vec::new();
        PREFIX_PAGES.set(0);
        assert!(animated_changes(
            &previous,
            &current,
            &[0..6, last - 5..last + 1],
            &mut dirty
        ));
        assert_eq!(dirty, [2..3, last..last + 1]);
        assert_eq!(PREFIX_PAGES.get(), 2);
    }

    #[test]
    fn sparse_pages_are_compared_once() {
        let original = vec![BlockEntityVertex::default(); COMPARE_VERTICES * 12];
        let mut next = original.clone();
        next[0].position[0] = 1.0;
        next[COMPARE_VERTICES * 11].position[0] = 1.0;
        PREFIX_PAGES.with(|count| count.set(0));
        assert!(changed_ranges(&original, &next, &mut Vec::new()));
        assert_eq!(
            PREFIX_PAGES.with(std::cell::Cell::get),
            next.len().div_ceil(COMPARE_VERTICES)
        );
    }

    #[test]
    fn dirty_vertex_ranges_take_one_pool_lock() {
        use crate::upload_staging::BufferUploadStaging;
        use bevy::ecs::system::SystemState;
        let (device, queue) = wgpu::Device::noop(&Default::default());
        let device = RenderDevice::from(device);
        let mut world = World::new();
        world.insert_resource(BufferUploadStaging::new(&device));
        world.insert_resource(device);
        world.insert_resource(RenderQueue::new(queue));
        let mut state = SystemState::<FrameUploads>::new(&mut world);
        let upload = state.get(&world).unwrap();
        let staging = world.resource::<BufferUploadStaging>();
        let mut list = VertexList::new();
        let original = vec![BlockEntityVertex::default(); COMPARE_VERTICES * 12];
        assert!(list.upload(&[], &original, &upload, "dirty vertex fixture"));
        let mut next = original.clone();
        next[0].position[0] = 1.0;
        next[COMPARE_VERTICES * 10].position[0] = 1.0;
        let before = staging.stats();
        assert!(list.upload(&original, &next, &upload, "dirty vertex fixture"));
        let after = staging.stats();
        assert_eq!(after.staged_writes - before.staged_writes, 2);
        assert_eq!(after.batches - before.batches, 1);
        assert_eq!(after.fallback_writes, 0);
    }

    /// Out of memory keeps drawing the previous list and reallocates on the next upload.
    #[test]
    fn failed_growth_keeps_the_previous_list() {
        use crate::upload_staging::BufferUploadStaging;
        use bevy::ecs::system::SystemState;
        let (device, queue) = wgpu::Device::noop(&Default::default());
        let device = RenderDevice::from(device);
        let mut world = World::new();
        world.insert_resource(BufferUploadStaging::new(&device));
        world.insert_resource(device);
        world.insert_resource(RenderQueue::new(queue));
        let mut state = SystemState::<FrameUploads>::new(&mut world);
        let upload = state.get(&world).unwrap();
        let mut list = VertexList::new();
        let small = vec![BlockEntityVertex::default(); 4];
        assert!(list.upload(&[], &small, &upload, "growth fixture"));
        let large = vec![BlockEntityVertex::default(); MIN_BUFFER_VERTICES as usize + 1];
        {
            let _failure = crate::gpu_allocation::inject(|label, _| label == "growth fixture");
            assert!(!list.upload(&small, &large, &upload, "growth fixture"));
        }
        assert_eq!(list.count, 4);
        assert_eq!(list.capacity_vertices, MIN_BUFFER_VERTICES);
        assert!(list.upload(&small, &large, &upload, "growth fixture"));
        assert_eq!(list.count as usize, large.len());
    }

    #[test]
    fn sparse_updates_reconstruct_all_bytes_without_copying_the_unchanged_gap() {
        let original = vec![BlockEntityVertex::default(); COMPARE_VERTICES * 12];
        let mut next = original.clone();
        next[7].position[0] = -0.0;
        next[COMPARE_VERTICES * 10 + 3].position[1] = f32::from_bits(0x7fc0_0001);
        let mut ranges = Vec::new();
        assert!(changed_ranges(&original, &next, &mut ranges));
        assert_eq!(ranges.len(), 2);
        assert!(ranges.iter().map(Range::len).sum::<usize>() < next.len() / 4);
        let mut applied = original;
        for range in ranges {
            applied[range.clone()].copy_from_slice(&next[range]);
        }
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&applied),
            bytemuck::cast_slice::<_, u8>(&next)
        );
    }

    #[test]
    fn dirty_range_ceiling_and_length_changes_preserve_the_live_prefix() {
        let original = vec![BlockEntityVertex::default(); COMPARE_VERTICES * MAX_UPLOAD_RANGES * 4];
        let mut next = original.clone();
        for index in (0..next.len()).step_by(COMPARE_VERTICES * 2) {
            next[index].uv[0] = 1.0;
        }
        let mut ranges = Vec::new();
        assert!(changed_ranges(&original, &next, &mut ranges));
        assert!(ranges.len() <= MAX_UPLOAD_RANGES);
        let mut applied = original.clone();
        for range in &ranges {
            applied[range.clone()].copy_from_slice(&next[range.clone()]);
        }
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&applied),
            bytemuck::cast_slice::<_, u8>(&next)
        );
        assert!(!changed_ranges(&next, &next, &mut ranges));
        assert!(ranges.is_empty());
        assert!(changed_ranges(&original, &original[..5], &mut ranges));
        assert!(ranges.is_empty());
        next.push(BlockEntityVertex::default());
        assert!(changed_ranges(&original, &next, &mut ranges));
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0], 0..next.len());
    }
}
