//! Checked publication of direct-occlusion records and their readback ring.

use super::super::model::CullRecord;
use super::*;

/// Retains the last admitted solids and their camera-cell order.
#[derive(Default)]
pub(in crate::chunk) struct SolidOrder {
    inputs: Vec<(Entity, SubChunkKey, MainEntity)>,
    cell: Option<[i32; 3]>,
    sorted: Arc<[(Entity, MainEntity)]>,
}

impl SolidOrder {
    /// Rebuilds when a candidate, owner, position or the camera cell changes.
    pub(super) fn update(
        &mut self,
        candidates: impl Iterator<Item = (Entity, SubChunkKey, MainEntity)>,
        cell: [i32; 3],
    ) -> Arc<[(Entity, MainEntity)]> {
        if super::super::queue::replace_order(&mut self.inputs, candidates)
            || self.cell != Some(cell)
        {
            self.cell = Some(cell);
            self.sorted = front_to_back_cube_entities(
                self.inputs
                    .iter()
                    .map(|&(entity, key, main)| ((entity, main), key)),
                cell,
            )
            .into();
        }
        Arc::clone(&self.sorted)
    }
}

impl DirectOcclusion {
    /// Only a common frustum can rule out an edit for both applied and in-flight verdicts.
    fn verdict_frustum(&self) -> Option<Frustum> {
        let (_, basis, frustum) = self.last_view?;
        (self.history.world() == basis.world
            && self.history.active_basis().is_none_or(|old| *old == basis)
            && self
                .verdicts
                .tags
                .iter()
                .flatten()
                .all(|tag| tag.basis.world != basis.world || tag.basis == basis))
        .then_some(frustum)
    }

    /// Tests both sides of moves before replacing the old records, invalidating at most once.
    pub(super) fn sync_records(
        &mut self,
        changed: &ChangedAllocations,
        removed: impl Iterator<Item = Entity>,
        tint: ChunkBiomeTintIdentity,
        hidden: &ChunkHiddenEntities,
    ) {
        let frustum = self.verdict_frustum();
        let bounds = bounds::aabb(true);
        let visible = |record: &CullRecord| {
            frustum.as_ref().is_none_or(|frustum| {
                let origin = Vec3::from_array(record.origin.map(|axis| axis as f32));
                visibility::bevy_visible(frustum, origin, &bounds)
            })
        };
        let mut uncovered = self.tint.replace(tint).is_some_and(|old| old != tint);
        for &entity in hidden.changes() {
            uncovered |= self.table.record(entity).is_some_and(visible);
        }
        for entity in removed {
            if self.table.contains(entity) {
                uncovered |= self.table.record(entity).is_none_or(visible);
                self.table.remove(entity);
                self.generations.remove(&entity);
            }
        }
        let none = HashSet::new();
        for (entity, allocation, instance) in changed {
            let record = cull_record(allocation, instance);
            let slot = allocation.metadata_index;
            let fresh = !self.table.contains(entity);
            let same = self.generations.insert(entity, allocation.generation)
                == Some(allocation.generation)
                && self.table.record(entity) == Some(&record);
            if fresh || !same {
                let relevant =
                    visible(&record) || (!fresh && self.table.record(entity).is_none_or(visible));
                if relevant {
                    uncovered |= !fresh;
                    self.history.assign(slot, self.frame);
                } else {
                    self.history.reset_slot(slot, self.frame);
                }
            }
            self.table
                .update(entity, slot, allocation.tint_identity, record, &none);
        }
        if uncovered {
            self.history.invalidate_world();
            self.stats.world_invalidations += 1;
        }
        self.table.trim();
    }

    /// Keeps old storage on failure without publishing an incomplete table.
    pub(super) fn upload(
        &mut self,
        uploads: &crate::upload_staging::FrameUploads,
    ) -> Result<(), crate::gpu_allocation::TerrainWriteError> {
        let device = &*uploads.device;
        let slots = self.table.slot_count();
        if self
            .storage
            .as_ref()
            .is_none_or(|storage| storage.capacity < slots)
        {
            let Some(capacity) = OcclusionStorage::capacity(&device.limits(), slots) else {
                return Err(crate::gpu_allocation::TerrainWriteError);
            };
            #[cfg(feature = "tracy")]
            let _span = bevy::log::info_span!(
                "terrain.occlusion_allocate",
                capacity,
                readback_bytes = occlusion_bytes(capacity) * SLOTS as u64
            )
            .entered();
            let Some((storage, readbacks)) =
                self.failed.attempt(Entity::PLACEHOLDER, capacity, || {
                    crate::gpu_allocation::terrain_checked(
                        device,
                        "terrain occlusion storage",
                        u64::from(capacity) * size_of::<CullRecord>() as u64,
                        || occlusion_buffers(device.wgpu_device(), capacity),
                    )
                })
            else {
                return Err(crate::gpu_allocation::TerrainWriteError);
            };
            self.verdicts.reset();
            self.bind_group = None;
            self.storage = Some(storage);
            self.uploaded_uniform = None;
            self.readbacks = readbacks;
            self.table.mark_all_dirty();
        }
        let storage = self.storage.as_ref().expect("storage was just ensured");
        let uploaded = write_dirty_records(&mut self.table, uploads, &storage.records);
        if uploaded.is_err() {
            self.table.mark_all_dirty();
        }
        uploaded
    }
}

/// Allocates occlusion storage and its readback ring as one transaction.
fn occlusion_buffers(
    device: &wgpu::Device,
    capacity: u32,
) -> (OcclusionStorage, Vec<wgpu::Buffer>) {
    let readbacks = (0..SLOTS)
        .map(|_| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("terrain occlusion readback"),
                size: occlusion_bytes(capacity),
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        })
        .collect();
    (OcclusionStorage::new(device, capacity), readbacks)
}
