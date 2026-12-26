//! Selects resident water needing sort without the frustum; face order depends only on camera position.
//! Camera turns therefore retain sorted groups and change only which ones are drawn.

use super::groups::{TransparentGroupInput, TransparentGroups, build_transparent_group};
use super::state::{TransparentAllocationIdentity, TransparentSortRuntime, ViewSortKey};
use crate::chunk::transparent::face_metric::TransparentFaceMetric;
use crate::chunk::transparent::residents::{
    TransparentLiquidResident, WaterCutoff, select_sorted_residents,
};
use crate::chunk::*;
use render_scene::{ChunkBiomeTints, ChunkRenderInstance, TransparentSortMetrics};

const CEILING_LOG_INTERVAL: Duration = Duration::from_secs(5);

/// Inclusive bounds of the sub-chunks near the camera.
type NearBox = ([i32; 3], [i32; 3]);

/// The last manifest and the inputs it was selected from.
#[derive(Debug)]
pub(in crate::chunk) struct TransparentManifest {
    /// The resident index revision it was selected at; `None` when seeded from elsewhere.
    revision: Option<u64>,
    tint_identity: ChunkBiomeTintIdentity,
    cutoff: Option<WaterCutoff>,
    /// A resident without an input must be retried on the next revision.
    complete: bool,
    allocations: Arc<[TransparentAllocationIdentity]>,
    /// Each allocation's sort input, parallel to `allocations`.
    groups: TransparentGroups,
    /// Whether any allocation lies in the cached near box.
    near: Option<(NearBox, bool)>,
}

/// Builds `resident`'s sort input from its instance, provided the instance still describes
/// exactly the allocation the resident was recorded from.
pub(in crate::chunk) fn build_resident_group(
    resident: &TransparentLiquidResident,
    instances: &Query<&ChunkRenderInstance>,
    arena: &ChunkGpuArena,
    biome_tints: &ChunkBiomeTints,
) -> Option<TransparentGroupInput> {
    let allocation = &arena.allocations.get(&resident.entity)?.gpu;
    let instance = instances.get(resident.entity).ok()?;
    if !transparent_allocation_is_exact(&resident.identity, allocation)
        || !transparent_allocation_matches(instance, allocation, biome_tints.table_identity())
    {
        return None;
    }
    build_transparent_group(instance, resident.identity.clone(), biome_tints).ok()
}

/// Retained addresses absent from the current manifest, in the same canonical order.
fn displaced<'a>(
    previous: &'a [TransparentAllocationIdentity],
    mut current: &'a [TransparentAllocationIdentity],
) -> impl Iterator<Item = &'a TransparentAllocationIdentity> {
    previous.iter().filter(move |old| {
        while current.first().is_some_and(|new| new.key < old.key) {
            current = &current[1..];
        }
        current.first() != Some(*old)
    })
}

/// Only displaced addresses need a physical residency check. Unchanged ones already
/// belong to the active manifest, including when it grew around them.
pub(super) fn sorted_addresses_are_resident(
    key: &ViewSortKey,
    active: &ViewSortKey,
    arena: &ChunkGpuArena,
) -> bool {
    if key.asset_identity != active.asset_identity || key.tint_identity != active.tint_identity {
        return false;
    }
    if Arc::ptr_eq(&key.sorted_allocations, &active.sorted_allocations) {
        return true;
    }
    let mut missing = displaced(&key.sorted_allocations, &active.sorted_allocations).peekable();
    if missing.peek().is_none() {
        return true;
    }
    let check = ViewSortKey {
        sorted_allocations: missing.cloned().collect(),
        ..key.clone()
    };
    // A reload may leave the old entity in its column pending removal.
    let resident = check
        .sorted_allocations
        .iter()
        .flat_map(|identity| {
            let current = arena
                .transparent_liquids
                .get(identity.key)
                .map(|resident| resident.entity);
            let pending = if arena.pending_removals.is_empty() {
                &[][..]
            } else {
                arena.allocations.in_column(identity.key.chunk())
            }
            .iter()
            .copied()
            .filter(|entity| arena.pending_removals.contains(entity));
            current.into_iter().chain(pending)
        })
        .filter_map(|entity| arena.allocations.get(&entity).map(|entry| &entry.gpu));
    transparent_snapshot_addresses_are_resident(
        &check,
        resident,
        arena
            .retired_allocations
            .iter()
            .map(|allocation| &allocation.identity),
        active.asset_identity,
        active.tint_identity,
    )
}

