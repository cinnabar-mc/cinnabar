//! Stable GPU endpoint ranges; CPU frame publications keep their dense layout.

use bevy::platform::collections::HashMap;
use render_model::actor::{ACTOR_BONE_MATRIX_BYTES, MAX_ACTOR_POSE_BONES};
use render_model::{
    ActorDrawManifestEntry, ActorGpuInstance, ActorRigRenderFrame, ActorRigRoute, EntityRigId,
    MAX_ACTOR_RENDER_INSTANCES, MAX_RENDER_BONES_PER_ACTOR,
};
use std::{ops::Range, sync::Arc};

type Matrix = [[f32; 4]; 3];
/// Shares the endpoint allocation on devices that can bind only four actor storage buffers.
pub(super) fn gpu_buffers(
    device: &bevy::render::renderer::RenderDevice,
) -> Option<(
    bevy::render::render_resource::Buffer,
    bevy::render::render_resource::Buffer,
    u64,
)> {
    use bevy::render::render_resource::{BufferDescriptor, BufferUsages};
    let compact = device.limits().max_storage_buffers_per_shader_stage
        < crate::device_settings::vertex_storage_buffers(
            &super::pipeline::actor_bind_group_layout(),
        );
    let endpoint_bytes = (MAX_ACTOR_POSE_BONES * ACTOR_BONE_MATRIX_BYTES) as u64;
    let allocate = |label, size| {
        crate::gpu_allocation::buffer(
            device,
            &BufferDescriptor {
                label: Some(label),
                size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        )
    };
    let previous = allocate(
        "bounded shared actor previous-bone arena",
        endpoint_bytes * if compact { 2 } else { 1 },
    )?;
    let current = if compact {
        previous.clone()
    } else {
        allocate("bounded shared actor current-bone arena", endpoint_bytes)?
    };
    Some((previous, current, if compact { endpoint_bytes } else { 0 }))
}
const _: () = assert!(std::mem::size_of::<Matrix>() == ACTOR_BONE_MATRIX_BYTES);
type Key = (u64, i32, u64, u64, u8, EntityRigId);

/// Reuses validation, placement, upload and immutable projection storage.
#[derive(Default)]
struct Scratch {
    keys: render_model::FrameScratch<Key>,
    assignments: render_model::FrameScratch<(Option<Range<usize>>, bool)>,
    occupied: render_model::FrameScratch<Range<usize>>,
    holes: render_model::FrameScratch<Range<usize>>,
    previous: render_model::FrameScratch<Range<usize>>,
    current: render_model::FrameScratch<Range<usize>>,
    instances: render_model::FrameBuffers<ActorGpuInstance>,
    manifest: render_model::FrameBuffers<ActorDrawManifestEntry>,
}

impl Scratch {
    /// Accounts for an empty or rejected publication without retaining obsolete live lengths.
    fn discard_frame(&mut self) {
        self.keys.clear();
        self.assignments.clear();
        self.occupied.clear();
        self.holes.clear();
        self.previous.clear();
        self.current.clear();
        self.previous.finish_frame();
        self.current.finish_frame();
        self.instances.trim_for_len(0);
        self.manifest.trim_for_len(0);
        self.finish_frame();
    }

    /// Trims temporary peaks without releasing storage during ordinary count fluctuations.
    fn finish_frame(&mut self) {
        self.keys.finish_frame();
        self.assignments.finish_frame();
        self.occupied.finish_frame();
        self.holes.finish_frame();
    }
}

/// One actor layer's allocation, independent of ingress, frame and draw order.
struct Slot {
    key: Key,
    range: Range<usize>,
    reset: u64,
    route: ActorRigRoute,
}

/// The immutable source of the resident bytes and its remapped draw receipt.
struct ResidentPose {
    previous: Arc<[Matrix]>,
    current: Arc<[Matrix]>,
    source: Arc<[ActorDrawManifestEntry]>,
    projected: Arc<[ActorDrawManifestEntry]>,
}

impl ResidentPose {
    /// Shared allocations prove exact matrix bytes even when publication numbers repeat.
    fn matches(&self, frame: &ActorRigRenderFrame) -> bool {
        Arc::ptr_eq(&self.previous, &frame.previous_bones)
            && Arc::ptr_eq(&self.current, &frame.current_bones)
            && (Arc::ptr_eq(&self.source, &frame.manifest)
                || (self.source.len() == frame.manifest.len()
                    && self
                        .source
                        .iter()
                        .zip(frame.manifest.iter())
                        .all(|(old, new)| {
                            key(old) == key(new)
                                && old.route == new.route
                                && old.reset_generation == new.reset_generation
                                && old.bone_count == new.bone_count
                                && old.instance_index == new.instance_index
                                && old.previous_bone_base == new.previous_bone_base
                                && old.current_bone_base == new.current_bone_base
                        })))
    }
}

/// A single bounded mirror of the two GPU endpoint buffers, with no frame history.
#[derive(Default)]
pub(super) struct BoneResidency {
    /// Resident allocations in the last publication's draw order.
    slots: Vec<Slot>,
    /// Each slot's position, rebuilt only when membership or order changes.
    positions: HashMap<Key, u32>,
    previous: Box<[Matrix]>,
    current: Box<[Matrix]>,
    scratch: Scratch,
    resident: Option<ResidentPose>,
    prepared: bool,
}

/// Exact GPU instance/receipt projection and the endpoint ranges this preparation changed.
pub(super) struct BoneFrame {
    pub instances: Arc<[ActorGpuInstance]>,
    pub manifest: Arc<[ActorDrawManifestEntry]>,
    pub previous: render_model::FrameScratch<Range<usize>>,
    pub current: render_model::FrameScratch<Range<usize>>,
    #[cfg(any(test, feature = "tracy"))]
    pub compacted: bool,
}

impl BoneFrame {
    /// Counts endpoint bytes scheduled for upload, excluding the per-frame instance records.
    pub fn uploaded_bytes(&self) -> usize {
        self.previous
            .iter()
            .chain(self.current.iter())
            .map(|range| range.len())
            .sum::<usize>()
            * ACTOR_BONE_MATRIX_BYTES
    }
}

impl BoneResidency {
    /// Retires scratch after a rendered frame that did not reach preparation, including failures.
    pub fn begin_frame(&mut self) {
        if !std::mem::take(&mut self.prepared) {
            self.scratch.discard_frame();
        }
    }

    /// Forgets all uploaded ownership while keeping only bounded allocation capacity.
    pub fn clear(&mut self) {
        self.slots.clear();
        self.positions.clear();
        self.resident = None;
    }

    /// Validates and prepares one complete publication; skipped frames need no delta replay.
    /// The caller must enqueue every returned write before installing or drawing this frame.
    pub fn prepare(
        &mut self,
        frame: &ActorRigRenderFrame,
        edit: impl FnOnce(&mut [ActorGpuInstance]),
    ) -> Option<BoneFrame> {
        self.prepared = true;
        let reused = self
            .resident
            .as_ref()
            .is_some_and(|pose| pose.matches(frame));
        let _compact = if reused {
            if frame.instances.len() != frame.manifest.len()
                || !frame
                    .instances
                    .iter()
                    .zip(frame.manifest.iter())
                    .all(|(instance, entry)| valid_instance(frame, instance, entry))
            {
                self.clear();
                self.scratch.discard_frame();
                return None;
            }
            false
        } else {
            self.place(frame)?
        };
        let mut previous = std::mem::take(&mut self.scratch.previous);
        let mut current = std::mem::take(&mut self.scratch.current);
        previous.clear();
        current.clear();
        let instances = self
            .scratch
            .instances
            .publish_with(&frame.instances, |projected| {
                edit(projected);
                for (instance, slot) in projected.iter_mut().zip(&self.slots) {
                    instance.previous_bone_base = slot.range.start as u32;
                    instance.current_bone_base = slot.range.start as u32;
                }
            });
        if !reused {
            for ((slot, entry), (_, force)) in self
                .slots
                .iter()
                .zip(frame.manifest.iter())
                .zip(self.scratch.assignments.iter())
            {
                update(
                    &mut self.previous,
                    &frame.previous_bones,
                    entry.previous_bone_base as usize,
                    slot.range.clone(),
                    *force,
                    &mut previous,
                );
                update(
                    &mut self.current,
                    &frame.current_bones,
                    entry.current_bone_base as usize,
                    slot.range.clone(),
                    *force,
                    &mut current,
                );
            }
        }
        // A movement or tick stamp can change the receipt without moving any matrices.
        let manifest = if reused
            && let Some(resident) = &self.resident
            && Arc::ptr_eq(&resident.source, &frame.manifest)
        {
            self.scratch.manifest.trim_for_len(frame.manifest.len());
            Arc::clone(&resident.projected)
        } else {
            let projected = self
                .scratch
                .manifest
                .publish_with(&frame.manifest, |manifest| {
                    for (entry, slot) in manifest.iter_mut().zip(&self.slots) {
                        entry.previous_bone_base = slot.range.start as u32;
                        entry.current_bone_base = slot.range.start as u32;
                    }
                });
            self.resident = Some(ResidentPose {
                previous: Arc::clone(&frame.previous_bones),
                current: Arc::clone(&frame.current_bones),
                source: Arc::clone(&frame.manifest),
                projected: Arc::clone(&projected),
            });
            projected
        };
        previous.finish_frame();
        current.finish_frame();
        coalesce(&mut previous);
        coalesce(&mut current);
        self.scratch.finish_frame();
        Some(BoneFrame {
            instances,
            manifest,
            previous,
            current,
            #[cfg(any(test, feature = "tracy"))]
            compacted: _compact,
        })
    }

    /// Returns whether fitting the validated manifest required relocating all live slots.
    fn place(&mut self, frame: &ActorRigRenderFrame) -> Option<bool> {
        if !validated_keys(frame, &mut self.scratch.keys) {
            self.clear();
            self.scratch.discard_frame();
            return None;
        }
        let keys = &self.scratch.keys;
        // Most publications keep the previous draw order, which needs no lookups at all.
        let same_order = self.slots.len() == keys.len()
            && self
                .slots
                .iter()
                .zip(keys.iter())
                .all(|(slot, key)| slot.key == *key);
        let assignments = &mut self.scratch.assignments;
        assignments.clear();
        for (index, (entry, key)) in frame.manifest.iter().zip(keys.iter()).enumerate() {
            let old = if same_order {
                self.slots.get(index)
            } else {
                self.positions
                    .get(key)
                    .map(|&position| &self.slots[position as usize])
            };
            let count = entry.bone_count as usize;
            let range = old
                .filter(|slot| slot.range.len() == count)
                .map(|slot| slot.range.clone());
            let dirty = old.is_none_or(|slot| {
                slot.reset != entry.reset_generation
                    || slot.route != entry.route
                    || slot.range.len() != count
            });
            assignments.push((range, dirty));
        }
        if !same_order && !index_positions(&mut self.positions, keys) {
            self.clear();
            self.scratch.discard_frame();
            return None;
        }
        // Only this frame's survivors reserve space. Departed actors cannot cause admission loss.
        let occupied = &mut self.scratch.occupied;
        occupied.clear();
        let holes = &mut self.scratch.holes;
        holes.clear();
        if assignments.iter().any(|(range, _)| range.is_none()) {
            occupied.extend(assignments.iter().filter_map(|(range, _)| range.clone()));
            free_ranges(occupied, MAX_ACTOR_POSE_BONES, holes);
        }
        let mut compact = false;
        for (entry, (range, dirty)) in frame.manifest.iter().zip(assignments.iter_mut()) {
            if range.is_some() {
                continue;
            }
            let count = entry.bone_count as usize;
            if let Some(hole) = holes.iter_mut().find(|hole| hole.len() >= count) {
                *range = Some(hole.start..hole.start + count);
                hole.start += count;
                *dirty = true;
            } else {
                compact = true;
                break;
            }
        }
        if compact {
            let mut next = 0;
            for (entry, (range, dirty)) in frame.manifest.iter().zip(assignments.iter_mut()) {
                let end = next + entry.bone_count as usize;
                *range = Some(next..end);
                *dirty = true;
                next = end;
            }
        }
        self.slots.clear();
        self.slots.extend(
            frame
                .manifest
                .iter()
                .zip(keys.iter())
                .zip(assignments.iter())
                .map(|((entry, key), (range, _))| Slot {
                    key: *key,
                    range: range
                        .clone()
                        .expect("validated live set fits after compaction"),
                    reset: entry.reset_generation,
                    route: entry.route,
                }),
        );
        let high = assignments
            .iter()
            .filter_map(|(range, _)| range.as_ref().map(|r| r.end))
            .max()
            .unwrap_or(0);
        grow(&mut self.previous, high);
        grow(&mut self.current, high);
        Some(compact)
    }

    /// Returns upload-range storage after the caller has consumed this frame's writes.
    pub fn recycle(
        &mut self,
        previous: render_model::FrameScratch<Range<usize>>,
        current: render_model::FrameScratch<Range<usize>>,
    ) {
        self.scratch.previous = previous;
        self.scratch.current = current;
    }

    /// Visits only changed ranges in byte offsets accepted by the existing GPU buffers.
    #[cfg(test)]
    pub fn writes<'a>(&'a self, frame: &BoneFrame, mut write: impl FnMut(bool, u64, &'a [u8])) {
        for (is_current, ranges, mirror) in [
            (false, &frame.previous, &self.previous),
            (true, &frame.current, &self.current),
        ] {
            for range in ranges.iter() {
                write(
                    is_current,
                    (range.start * ACTOR_BONE_MATRIX_BYTES) as u64,
                    bytemuck::cast_slice(&mirror[range.clone()]),
                );
            }
        }
    }

    /// Resolves one dirty-range descriptor in previous-then-current upload order.
    pub fn write_at<'a>(&'a self, frame: &BoneFrame, index: usize) -> (bool, u64, &'a [u8]) {
        let current = index >= frame.previous.len();
        let (range, mirror) = if current {
            (&frame.current[index - frame.previous.len()], &self.current)
        } else {
            (&frame.previous[index], &self.previous)
        };
        (
            current,
            (range.start * ACTOR_BONE_MATRIX_BYTES) as u64,
            bytemuck::cast_slice(&mirror[range.clone()]),
        )
    }
}

