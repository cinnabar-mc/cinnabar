//! Keeps a payload that cannot upload yet from holding back every other one. A payload may block
//! the rest only while a migration or a retirement is about to make room for it.

use super::publication_removals::retire_resident;
use crate::chunk::*;
use render_scene::ChunkRenderInstance;

/// Returns the live capacity of payloads built for other tints. They cannot upload, and their
/// replacements need what they hold.
pub(super) fn release_obsolete_payloads(
    candidates: &[GpuUpdateCandidate],
    instances: &Query<(Entity, &ChunkRenderInstance)>,
    active: ChunkBiomeTintIdentity,
) {
    for candidate in candidates {
        if !chunk_tint_identity_is_active(candidate.tint_identity, active)
            && let Ok((_, instance)) = instances.get(candidate.entity)
            && let Some(slot) = &instance.publication_permit
        {
            slot.release_live_payload();
        }
    }
}

/// Returns the live capacity of `waiting` payloads once nothing is about to make room for them.
pub(super) fn release_blocked_payloads(arena: &ChunkGpuArena, waiting: &[PublicationPermitSlot]) {
    if !room_is_coming(arena) {
        for slot in waiting {
            slot.release_live_payload();
        }
    }
}

/// Retires the resident that `instance` replaces when the arena can hold the payload only without
/// it; keeping both would leave the replacement waiting forever. The section goes undrawn until
/// the GPU frees the ranges.
pub(super) fn retire_to_make_room(
    arena: &mut ChunkGpuArena,
    resident: RetiredArenaAllocation,
    instance: &ChunkRenderInstance,
    required: GeometryStreamCounts,
) -> bool {
    let biome_words = if biome_record_is_fallback(&instance.biome) {
        0
    } else {
        instance.biome.words().len() as u32
    };
    let makes_room =
        !room_is_coming(arena) && fits_once_retired(arena, &resident, required, biome_words);
    if makes_room {
        retire_resident(arena, resident);
    }
    makes_room
}

fn room_is_coming(arena: &ChunkGpuArena) -> bool {
    arena.migration.is_some() || !arena.retired_allocations.is_empty()
}
