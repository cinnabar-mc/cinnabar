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
    sources: [u32; 2],
    reset: u64,
    route: ActorRigRoute,
}

impl Slot {
    /// A route change or reset refreshes the endpoints without moving this owner.
    fn refreshes(&self, entry: &ActorDrawManifestEntry) -> bool {
        self.reset != entry.reset_generation || self.route != entry.route
    }
}

/// The last remapped receipt, reusable while the source manifest and slot layout match.
struct ResidentManifest {
    source: Arc<[ActorDrawManifestEntry]>,
    projected: Arc<[ActorDrawManifestEntry]>,
}

/// One bounded mirror and the immutable sources of its last successful preparation.
#[derive(Default)]
pub(super) struct BoneResidency {
    /// Resident allocations in the last publication's draw order.
    slots: Vec<Slot>,
    /// Each slot's position, rebuilt only when membership or order changes.
    positions: HashMap<Key, u32>,
    previous: Box<[Matrix]>,
    current: Box<[Matrix]>,
    sources: [Option<std::sync::Weak<[Matrix]>>; 2],
    scratch: Scratch,
    resident: Option<ResidentManifest>,
    prepared: bool,
}

/// Exact GPU instance/receipt projection and the endpoint ranges this preparation changed.
pub(super) struct BoneFrame {
    /// Validation matched each layer's lifetime and rig to the preceding slot in draw order.
    pub stable_owners: bool,
    /// Placement clock, or a common bone fraction for standalone rigs.
    pub shared_tick: Option<f32>,
    pub mixed: bool,
    pub instances: Arc<[ActorGpuInstance]>,
    pub manifest: Arc<[ActorDrawManifestEntry]>,
    pub previous: render_model::FrameScratch<Range<usize>>,
    pub current: render_model::FrameScratch<Range<usize>>,
    #[cfg(any(test, feature = "tracy"))]
    pub compacted: bool,
    /// Endpoints accepted by identity without reading any matrix bytes.
    #[cfg(test)]
    shared: [bool; 2],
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

    /// A retained clock is valid only for the source endpoints and receipt that own
    /// the resident slots, including a receipt remapped during compaction.
    pub fn holds(
        &self,
        frame: &ActorRigRenderFrame,
        manifest: &Arc<[ActorDrawManifestEntry]>,
    ) -> bool {
        let source = self
            .resident
            .as_ref()
            .map_or(manifest, |resident| &resident.source);
        Arc::ptr_eq(source, &frame.manifest)
            && self
                .sources
                .iter()
                .zip([&frame.previous_bones, &frame.current_bones])
                .all(|(prior, next)| {
                    prior
                        .as_ref()
                        .is_some_and(|prior| std::ptr::addr_eq(prior.as_ptr(), Arc::as_ptr(next)))
                })
    }

    /// Forgets all uploaded ownership while keeping only bounded allocation capacity.
    pub fn clear(&mut self) {
        self.slots.clear();
        self.positions.clear();
        self.resident = None;
        self.sources = [None, None];
    }

    /// Standalone rig fixtures have no scene clock.
    #[cfg(test)]
    pub fn prepare(
        &mut self,
        frame: &ActorRigRenderFrame,
        closing_mask_riders: &[u64],
    ) -> Option<BoneFrame> {
        self.prepare_at(frame, closing_mask_riders, None)
    }