impl TransparentSortRuntime {
    /// Returns key-ordered sort inputs, rebuilding only for changed residents, tints or ceiling selection.
    /// Residents whose inputs are pending continue drawing directly until an upload makes them ready.
    pub(in crate::chunk) fn resident_manifest(
        &mut self,
        arena: &ChunkGpuArena,
        tint_identity: ChunkBiomeTintIdentity,
        camera_chunk: [i32; 3],
        mut build: impl FnMut(&TransparentLiquidResident) -> Option<TransparentGroupInput>,
        metrics: &TransparentSortMetrics,
    ) -> Arc<[TransparentAllocationIdentity]> {
        let residents = &arena.transparent_liquids;
        let revision = residents.revision();
        if let Some(manifest) = self.manifest.as_mut()
            && manifest.tint_identity == tint_identity
            && manifest
                .cutoff
                .is_none_or(|cutoff| cutoff.camera_chunk == camera_chunk)
            && let Some(previous) = manifest.revision
        {
            if previous == revision {
                return Arc::clone(&manifest.allocations);
            }
            if manifest.complete
                && let Some(cutoff) = manifest.cutoff
                && residents.changed_beyond(previous, cutoff)
            {
                manifest.revision = Some(revision);
                let sorted = manifest.allocations.len();
                report_ceiling(
                    &mut self.last_ceiling_log,
                    residents.sortable_count(tint_identity) - sorted,
                    sorted,
                    metrics,
                );
                return Arc::clone(&manifest.allocations);
            }
        }
        let selection = select_sorted_residents(
            &arena.transparent_liquids,
            tint_identity,
            camera_chunk,
            self.ref_ceiling,
        );
        // Both lists are in key order, so the previous inputs are reused by a merge.
        let previous = self.manifest.take();
        let (previous_allocations, previous_groups) =
            previous.as_ref().map_or((&[][..], &[][..]), |manifest| {
                (&manifest.allocations[..], &manifest.groups[..])
            });
        let mut cursor = 0;
        let mut allocations = Vec::with_capacity(selection.residents.len());
        let mut groups = Vec::with_capacity(selection.residents.len());
        for &resident in &selection.residents {
            let key = resident.identity.key;
            while cursor < previous_allocations.len() && previous_allocations[cursor].key < key {
                cursor += 1;
            }
            let reused = previous_groups
                .get(cursor)
                .filter(|group| {
                    group.identity == resident.identity && group.tint_identity == tint_identity
                })
                .map(Arc::clone);
            let Some(group) = reused.or_else(|| build(resident).map(Arc::new)) else {
                continue;
            };
            allocations.push(resident.identity.clone());
            groups.push(group);
        }
        if selection.excluded != 0 {
            report_ceiling(
                &mut self.last_ceiling_log,
                selection.excluded,
                allocations.len(),
                metrics,
            );
        }
        debug_assert!(allocations.windows(2).all(|pair| pair[0].key < pair[1].key));
        let allocations = Arc::<[TransparentAllocationIdentity]>::from(allocations);
        self.manifest = Some(TransparentManifest {
            revision: Some(revision),
            tint_identity,
            cutoff: selection.cutoff,
            complete: allocations.len() == selection.residents.len(),
            allocations: Arc::clone(&allocations),
            groups: groups.into(),
            near: None,
        });
        allocations
    }

    /// Starts from sort inputs already built for `allocations`, so the next manifest
    /// reuses them instead of building every input on the render thread.
    pub(in crate::chunk) fn seed_manifest(
        &mut self,
        allocations: Arc<[TransparentAllocationIdentity]>,
        groups: TransparentGroups,
        tint_identity: ChunkBiomeTintIdentity,
    ) {
        self.manifest = Some(TransparentManifest {
            revision: None,
            tint_identity,
            cutoff: None,
            complete: true,
            allocations,
            groups,
            near: None,
        });
    }

    /// The sort inputs of the current manifest, parallel to its allocations.
    pub(in crate::chunk) fn manifest_groups(&self) -> TransparentGroups {
        self.manifest
            .as_ref()
            .map_or_else(|| Arc::from([]), |manifest| Arc::clone(&manifest.groups))
    }

    /// Whether the GPU holds the manifest's water sorted for `camera`, with no newer order due.
    pub(in crate::chunk) fn order_is_current(&self, camera: Vec3) -> bool {
        self.gate.in_flight_generation().is_none()
            && self.state.staged.is_none()
            && self.state.pending_patch.is_empty()
            && self
                .state
                .committed()
                .zip(self.manifest.as_ref())
                .is_some_and(|(snapshot, manifest)| {
                    let metric = TransparentFaceMetric::new(camera);
                    snapshot.key.sorted_allocations == manifest.allocations
                        && snapshot.key.order_camera
                            == metric
                                .order_camera_with_near(manifest.has_near(metric.near_bounds()))
                })
    }