/// Names one lifetime/layer without treating advancing pose or movement stamps as allocation IDs.
fn key(entry: &ActorDrawManifestEntry) -> Key {
    let id = entry.identity;
    (
        id.session_id,
        id.dimension,
        id.runtime_id,
        id.spawn_revision.get(),
        id.layer,
        entry.rig,
    )
}

/// Instance storage can change independently of the validated manifest.
fn valid_instance(
    frame: &ActorRigRenderFrame,
    instance: &ActorGpuInstance,
    entry: &ActorDrawManifestEntry,
) -> bool {
    entry.previous_bone_base == instance.previous_bone_base
        && entry.current_bone_base == instance.current_bone_base
        && frame
            .geometry_spans
            .get(instance.geometry_id as usize)
            .is_some_and(|span| span.vertex_count != 0)
}

/// Rejects malformed ranges and lists each entry's owner in draw order.
fn validated_keys(frame: &ActorRigRenderFrame, keys: &mut render_model::FrameScratch<Key>) -> bool {
    keys.clear();
    if frame.instances.is_empty()
        || frame.instances.len() > MAX_ACTOR_RENDER_INSTANCES
        || frame.manifest.len() != frame.instances.len()
        || frame.previous_bones.len() != frame.current_bones.len()
        || frame.previous_bones.len() > MAX_ACTOR_POSE_BONES
    {
        return false;
    }
    let mut total = 0usize;
    for (index, (entry, instance)) in frame
        .manifest
        .iter()
        .zip(frame.instances.iter())
        .enumerate()
    {
        let count = entry.bone_count as usize;
        let Some(next_total) = total.checked_add(count) else {
            return false;
        };
        total = next_total;
        let Some(previous_end) = (entry.previous_bone_base as usize).checked_add(count) else {
            return false;
        };
        let Some(current_end) = (entry.current_bone_base as usize).checked_add(count) else {
            return false;
        };
        if count == 0
            || count > MAX_RENDER_BONES_PER_ACTOR
            || total > MAX_ACTOR_POSE_BONES
            || entry.instance_index as usize != index
            || !valid_instance(frame, instance, entry)
            || previous_end > frame.previous_bones.len()
            || current_end > frame.current_bones.len()
            || entry.route == ActorRigRoute::NoDraw
        {
            return false;
        }
        keys.push(key(entry));
    }
    true
}

