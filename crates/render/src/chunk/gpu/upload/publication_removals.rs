use crate::chunk::*;
use render_scene::{ChunkRenderInstance, ChunkUploadAcknowledgements, ChunkUploadBudget};

/// Returns whether retirement capacity deferred a resident removal this frame.
/// The independent zero-byte operation allowance is not retirement pressure.
pub(super) fn prepare_publication_removals(
    arena: &mut ChunkGpuArena,
    budget: ChunkUploadBudget,
    gpu_removals: &ChunkGpuRemovalQueue,
    acknowledgements: &ChunkUploadAcknowledgements,
    mut terrain_generations: Option<
        &mut crate::dropped_item_render::terrain_items::TerrainItemMeshGenerations,
    >,
) -> bool {
    let mut retirement_pressure = false;
    let maximum_zero_byte_operations = budget
        .max_zero_byte_operations_per_frame
        .min(PublicationServiceConfig::DEFAULT.maximum_zero_byte_operations_per_frame);
    let mut zero_byte_operations = 0;
    let mut physically_removed_keys = HashSet::new();
    let urgent_removal_keys = gpu_removals.urgent_keys();
    let mut pending_removal_entities = arena.pending_removals.iter().copied().collect::<Vec<_>>();
    pending_removal_entities.sort_by_key(|entity| {
        arena
            .allocations
            .get(entity)
            .is_none_or(|allocation| !urgent_removal_keys.contains(&allocation.gpu.key))
    });
    for entity in pending_removal_entities {
        let Some(allocation) = arena.allocations.get(&entity).cloned() else {
            arena.pending_removals.remove(&entity);
            continue;
        };
        if zero_byte_operations >= maximum_zero_byte_operations {
            break;
        }
        let allocation_key = allocation.gpu.key;
        // Opaque buffers can still be read by a submitted frame just like
        // liquid buffers. Retire every allocation behind the same completion
        // fence so a removal cannot recycle its ranges while the GPU is using
        // them.
        let retirement = RetiredArenaAllocation::full(entity, allocation);
        let bytes = retirement.owned_bytes();
        if !arena.retirement_budget.can_reserve(1, bytes) {
            retirement_pressure = true;
            continue;
        }
        retire_resident(arena, retirement);
        physically_removed_keys.insert(allocation_key);
        arena.pending_removals.remove(&entity);
        zero_byte_operations = zero_byte_operations.saturating_add(1);
    }

    let completed_removals = gpu_removals.take_ready(maximum_zero_byte_operations, |key| {
        if physically_removed_keys.contains(&key) {
            return true;
        }
        if zero_byte_operations >= maximum_zero_byte_operations {
            return false;
        }
        if arena.allocations.covers(key) {
            return false;
        }
        zero_byte_operations = zero_byte_operations.saturating_add(1);
        true
    });
    for pending in completed_removals {
        if pending
            .token
            .is_some_and(|token| !acknowledgements.try_reserve(pending.key, token))
        {
            gpu_removals
                .requeue(pending)
                .unwrap_or_else(|_| unreachable!("taking one removal frees one mailbox slot"));
            continue;
        }
        let permit = match pending.permit.into_gpu_prepared() {
            Ok(permit) => permit,
            Err(permit) => {
                if let Some(token) = pending.token {
                    acknowledgements.cancel(pending.key, token);
                }
                drop(permit);
                continue;
            }
        };
        if let Some(token) = pending.token {
            if let Some(source) = &pending.publications {
                source.record(
                    pending.key,
                    token.generation,
                    pending.kind == render_api::TerrainRemovalKind::Empty,
                );
            }
            acknowledgements.complete(pending.key, token, Instant::now());
            if let Some(terrain) = terrain_generations.as_deref_mut() {
                terrain.record(pending.key, token.generation);
            }
        }
        let retired = permit.retire();
        debug_assert!(retired);
    }
    retirement_pressure
}

