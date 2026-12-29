//! Keeps a payload that cannot upload yet from holding back every other one. A payload may block
//! the rest only for a limited time while a migration or a retirement makes room for it.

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

/// Returns the live capacity of `waiting` payloads that nothing is about to make room for, and of
/// starved ones, since steady replacements elsewhere retire something every frame. Payloads that
/// uploaded this frame have already given up their permits.
pub(super) fn release_blocked_payloads(
    arena: &ChunkGpuArena,
    waiting: &[(PublicationPermitSlot, bool)],
) {
    let room_is_coming = room_is_coming(arena);
    for (slot, starved) in waiting {
        if *starved || !room_is_coming {
            slot.release_live_payload();
        }
    }
}

/// Whether a migration or a retirement under way will free arena space.
pub(super) fn room_is_coming(arena: &ChunkGpuArena) -> bool {
    arena.migration.is_some() || !arena.retired_allocations.is_empty()
}