    /// Whether any manifest allocation is near `metric`'s camera, rechecked only when the
    /// near box or the manifest changes.
    pub(in crate::chunk) fn manifest_has_near(&mut self, metric: TransparentFaceMetric) -> bool {
        let Some(manifest) = self.manifest.as_mut() else {
            return false;
        };
        let bounds = metric.near_bounds();
        let near = manifest.has_near(bounds);
        manifest.near = Some((bounds, near));
        near
    }
}

impl TransparentManifest {
    /// Cached only for the same inclusive near box, regardless of camera rotation.
    fn has_near(&self, bounds: NearBox) -> bool {
        if let Some((cached, near)) = self.near
            && cached == bounds
        {
            return near;
        }
        any_key_in_box(&self.allocations, bounds)
    }
}

/// Counts one rejected selection even when only its excluded tail changed.
fn report_ceiling(
    last_log: &mut Option<Instant>,
    excluded: usize,
    sorted: usize,
    metrics: &TransparentSortMetrics,
) {
    metrics.update(|snapshot| {
        snapshot.ceiling_reject_count = snapshot.ceiling_reject_count.saturating_add(1);
    });
    let now = Instant::now();
    if last_log.is_none_or(|last| now.duration_since(last) >= CEILING_LOG_INTERVAL) {
        *last_log = Some(now);
        bevy::log::warn!(
            excluded,
            sorted,
            "transparent water exceeds the sort ceiling; the farthest sub-chunks draw unsorted"
        );
    }
}

/// Whether any of the key-sorted `allocations` lies in the inclusive sub-chunk box `bounds`,
/// in any dimension, found by binary searches over the box's few x and y columns.
fn any_key_in_box(allocations: &[TransparentAllocationIdentity], (min, max): NearBox) -> bool {
    let (Some(first), Some(last)) = (allocations.first(), allocations.last()) else {
        return false;
    };
    (first.key.dimension..=last.key.dimension).any(|dimension| {
        (min[0]..=max[0]).any(|x| {
            (min[1]..=max[1]).any(|y| {
                let start = SubChunkKey::new(dimension, x, y, min[2]);
                let index = allocations.partition_point(|identity| identity.key < start);
                allocations.get(index).is_some_and(|identity| {
                    identity.key <= SubChunkKey::new(dimension, x, y, max[2])
                })
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use render_scene::ChunkTextureAssetIdentity;

    /// One remesh among 10k residents needs just the displaced address, even after a key insertion.
    #[test]
    fn retained_addresses_follow_pending_then_exactly_retired_water() {
        let (device, _) = wgpu::Device::noop(&default());
        let mut arena = ChunkGpuArena::new(&RenderDevice::from(device));
        let mut old = crate::chunk::tests::retirement_test_allocation();
        let entity = Entity::from_bits(1);
        let tint = old.gpu.tint_identity;
        let asset = ChunkTextureAssetIdentity::new(1, 1);
        let address = |x: i32| {
            let start = (x + 5_000) as u32 * 8;
            TransparentAllocationIdentity::new(
                SubChunkKey::new(0, x, 0, 0),
                1,
                start..start + 8,
                100_000 + start..100_004 + start,
                x.unsigned_abs() + 10,
            )
        };
        let mut addresses = (-5_000..5_000).map(address).collect::<Vec<_>>();
        addresses[5_000] = TransparentAllocationIdentity::new(
            old.gpu.key,
            old.gpu.generation,
            old.gpu.liquid_range.clone().unwrap(),
            old.gpu.liquid_lighting_range.clone().unwrap(),
            old.gpu.metadata_index,
        );
        let retained = ViewSortKey::try_new([0.0; 3], addresses.clone(), asset, tint).unwrap();
        addresses[5_000] = address(0);
        addresses.push(address(5_001));
        let active = ViewSortKey::try_new([16.0, 0.0, 0.0], addresses, asset, tint).unwrap();
        assert_eq!(
            displaced(&retained.sorted_allocations, &active.sorted_allocations).collect::<Vec<_>>(),
            [&retained.sorted_allocations[5_000]],
        );
        let resident =
            |arena: &ChunkGpuArena| sorted_addresses_are_resident(&retained, &active, arena);
        assert!(!resident(&arena));
        arena.allocations.insert(entity, old.clone());
        arena.pending_removals.insert(entity);
        assert!(resident(&arena));
        arena.pending_removals.clear();
        arena.allocations.remove(&entity);
        arena
            .retired_allocations
            .push(RetiredArenaAllocation::full(entity, old.clone()));
        assert!(resident(&arena));
        old.gpu.generation += 1;
        arena.retired_allocations[0] = RetiredArenaAllocation::full(entity, old);
        assert!(!resident(&arena));
    }
}