/// Stops drawing a resident at once and retires its ranges. The retirement budget must have room
/// for it.
pub(super) fn withdraw_resident(
    arena: &mut ChunkGpuArena,
    commands: &mut Commands,
    coverage: Option<&mut crate::chunk::TerrainCoverage>,
    resident: RetiredArenaAllocation,
) {
    commands
        .entity(resident.entity)
        .remove::<GpuChunkAllocation>();
    if let Some(coverage) = coverage {
        coverage.invalidate_column(resident.identity.key.chunk());
    }
    retire_resident(arena, resident);
}

/// Moves a resident allocation behind the GPU completion fence that frees its ranges. The
/// retirement budget must have room for it.
fn retire_resident(arena: &mut ChunkGpuArena, resident: RetiredArenaAllocation) {
    let (entity, key) = (resident.entity, resident.identity.key);
    arena.record_transparent_model_change(entity, None);
    arena
        .allocations
        .remove(&entity)
        .expect("a retiring resident keeps its arena allocation");
    arena.transparent_liquids.forget(entity, key);
    assert!(
        arena
            .retirement_budget
            .try_reserve(1, resident.owned_bytes())
    );
    arena.retired_allocations.push(resident);
}

/// Room for `instance` once the resident it replaces is withdrawn, or none when that would not
/// make enough. Keeping both would leave the replacement waiting forever. The section goes undrawn
/// until the GPU frees the ranges, so the room must stay reserved for it.
pub(super) fn room_once_withdrawn(
    arena: &ChunkGpuArena,
    resident: &RetiredArenaAllocation,
    instance: &ChunkRenderInstance,
    required: GeometryStreamCounts,
) -> Option<ReservedRoom> {
    let biome_words = if biome_record_is_fallback(&instance.biome) {
        0
    } else {
        instance.biome.words().len() as u32
    };
    ReservedRoom::once_retired(arena, resident, required, biome_words)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::render::renderer::RenderDevice;
    use render_scene::ChunkUploadToken;

    /// Measures one frame acknowledging `receipts` air sections beside `residents` allocations.
    fn acknowledge_air(residents: i32, receipts: i32) -> test_alloc::Allocations {
        let (device, _) = wgpu::Device::noop(&default());
        let mut arena = ChunkGpuArena::new(&RenderDevice::from(device));
        for x in 0..residents {
            let mut allocation = crate::chunk::tests::retirement_test_allocation();
            allocation.gpu.key = SubChunkKey::new(0, x, 0, 0);
            arena
                .allocations
                .insert(Entity::from_raw_u32(x as u32).unwrap(), allocation);
        }
        let config = PublicationServiceConfig::DEFAULT;
        let allowance = render_api::PublicationAllowance::new(config);
        let count = receipts as usize;
        allowance.begin_frame(1, count, 0, count, config.maximum_frame_items);
        let removals = ChunkGpuRemovalQueue::default();
        for x in 0..receipts {
            let permit = allowance.try_admit_zero_byte().unwrap();
            let permit = permit.into_handoff().unwrap().into_render_entity().unwrap();
            let pending = PendingGpuRemoval {
                publications: None,
                kind: render_api::TerrainRemovalKind::Empty,
                key: SubChunkKey::new(0, x, 1, 0),
                token: Some(ChunkUploadToken {
                    generation: 1,
                    dirty_since: Instant::now(),
                }),
                priority: render_scene::ChunkUploadPriority::new(0.0),
                permit,
            };
            assert!(removals.push(pending).is_ok());
        }
        let acknowledgements = ChunkUploadAcknowledgements::default();
        let budget = ChunkUploadBudget::new(8, u64::MAX);
        let (pressure, allocated) = test_alloc::measure(|| {
            prepare_publication_removals(&mut arena, budget, &removals, &acknowledgements, None)
        });
        assert!(!pressure);
        assert_eq!(acknowledgements.drain().len(), count);
        assert_eq!(allowance.live_permits(), 0);
        allocated
    }

    /// Air receipts look their sections up, so their memory cost ignores the resident terrain.
    #[test]
    fn air_receipts_cost_the_same_beside_any_amount_of_terrain() {
        assert_eq!(acknowledge_air(5_000, 32), acknowledge_air(1, 32));
    }
}
