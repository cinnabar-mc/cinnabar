//! Room held for a section that gave up its resident ranges so that its replacement can upload.

use super::*;

/// The ranges a replacement can upload into once the GPU is done with its predecessor's. Another
/// payload taking them would leave the section undrawn.
#[derive(Debug)]
pub(in crate::chunk) struct ReservedRoom {
    pub(in crate::chunk) entity: Entity,
    quads: Range<u32>,
    geometry_stream_words: Range<u32>,
    biome_words: Range<u32>,
}

impl ReservedRoom {
    /// Room within the adapter's limits for the streams that replace `resident`, once it has left
    /// the arena.
    pub(in crate::chunk) fn once_retired(
        arena: &ChunkGpuArena,
        resident: &RetiredArenaAllocation,
        required: GeometryStreamCounts,
        biome_required: u32,
    ) -> Option<Self> {
        let limits = arena.limits;
        Some(Self {
            entity: resident.entity,
            quads: range_once_freed(
                arena.quad_len,
                &arena.free_quads,
                &resident.quad,
                required.cube,
                limits.max_quad_items,
                1,
            )?,
            geometry_stream_words: range_once_freed(
                arena.geometry_stream_len,
                &arena.free_geometry_stream_words,
                &resident.geometry,
                required.layout()?.word_count,
                limits.max_geometry_stream_words,
                SHARED_GEOMETRY_ALIGNMENT_WORDS,
            )?,
            biome_words: range_once_freed(
                arena.biome_len,
                &arena.free_biomes,
                &resident.biome,
                biome_required,
                limits.max_biome_words,
                1,
            )?,
        })
    }

    /// The ranges already planned for `entity`, while growth or a spent frame delays its upload.
    pub(in crate::chunk) fn planned(entity: Entity, ranges: &FreshChunkRanges) -> Self {
        let [quads, geometry_stream_words, biome_words] = planned_ranges(ranges);
        Self {
            entity,
            quads,
            geometry_stream_words,
            biome_words,
        }
    }

    /// Room for the section's current streams while its predecessor still holds ranges, or none
    /// when they outgrew it.
    pub(in crate::chunk) fn refit(
        &self,
        arena: &ChunkGpuArena,
        required: GeometryStreamCounts,
        biome_required: u32,
    ) -> Option<Self> {
        let mut retired = arena.retired_allocations.iter().rev();
        let resident = retired.find(|retired| retired.entity == self.entity)?;
        Self::once_retired(arena, resident, required, biome_required)
    }

    /// Whether the section still waits for its own ranges to retire or for the arena to grow.
    pub(in crate::chunk) fn is_coming(&self, arena: &ChunkGpuArena) -> bool {
        let mut retired = arena.retired_allocations.iter();
        arena.migration.is_some() || retired.any(|retired| retired.entity == self.entity)
    }

    /// Whether another payload planned at `ranges` would take any of this room.
    pub(in crate::chunk) fn overlaps(&self, ranges: &FreshChunkRanges) -> bool {
        [&self.quads, &self.geometry_stream_words, &self.biome_words]
            .into_iter()
            .zip(planned_ranges(ranges))
            .any(|(held, taken)| held.start < taken.end && taken.start < held.end)
    }
}

/// The quad, geometry stream and biome ranges of a planned allocation; an unused one is empty at 0.
fn planned_ranges(ranges: &FreshChunkRanges) -> [Range<u32>; 3] {
    [
        (ranges.quad_start, ranges.quad_capacity),
        (
            ranges.geometry_stream_start,
            ranges.geometry_stream_capacity,
        ),
        (ranges.biome_start, ranges.biome_capacity),
    ]
    .map(|(start, capacity)| start..start + capacity)
}

/// Where `required` items fit in one stream now or once `held` is free. Copying the free list to
/// find out costs too much here. Open space past `len` is taken from its far end, which leaves the
/// near end to other payloads.
fn range_once_freed(
    len: usize,
    free: &FreeRanges,
    held: &Option<(Range<u32>, u32)>,
    required: u32,
    max_items: usize,
    alignment: u32,
) -> Option<Range<u32>> {
    let start = if let Some((start, next_len)) =
        probe_aligned_range(len, free, required, max_items, alignment)
    {
        if next_len > len {
            (max_items as u32 - required) / alignment * alignment
        } else {
            start
        }
    } else {
        let (range, capacity) = held.as_ref()?;
        let hole = free.merged(range.start..range.start + capacity);
        let end = if hole.end as usize == len {
            max_items
        } else {
            hole.end as usize
        };
        checked_align_up(hole.start, alignment)
            .filter(|&start| start as usize + required as usize <= end)?
    };
    Some(start..start + required)
}