    /// Validates and prepares one complete publication; skipped frames need no delta replay.
    /// The caller must enqueue every returned write before installing or drawing this frame.
    pub fn prepare_at(
        &mut self,
        frame: &ActorRigRenderFrame,
        closing_mask_riders: &[u64],
        frame_tick: Option<f32>,
    ) -> Option<BoneFrame> {
        self.prepared = true;
        let Some(layout) = validate(frame, &self.slots, frame_tick) else {
            self.clear();
            self.scratch.discard_frame();
            return None;
        };
        self.scratch.keys.clear();
        self.scratch.assignments.clear();
        self.scratch.occupied.clear();
        self.scratch.holes.clear();
        let _compacted = if layout.stable {
            false
        } else if let Some(compact) = self.place(frame) {
            compact
        } else {
            self.clear();
            self.scratch.discard_frame();
            return None;
        };
        let direct = layout.stable && layout.direct;
        let mut previous = std::mem::take(&mut self.scratch.previous);
        let mut current = std::mem::take(&mut self.scratch.current);
        #[cfg(test)]
        let mut reused = [false; 2];
        for (endpoint, (source, mirror, dirty)) in [
            (&frame.previous_bones, &mut self.previous, &mut previous),
            (&frame.current_bones, &mut self.current, &mut current),
        ]
        .into_iter()
        .enumerate()
        {
            dirty.clear();
            // A weak reference prevents address reuse without keeping the publication alive.
            let old = &mut self.sources[endpoint];
            let shared = old
                .as_ref()
                .is_some_and(|old| std::ptr::addr_eq(old.as_ptr(), Arc::as_ptr(source)));
            if !shared {
                *old = Some(Arc::downgrade(source));
            }
            if layout.stable && shared {
                #[cfg(test)]
                {
                    reused[endpoint] = true;
                }
                if layout.refresh {
                    // The endpoint mirror is exact. Re-submit only the reset ranges.
                    dirty.extend(
                        self.slots
                            .iter()
                            .zip(frame.manifest.iter())
                            .filter(|(slot, entry)| slot.refreshes(entry))
                            .map(|(slot, _)| slot.range.clone()),
                    );
                    coalesce(dirty);
                }
                dirty.finish_frame();
                continue;
            }
            if direct
                && !layout.refresh
                && mirror
                    .get(..source.len())
                    .is_some_and(|m| identical(m, source))
            {
                dirty.finish_frame();
                continue;
            }
            for (index, slot) in self.slots.iter().enumerate() {
                update(
                    mirror,
                    source,
                    slot.sources[endpoint] as usize,
                    slot.range.clone(),
                    if layout.stable {
                        layout.refresh && slot.refreshes(&frame.manifest[index])
                    } else {
                        self.scratch.assignments[index].1
                    },
                    dirty,
                );
            }
            dirty.finish_frame();
            coalesce(dirty);
        }
        if layout.stable && layout.refresh {
            for (slot, entry) in self.slots.iter_mut().zip(frame.manifest.iter()) {
                slot.reset = entry.reset_generation;
                slot.route = entry.route;
            }
        }
        let instances = if direct && !layout.routing {
            self.scratch.instances.trim_for_len(0);
            Arc::clone(&frame.instances)
        } else {
            self.scratch
                .instances
                .publish_with(&frame.instances, |projected| {
                    if layout.routing {
                        super::dissolve::instances(
                            projected,
                            &frame.manifest,
                            &frame.rasters,
                            closing_mask_riders,
                        );
                    }
                    if !direct {
                        for (instance, slot) in projected.iter_mut().zip(&self.slots) {
                            instance.previous_bone_base = slot.range.start as u32;
                            instance.current_bone_base = slot.range.start as u32;
                        }
                    }
                })
        };
        let manifest = if direct {
            self.resident = None;
            self.scratch.manifest.trim_for_len(0);
            Arc::clone(&frame.manifest)
        } else if layout.stable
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
            self.resident = Some(ResidentManifest {
                source: Arc::clone(&frame.manifest),
                projected: Arc::clone(&projected),
            });
            projected
        };
        self.scratch.finish_frame();
        Some(BoneFrame {
            stable_owners: layout.stable,
            shared_tick: layout.shared_tick,
            mixed: layout.mixed,
            instances,
            manifest,
            previous,
            current,
            #[cfg(any(test, feature = "tracy"))]
            compacted: _compacted,
            #[cfg(test)]
            shared: reused,
        })
    }

    /// Reassigns changed publications while preserving every surviving allocation that fits.
    fn place(&mut self, frame: &ActorRigRenderFrame) -> Option<bool> {
        let keys = &mut self.scratch.keys;
        keys.extend(frame.manifest.iter().map(key));
        let assignments = &mut self.scratch.assignments;
        let mut needs_placement = false;
        for (entry, key) in frame.manifest.iter().zip(keys.iter()) {
            let old = self
                .positions
                .get(key)
                .map(|&position| &self.slots[position as usize]);
            let count = entry.bone_count as usize;
            let range = old
                .filter(|slot| slot.range.len() == count)
                .map(|slot| slot.range.clone());
            let dirty = old.is_none_or(|slot| slot.refreshes(entry) || slot.range.len() != count);
            needs_placement |= range.is_none();
            assignments.push((range, dirty));
        }
        if !index_positions(&mut self.positions, keys) {
            return None;
        }
        // Only this frame's survivors reserve space. Departed actors cannot cause admission loss.
        let occupied = &mut self.scratch.occupied;
        let holes = &mut self.scratch.holes;
        let mut compact = false;
        if needs_placement {
            occupied.extend(assignments.iter().filter_map(|(range, _)| range.clone()));
            free_ranges(occupied, MAX_ACTOR_POSE_BONES, holes);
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
                    sources: [entry.previous_bone_base, entry.current_bone_base],
                    reset: entry.reset_generation,
                    route: entry.route,
                }),
        );
        let high = self
            .slots
            .iter()
            .map(|slot| slot.range.end)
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