/// Records each owner's place in the draw order; false when two entries share one owner.
fn index_positions(positions: &mut HashMap<Key, u32>, keys: &[Key]) -> bool {
    positions.clear();
    keys.iter()
        .zip(0..)
        .all(|(key, position)| positions.insert(*key, position).is_none())
}

/// Returns ordered holes between disjoint retained ranges and the fixed arena end.
fn free_ranges(occupied: &mut [Range<usize>], capacity: usize, holes: &mut Vec<Range<usize>>) {
    occupied.sort_unstable_by_key(|range| range.start);
    holes.clear();
    let mut next = 0;
    for range in occupied.iter() {
        if next < range.start {
            holes.push(next..range.start);
        }
        next = range.end;
    }
    if next < capacity {
        holes.push(next..capacity);
    }
}

/// Grows one mirror without retaining spare capacity outside the fixed endpoint budget.
fn grow(mirror: &mut Box<[Matrix]>, high: usize) {
    if high <= mirror.len() {
        return;
    }
    let mut words = std::mem::take(mirror).into_vec();
    words.reserve_exact(high - words.len());
    words.resize(high, [[0.0; 4]; 3]);
    *mirror = words.into_boxed_slice();
}

/// Copies changed bytes, preserving negative zero and every other exact matrix bit.
fn update(
    mirror: &mut [Matrix],
    source: &[Matrix],
    base: usize,
    range: Range<usize>,
    force: bool,
    dirty: &mut Vec<Range<usize>>,
) {
    let source = &source[base..base + range.len()];
    let target = &mut mirror[range.clone()];
    if force || bytemuck::cast_slice::<_, u8>(target) != bytemuck::cast_slice::<_, u8>(source) {
        target.copy_from_slice(source);
        dirty.push(range);
    }
}

/// Combines adjacent changed allocations without uploading unchanged gaps.
fn coalesce(ranges: &mut Vec<Range<usize>>) {
    ranges.sort_unstable_by_key(|range| range.start);
    let mut used = 0;
    for read in 0..ranges.len() {
        if used != 0 && ranges[used - 1].end == ranges[read].start {
            ranges[used - 1].end = ranges[read].end;
        } else {
            ranges[used] = ranges[read].clone();
            used += 1;
        }
    }
    ranges.truncate(used);
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod scratch_tests;