struct Layout {
    shared_tick: Option<f32>,
    mixed: bool,
    refresh: bool,
    stable: bool,
    direct: bool,
    routing: bool,
}

/// Checks all source ranges even when both immutable bone arrays were reused.
fn validate(
    frame: &ActorRigRenderFrame,
    slots: &[Slot],
    frame_tick: Option<f32>,
) -> Option<Layout> {
    if frame.instances.is_empty()
        || frame.instances.len() > MAX_ACTOR_RENDER_INSTANCES
        || frame.manifest.len() != frame.instances.len()
        || frame.previous_bones.len() != frame.current_bones.len()
        || frame.previous_bones.len() > MAX_ACTOR_POSE_BONES
    {
        return None;
    }
    let mut layout = Layout {
        shared_tick: None,
        mixed: false,
        refresh: false,
        stable: slots.len() == frame.manifest.len(),
        direct: true,
        routing: false,
    };
    // Only standalone rigs infer a clock. Scene placement follows the simulation fraction.
    let mut votes = 0usize;
    let mut candidate = frame.instances[0].partial_tick;
    let mut total = 0usize;
    for (index, (entry, instance)) in frame
        .manifest
        .iter()
        .zip(frame.instances.iter())
        .enumerate()
    {
        let count = entry.bone_count as usize;
        total = total.checked_add(count)?;
        let previous_end = (entry.previous_bone_base as usize).checked_add(count)?;
        let current_end = (entry.current_bone_base as usize).checked_add(count)?;
        if count == 0
            || count > MAX_RENDER_BONES_PER_ACTOR
            || total > MAX_ACTOR_POSE_BONES
            || entry.instance_index as usize != index
            || !valid_instance(frame, instance, entry)
            || previous_end > frame.previous_bones.len()
            || current_end > frame.current_bones.len()
            || entry.route == ActorRigRoute::NoDraw
        {
            return None;
        }
        if let Some(tick) = frame_tick {
            layout.mixed |= instance.partial_tick.to_bits() != tick.to_bits();
        } else if votes == 0 {
            candidate = instance.partial_tick;
            votes = 1;
        } else if candidate.to_bits() == instance.partial_tick.to_bits() {
            votes += 1;
        } else {
            layout.mixed = true;
            votes -= 1;
        }
        layout.routing |= super::dissolve::needs_routing(entry, instance);
        if layout.stable {
            let slot = &slots[index];
            layout.stable = slot.key == key(entry)
                && slot.range.len() == count
                && slot.sources == [entry.previous_bone_base, entry.current_bone_base];
            layout.refresh |= slot.refreshes(entry);
            layout.direct &= slot.sources == [slot.range.start as u32; 2];
        }
    }
    layout.shared_tick = frame_tick.or((votes != 0).then_some(candidate));
    Some(layout)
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

/// Compares GPU words exactly, including negative zero and NaN payloads.
fn identical(a: &[Matrix], b: &[Matrix]) -> bool {
    bytemuck::cast_slice::<_, u8>(a) == bytemuck::cast_slice::<_, u8>(b)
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
    if force || !identical(target, source) {
        target.copy_from_slice(source);
        if let Some(last) = dirty.last_mut()
            && last.end == range.start
        {
            last.end = range.end;
        } else {
            dirty.push(range);
        }
    }
}

/// Combines adjacent changed allocations without uploading unchanged gaps.
fn coalesce(ranges: &mut Vec<Range<usize>>) {
    if ranges.len() < 2 {
        return;
    }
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
