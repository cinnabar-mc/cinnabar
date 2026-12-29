//! Where each resident section's expanded faces live: vertex pages within the memory budget,
//! the expansion queue, and the origin that positions are relative to.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::ops::Range;
use std::time::{Duration, Instant};

use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::log::debug;
use bevy::math::{DVec3, IVec3};
use bevy::prelude::Entity;
use render_scene::device_memory::GraphicsMemory;

use super::allocator::FaceAllocator;
use super::jobs::{FACING_GROUPS, SectionPlan};
use super::shadow_cull::ShadowBounds;

/// Shared-memory floor and fallback before the shell publishes adapter information.
pub const DEFAULT_GEOMETRY_BUDGET_BYTES: u64 = 512 << 20;
const MAX_GEOMETRY_BUDGET_BYTES: u64 = 4 << 30;

/// Caps shared mobile memory before the OS can terminate the process under pressure.
pub fn device_geometry_budget(memory: GraphicsMemory) -> u64 {
    geometry_budget(memory, cfg!(any(target_os = "ios", target_os = "android")))
}

/// Metal's working-set ceiling takes precedence over either floor.
fn geometry_budget(memory: GraphicsMemory, mobile: bool) -> u64 {
    let budget = if memory.dedicated_bytes != 0 {
        (memory.dedicated_bytes / 8).clamp(256 << 20, MAX_GEOMETRY_BUDGET_BYTES)
    } else if mobile {
        DEFAULT_GEOMETRY_BUDGET_BYTES
    } else {
        (memory.physical_bytes / 8).clamp(DEFAULT_GEOMETRY_BUDGET_BYTES, MAX_GEOMETRY_BUDGET_BYTES)
    };
    budget.min(memory.recommended_working_set_bytes.unwrap_or(u64::MAX))
}

/// Bytes of one expanded face of `stride`-byte vertices: four vertices.
pub(crate) const fn face_bytes(stride: u64) -> u64 {
    4 * stride
}
/// Size of a vertex page. Pages are created at this size (or what the budget has left) and
/// never grow, so filling the budget allocates whole pages once and copies nothing; the
/// device allocates a page memory of its own, and 64 MiB is small enough that the last,
/// partly filled page wastes little and that running out of memory costs at most one page
/// of terrain.
pub(crate) const PAGE_BYTES: u64 = 64 << 20;
/// Grid the geometry origin snaps to, in blocks.
pub(crate) const ORIGIN_GRID: i32 = 1024;
/// Camera distance from the origin, in blocks, past which the origin moves and every section
/// re-expands. f32 positions within this range keep sub-millimetre precision.
pub(crate) const ORIGIN_REBASE_DISTANCE: f64 = 4096.0;
/// Distance from a section's centre to its farthest corner, in blocks.
const SECTION_RADIUS: f64 = 8.0 * 1.732_050_807_568_877_2;
/// Frames in a row without a section arriving, changing or leaving before a page may start
/// draining ([`Residency::observe_frame`]).
pub(crate) const DRAIN_SETTLED_FRAMES: u32 = 120;
/// Blocks a second the budget horizon may move outwards.
const HORIZON_RELEASE: f32 = 8.0;

/// Squared distance from `eye` to the centre of the section at block `origin`.
pub(crate) fn section_distance(origin: [i32; 3], eye: DVec3) -> f64 {
    let centre = IVec3::from_array(origin).as_dvec3() + DVec3::splat(8.0);
    centre.distance_squared(eye)
}

/// A resident section's faces: their page, the range they occupy and each category's range.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ResidentFaces {
    pub(crate) translucent: Vec<crate::chunk::transparent::mixed::plan::MixedFace>,
    pub(crate) page: usize,
    pub(crate) faces: Range<u32>,
    pub(crate) categories: [Range<u32>; 3],
    /// Each category's faces by facing group (`jobs::FACING_GROUPS`).
    pub(crate) facing: [[Range<u32>; FACING_GROUPS]; 3],
    /// Section origin in blocks.
    pub(crate) origin: [i32; 3],
    /// Origin epoch the positions were written against; stale faces are not drawn.
    pub(crate) epoch: u64,
    /// Expansion input generation used to bake atlas coordinates and material attributes.
    pub(crate) generation: u64,
    /// Unique to this placement within its residency: a draw list built from it stays valid
    /// while the section keeps this stamp.
    pub(crate) stamp: u64,
    /// The section's entry in the per-draw origin table, which its draws select as their
    /// first instance.
    pub(crate) slot: u32,
}

/// Face space of one vertex page. Pages never exceed one storage-buffer binding, since the
/// kernels bind a page whole.
#[derive(Debug, Default)]
pub(crate) struct PageSpace {
    pub(crate) faces: FaceAllocator,
}

/// Where a planned section was placed, and whether that placement opened a new page.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    pub(crate) page: usize,
    pub(crate) faces: Range<u32>,
    /// The placement opened page `page`, which the GPU side must create.
    pub(crate) new_page: bool,
}

/// Resident sections by the bits of their squared distance from the camera, farthest first,
/// built on the first eviction of a frame.
#[derive(Debug, Default)]
pub(crate) struct Eviction {
    residents: Option<BinaryHeap<(u64, Entity)>>,
    candidates: Vec<(u64, Entity)>,
}

/// A section asking for room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Request {
    /// Bits of the squared eye distance, which order like the distance as it is never negative.
    distance: u64,
    pub(crate) entity: Entity,
    pub(crate) origin: [i32; 3],
    /// Listed in [`Residency::waiting`], where it stays until it is placed.
    waited: bool,
}

impl Request {
    /// Squared distance from the eye.
    pub(crate) fn distance(&self) -> f64 {
        f64::from_bits(self.distance)
    }
}

/// One frame's requests, nearest first.
pub(crate) type Requests = BinaryHeap<Reverse<Request>>;

/// The horizon that follows `held` after `seconds`, given the horizon of the nearest section
/// left out now. It moves inwards at once, so the pack's fog always covers missing terrain, but
/// only gradually outwards: packs fade terrain steeply towards it, so jumping out and back shows
/// as terrain blinking. `None` once nothing is left out and it has passed `reach`.
pub(crate) fn settled_horizon(
    held: Option<f32>,
    nearest: Option<f32>,
    reach: f32,
    seconds: f32,
) -> Option<f32> {
    let Some(held) = held else {
        return nearest;
    };
    let released = held + HORIZON_RELEASE * seconds;
    match nearest {
        Some(nearest) => Some(nearest.min(released)),
        None => (released < reach).then_some(released),
    }
}

/// CPU bookkeeping of the expanded arena.
#[derive(Debug)]
pub(crate) struct Residency {
    pub(crate) pages: Vec<PageSpace>,
    pub(crate) sections: EntityHashMap<ResidentFaces>,
    queue: VecDeque<Entity>,
    queued: EntityHashSet,
    /// Hidden beyond all shadow views. Valid cached faces may stay until evicted.
    skipped: EntityHashSet,
    shadow_bounds: Option<ShadowBounds>,
    /// Sections that did not fit the budget and that nothing farther could make room for, with
    /// their block origins; they are tried again once faces are freed or the camera moves.
    waiting: EntityHashMap<[i32; 3]>,
    /// The next requests include the waiting sections.
    retrying: bool,
    /// Requests that cannot fit any page even after evicting all its faces.
    unplaceable: EntityHashSet,
    /// Faces one page may hold.
    page_faces: u32,
    /// Faces all pages together may hold.
    budget_faces: u64,
    /// Bytes one face takes in a page.
    face_bytes: u64,
    pub(crate) origin: Option<IVec3>,
    pub(crate) epoch: u64,
    pub(crate) generation: u64,
    /// Stamp the next committed placement takes.
    next_stamp: u64,
    /// Draw-origin slots given back by sections that left, reused first.
    free_slots: Vec<u32>,
    /// Slots handed out so far: the origin table must hold this many entries.
    slot_count: u32,
    /// The page being emptied so its memory can go: placements land elsewhere while
    /// anything else fits, and its sections are queued to move.
    draining: Option<usize>,
    /// Frames in a row in which no section arrived, changed or left.
    settled_frames: u32,
    /// Counts changes to `sections` or the epoch: draw lists built at one revision stay
    /// valid until it moves.
    revision: u64,
    /// A drain returned to its source page; only a changed free layout may retry it.
    failed_drain: Option<usize>,
}

impl Residency {
    /// `binding_bytes` is the largest buffer a kernel may bind; `budget_bytes` the memory budget.
    /// Pages hold [`PAGE_BYTES`] (less when the binding limit is smaller) of expanded faces of
    /// `stride`-byte vertices.
    pub(crate) fn new(binding_bytes: u64, budget_bytes: u64, stride: u64) -> Self {
        Self::with_faces(
            binding_bytes.min(PAGE_BYTES),
            budget_bytes,
            face_bytes(stride),
        )
    }

    /// Pages of `page_bytes` holding faces of `face_bytes` each.
    fn with_faces(page_bytes: u64, budget_bytes: u64, face_bytes: u64) -> Self {
        let page_faces = (page_bytes / face_bytes).min(u64::from(u32::MAX / 4)) as u32;
        Self {
            pages: Vec::new(),
            sections: EntityHashMap::default(),
            queue: VecDeque::new(),
            queued: EntityHashSet::default(),
            skipped: EntityHashSet::default(),
            shadow_bounds: None,
            waiting: EntityHashMap::default(),
            retrying: false,
            unplaceable: EntityHashSet::default(),
            page_faces,
            budget_faces: budget_bytes / face_bytes,
            face_bytes,
            origin: None,
            epoch: 0,
            generation: 0,
            next_stamp: 0,
            free_slots: Vec::new(),
            slot_count: 0,
            draining: None,
            settled_frames: 0,
            revision: 0,
            failed_drain: None,
        }
    }

    /// Draw-origin slots handed out so far, free or not.
    pub(crate) fn slot_count(&self) -> u32 {
        self.slot_count
    }

    /// Moves whenever `sections` or `epoch` change.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Returns a resident's draw slot. The caller handles its face range separately.
    fn retire(&mut self, entity: Entity) -> Option<ResidentFaces> {
        let resident = self.sections.remove(&entity)?;
        self.failed_drain = None;
        self.free_slots.push(resident.slot);
        self.revision += 1;
        Some(resident)
    }

    /// Bytes one face takes in a page.
    pub(crate) fn face_bytes(&self) -> u64 {
        self.face_bytes
    }

    /// Changes the memory budget and retries waiting requests; pages already open stay.
    pub(crate) fn set_budget(&mut self, budget_bytes: u64) {
        let budget_faces = budget_bytes / self.face_bytes;
        if self.budget_faces != budget_faces {
            self.budget_faces = budget_faces;
            self.retry_waiting();
        }
    }

    /// Whether any live section needs the native scene fallback until its request changes.
    pub(crate) fn has_unplaceable(&self) -> bool {
        !self.unplaceable.is_empty()
    }

    /// Undoes an uncommitted `placement` of `entity`, the section at block `origin`, whose new
    /// page could not be allocated: the page is dropped and the section waits without faces.
    pub(crate) fn revoke(&mut self, entity: Entity, origin: [i32; 3], placement: &Placement) {
        debug_assert!(
            placement.new_page && placement.page + 1 == self.pages.len(),
            "only a new page, the last one, can fail to allocate"
        );
        self.pages.pop();
        self.wait(entity, origin);
    }

    pub(crate) fn capacity_faces(&self) -> u64 {
        self.pages
            .iter()
            .map(|page| u64::from(page.faces.capacity()))
            .sum()
    }

    /// Sections waiting for room in the budget.
    pub(crate) fn waiting_len(&self) -> usize {
        self.waiting.len()
    }

    /// Recheck all allocations only when a shadow boundary crosses a section plane.
    pub(crate) fn update_caves(
        &mut self,
        bounds: ShadowBounds,
        all: impl Iterator<Item = Entity>,
        changed: impl Iterator<Item = Entity>,
        hidden_origin: impl Fn(Entity) -> Option<[i32; 3]>,
    ) {
        let moved = self.shadow_bounds.replace(bounds) != Some(bounds);
        if bounds == ShadowBounds::ALL && self.skipped.is_empty() {
            return;
        }
        let update = |entity| {
            if hidden_origin(entity).is_some_and(|origin| !bounds.contains(origin)) {
                self.skip(entity);
            } else if self.skipped.remove(&entity) && !self.drawable(entity) {
                self.enqueue(entity);
            }
        };
        if moved {
            all.for_each(update);
        } else {
            changed.for_each(update);
        }
        if self.queued.len() != self.queue.len() {
            self.queue.retain(|entity| self.queued.contains(entity));
        }
    }

    /// Withdraws pending work. Only an unchanged mesh can stay cached for a reveal.
    fn skip(&mut self, entity: Entity) {
        if !self.skipped.insert(entity) {
            return;
        }
        self.unplaceable.remove(&entity);
        let waiting = self.waiting.remove(&entity).is_some();
        if self.sections.contains_key(&entity) {
            self.retry_waiting();
        }
        if self.queued.remove(&entity) || waiting {
            self.release_faces(entity);
        }
    }

    /// Queues `entity` for (re-)expansion once.
    pub(crate) fn enqueue(&mut self, entity: Entity) {
        self.waiting.remove(&entity);
        if self.skipped.contains(&entity) {
            if self.release_faces(entity) {
                self.retry_waiting();
            }
        } else if self.queued.insert(entity) {
            self.queue.push_back(entity);
        }
    }

    /// Withdraws faces baked against previous inputs and queues every live section to rebuild.
    pub(crate) fn invalidate_contents(&mut self, entities: impl IntoIterator<Item = Entity>) {
        self.generation += 1;
        self.enqueue_all(entities);
    }

    /// Queues every resident section, as after an origin, table or atlas change.
    pub(crate) fn enqueue_all(&mut self, entities: impl IntoIterator<Item = Entity>) {
        for entity in entities {
            self.enqueue(entity);
        }
    }

    /// Sections queued or waiting for room.
    #[cfg(test)]
    pub(crate) fn pending_len(&self) -> usize {
        self.queue.len() + self.waiting.len()
    }

    /// Every section queued or waiting for room.
    pub(crate) fn pending(&self) -> impl Iterator<Item = Entity> + '_ {
        self.queue.iter().chain(self.waiting.keys()).copied()
    }

    /// Whether any pending section has no drawable faces.
    fn has_undrawn(&self) -> bool {
        self.pending().any(|entity| !self.drawable(entity))
    }

    /// Whether a queued section has no drawable faces yet.
    pub(crate) fn queues_undrawn(&self) -> bool {
        self.queue.iter().any(|entity| !self.drawable(*entity))
    }

    /// Whether a section without drawable faces is still to be tried for room; sections waiting
    /// for room count only while a retry is due.
    pub(crate) fn awaiting_expansion(&self) -> bool {
        self.queues_undrawn() || (self.retrying && self.has_undrawn())
    }

    /// Whether no section has faces or waits for room, as when a world's terrain was retired.
    pub(crate) fn holds_nothing(&self) -> bool {
        self.sections.is_empty() && self.waiting.is_empty()
    }

    /// Empties the queue, in arrival order.
    pub(crate) fn take_queue(&mut self) -> Vec<Entity> {
        self.queued.clear();
        self.queue.drain(..).collect()
    }

    /// Empties the queue into this frame's requests, with every waiting section when a retry is
    /// due. `origin_of` gives a queued section's block origin, or `None` when it has left.
    pub(crate) fn take_requests(
        &mut self,
        eye: Option<DVec3>,
        origin_of: impl Fn(Entity) -> Option<[i32; 3]>,
    ) -> Requests {
        let request = |entity: Entity, origin: [i32; 3], waited: bool| {
            let distance = eye.map_or(0.0, |eye| section_distance(origin, eye));
            Reverse(Request {
                distance: distance.to_bits(),
                entity,
                origin,
                waited,
            })
        };
        let mut requests: Vec<_> = self
            .take_queue()
            .into_iter()
            .filter_map(|entity| Some(request(entity, origin_of(entity)?, false)))
            .collect();
        if std::mem::take(&mut self.retrying) {
            requests.extend(
                self.waiting
                    .iter()
                    .map(|(entity, origin)| request(*entity, *origin, true)),
            );
        }
        requests.into()
    }

    /// Leaves `requests` for the next frame.
    pub(crate) fn defer(&mut self, requests: Requests) {
        for Reverse(request) in requests {
            if request.waited {
                self.retrying = true;
            } else {
                self.enqueue(request.entity);
            }
        }
    }

    /// Parks `requests`, which nothing farther could make room for.
    pub(crate) fn refuse(&mut self, requests: Requests) {
        for Reverse(request) in requests {
            if !request.waited {
                self.wait(request.entity, request.origin);
            }
        }
    }

    /// Parks `entity`, the section at block `origin`, until faces are freed or
    /// [`Self::retry_waiting`].
    pub(crate) fn wait(&mut self, entity: Entity, origin: [i32; 3]) {
        if !self.queued.contains(&entity) {
            // A nearer refusal can park a mover before it has even tried to leave its page.
            if let Some(page) = self.draining
                && self
                    .sections
                    .get(&entity)
                    .is_some_and(|resident| resident.page == page)
            {
                self.draining = None;
                self.failed_drain = Some(page);
            }
            self.waiting.insert(entity, origin);
        }
    }

    /// Drops a waiting section that has nothing to expand until its allocation changes.
    pub(crate) fn stop_waiting(&mut self, entity: Entity) {
        self.waiting.remove(&entity);
    }

    /// Queues every waiting section as a new arrival, which nothing has refused room yet.
    pub(crate) fn requeue_waiting(&mut self) {
        for (entity, _) in std::mem::take(&mut self.waiting) {
            self.enqueue(entity);
        }
        self.retrying = false;
    }

    /// Lets every waiting section ask for room again.
    pub(crate) fn retry_waiting(&mut self) {
        self.retrying = !self.waiting.is_empty();
    }

    /// Distance from `eye` that clears every section left undrawn for want of room, or `None`
    /// when there is none.
    pub(crate) fn nearest_left_out(&self, eye: DVec3) -> Option<f32> {
        let mut nearest = f64::INFINITY;
        for (entity, origin) in &self.waiting {
            let distance = section_distance(*origin, eye);
            if distance < nearest && !self.drawable(*entity) && !self.unplaceable.contains(entity) {
                nearest = distance;
            }
        }
        nearest
            .is_finite()
            .then(|| (nearest.sqrt() - SECTION_RADIUS).max(0.0) as f32)
    }

    /// Returns a placement and its slot to their allocators.
    fn release_faces(&mut self, entity: Entity) -> bool {
        let Some(resident) = self.retire(entity) else {
            return false;
        };
        self.pages[resident.page].faces.release(resident.faces);
        true
    }

    /// Frees a removed section's faces.
    pub(crate) fn remove(&mut self, entity: Entity) {
        self.skipped.remove(&entity);
        self.release_faces(entity);
        self.waiting.remove(&entity);
        self.unplaceable.remove(&entity);
        if self.queued.remove(&entity) {
            self.queue.retain(|queued| *queued != entity);
        }
    }

    /// Parks a victim after its face range has been released.
    fn finish_eviction(&mut self, entity: Entity) {
        let resident = self.retire(entity).expect("resident victim");
        if !self.skipped.contains(&entity) {
            self.wait(entity, resident.origin);
        }
    }

    /// Evicts one resident without a replacement request.
    #[cfg(test)]
    pub(crate) fn evict(&mut self, entity: Entity) {
        let resident = &self.sections[&entity];
        self.pages[resident.page]
            .faces
            .release(resident.faces.clone());
        self.finish_eviction(entity);
    }

    /// Moves the origin when `camera` has left its range; returns whether it moved, in which
    /// case every resident section needs expanding again, unless its positions are packed
    /// ([`Self::keep_faces_across_rebase`]).
    pub(crate) fn follow_camera(&mut self, camera: DVec3) -> bool {
        let snapped = (camera / f64::from(ORIGIN_GRID)).round() * f64::from(ORIGIN_GRID);
        let snapped = IVec3::new(snapped.x as i32, snapped.y as i32, snapped.z as i32);
        match self.origin {
            Some(origin) if camera.distance(origin.as_dvec3()) <= ORIGIN_REBASE_DISTANCE => false,
            _ => {
                self.origin = Some(snapped);
                self.epoch += 1;
                self.revision += 1;
                true
            }
        }
    }

    /// Marks every resident section's faces as written against the current origin: packed
    /// positions are section-relative, so a rebase only moves their draw origins.
    pub(crate) fn keep_faces_across_rebase(&mut self) {
        let epoch = self.epoch;
        for faces in self.sections.values_mut() {
            faces.epoch = epoch;
        }
        self.revision += 1;
    }

    /// Places a section without evicting others.
    #[cfg(test)]
    pub(crate) fn place(&mut self, entity: Entity, plan: &SectionPlan) -> Option<Placement> {
        self.place_nearest(entity, plan, None, &mut Eviction::default())
    }

    /// Replaces a section, evicting farther residents only if their ranges make room.
    pub(crate) fn place_nearest(
        &mut self,
        entity: Entity,
        plan: &SectionPlan,
        near: Option<(DVec3, f64)>,
        eviction: &mut Eviction,
    ) -> Option<Placement> {
        if !self.can_fit(plan.faces) {
            self.unplaceable.insert(entity);
            return None;
        }
        self.unplaceable.remove(&entity);
        let previous = self.sections.remove(&entity);
        let draining_move = previous.as_ref().is_some_and(|resident| {
            (Some(resident.page) == self.draining || Some(resident.page) == self.failed_drain)
                && resident.faces.end - resident.faces.start == plan.faces
        });
        if let Some(previous) = &previous {
            self.pages[previous.page]
                .faces
                .release(previous.faces.clone());
        }
        let placement = self.allocate(plan.faces).or_else(|| {
            let (eye, distance) = near?;
            self.allocate_by_eviction(plan.faces, eye, distance, eviction)
        });
        let changed_space = placement.as_ref().is_some_and(|placed| {
            previous.as_ref().is_none_or(|resident| {
                resident.page != placed.page || resident.faces != placed.faces
            })
        });
        let shrank = previous
            .as_ref()
            .is_some_and(|old| placement.is_some() && old.faces.end - old.faces.start > plan.faces);
        match previous {
            Some(previous) if placement.is_none() => {
                // Keep drawing the old faces until a later frame finds room.
                let reclaimed = self.pages[previous.page]
                    .faces
                    .allocate_at(previous.faces.clone());
                debug_assert!(reclaimed, "released faces are free");
                self.sections.insert(entity, previous);
            }
            Some(previous) => {
                self.revision += 1;
                self.free_slots.push(previous.slot);
            }
            None => {}
        }
        if changed_space && !draining_move {
            self.failed_drain = None;
        }
        if shrank {
            self.retry_waiting();
        }
        placement
    }

    /// Probes the allocator farthest first. Only a contiguous fit commits the evictions.
    fn allocate_by_eviction(
        &mut self,
        faces: u32,
        eye: DVec3,
        distance: f64,
        eviction: &mut Eviction,
    ) -> Option<Placement> {
        let residents = eviction.residents.get_or_insert_with(|| {
            self.sections
                .iter()
                .map(|(entity, faces)| {
                    let distance = if self.skipped.contains(entity) {
                        f64::INFINITY
                    } else {
                        section_distance(faces.origin, eye)
                    };
                    (distance.to_bits(), *entity)
                })
                .collect()
        });
        while let Some(&(farthest, candidate)) = residents.peek() {
            if farthest <= distance.to_bits() {
                break;
            }
            residents.pop();
            let Some(resident) = self.sections.get(&candidate) else {
                continue;
            };
            eviction.candidates.push((farthest, candidate));
            let space = &mut self.pages[resident.page].faces;
            if space.release(resident.faces.clone()) >= faces
                && let Some(placement) = self.allocate(faces)
            {
                for (_, victim) in eviction.candidates.drain(..) {
                    self.finish_eviction(victim);
                }
                return Some(placement);
            }
        }
        // The old placement and all candidates retain their slots, draw stamps and priority.
        for (distance, entity) in eviction.candidates.drain(..) {
            let resident = &self.sections[&entity];
            let restored = self.pages[resident.page]
                .faces
                .allocate_at(resident.faces.clone());
            debug_assert!(restored, "probed faces are free");
            residents.push((distance, entity));
        }
        None
    }

    /// Whether a request can fit any page without changing the binding limit or budget.
    pub(crate) fn can_fit(&self, faces: u32) -> bool {
        faces != 0
            && faces <= self.page_faces
            && (self.pages.iter().any(|page| page.faces.capacity() >= faces)
                || u64::from(faces) <= self.budget_faces.saturating_sub(self.capacity_faces()))
    }

    fn allocate(&mut self, faces: u32) -> Option<Placement> {
        let draining = self.draining;
        for (page, space) in self.pages.iter_mut().enumerate() {
            if Some(page) == draining {
                continue;
            }
            if let Some(range) = space.faces.allocate(faces) {
                return Some(Placement {
                    page,
                    faces: range,
                    new_page: false,
                });
            }
        }
        if let Some(page) = draining
            && let Some(range) = self.pages[page].faces.allocate(faces)
        {
            // Nothing else has room: the page stays until its free layout changes.
            self.draining = None;
            self.failed_drain = Some(page);
            return Some(Placement {
                page,
                faces: range,
                new_page: false,
            });
        }
        let budget_left = self.budget_faces.saturating_sub(self.capacity_faces());
        let capacity = u64::from(self.page_faces).min(budget_left) as u32;
        if capacity < faces || faces == 0 {
            return None;
        }
        let mut space = PageSpace {
            faces: FaceAllocator::new(capacity),
        };
        let range = space.faces.allocate(faces)?;
        self.pages.push(space);
        Some(Placement {
            page: self.pages.len() - 1,
            faces: range,
            new_page: true,
        })
    }

    /// Whether a section has faces valid for the current origin and expansion inputs.
    pub(crate) fn drawable(&self, entity: Entity) -> bool {
        self.sections
            .get(&entity)
            .is_some_and(|faces| faces.epoch == self.epoch && faces.generation == self.generation)
    }

    /// Pending sections without drawable faces; palette refreshes and page moves still draw.
    pub(crate) fn undrawn_len(&self) -> usize {
        self.pending()
            .filter(|entity| !self.drawable(*entity))
            .count()
    }

    /// Counts a frame in which sections arrived, changed or left (`streamed`), or none did.
    /// Draining waits for [`DRAIN_SETTLED_FRAMES`] settled frames: while the camera streams
    /// terrain in and out, removals keep fragmenting the pages and new sections fill the
    /// holes, so moving a page's faces would re-expand them only to be undone by the next
    /// removals.
    pub(crate) fn observe_frame(&mut self, streamed: bool) {
        self.settled_frames = if streamed {
            0
        } else {
            self.settled_frames.saturating_add(1)
        };
    }

    /// Drains one sparse page at a time after streaming settles. Under pressure, use
    /// all free space instead of keeping a quarter in reserve.
    pub(crate) fn start_draining(&mut self) -> bool {
        if self.draining.is_some()
            || self.failed_drain.is_some()
            || self.settled_frames < DRAIN_SETTLED_FRAMES
            || !self.queue.is_empty()
            || self.retrying
            || self.pages.len() < 2
        {
            return false;
        }
        let free: u64 = self
            .pages
            .iter()
            .map(|page| u64::from(page.faces.capacity() - page.faces.used()))
            .sum();
        let Some((page, space)) = self
            .pages
            .iter()
            .enumerate()
            .min_by_key(|(_, page)| page.faces.used())
        else {
            return false;
        };
        let used = u64::from(space.faces.used());
        let free_elsewhere = free - u64::from(space.faces.capacity() - space.faces.used());
        let reserve = if self.waiting.is_empty() { used / 4 } else { 0 };
        if free_elsewhere < used + reserve {
            return false;
        }
        self.draining = Some(page);
        let moving: Vec<_> = self
            .sections
            .iter()
            .filter(|(_, resident)| resident.page == page)
            .map(|(entity, _)| *entity)
            .collect();
        self.enqueue_all(moving);
        true
    }

    /// Drops the draining page once its last face has moved, renumbering the pages after
    /// it. Returns the dropped page, whose buffer the caller drops too.
    pub(crate) fn finish_draining(&mut self) -> Option<usize> {
        let page = self.draining?;
        if self.pages[page].faces.used() > 0 {
            return None;
        }
        self.draining = None;
        self.pages.remove(page);
        for resident in self.sections.values_mut() {
            if resident.page > page {
                resident.page -= 1;
            }
        }
        self.revision += 1;
        self.retry_waiting();
        Some(page)
    }

    /// Records `entity`'s placed plan, returning its draw-origin slot.
    pub(crate) fn commit(
        &mut self,
        entity: Entity,
        placement: &Placement,
        plan: &SectionPlan,
        origin: [i32; 3],
    ) -> u32 {
        self.waiting.remove(&entity);
        let slot = self.free_slots.pop().unwrap_or_else(|| {
            self.slot_count += 1;
            self.slot_count - 1
        });
        self.sections.insert(
            entity,
            ResidentFaces {
                translucent: Vec::new(),
                page: placement.page,
                faces: placement.faces.clone(),
                categories: plan.categories.clone(),
                facing: plan.facing.clone(),
                origin,
                epoch: self.epoch,
                generation: self.generation,
                stamp: self.next_stamp,
                slot,
            },
        );
        self.next_stamp += 1;
        self.revision += 1;
        slot
    }

    /// Drops every page and section, as when the mode turns off.
    pub(crate) fn clear(&mut self) {
        self.pages.clear();
        self.sections.clear();
        self.queue.clear();
        self.queued.clear();
        self.skipped.clear();
        self.shadow_bounds = None;
        self.waiting.clear();
        self.retrying = false;
        self.unplaceable.clear();
        self.origin = None;
        self.free_slots.clear();
        self.slot_count = 0;
        self.draining = None;
        self.revision += 1;
        self.failed_drain = None;
    }
}

/// Once-a-second residency report, and the moment the expansion queue drains, as evidence of
/// how long terrain takes to fill in.
#[derive(Default)]
pub(super) struct ResidencyLog {
    window_start: Option<Instant>,
    expanded_faces: u64,
    frames: u32,
    filling_since: Option<Instant>,
}

impl ResidencyLog {
    pub(super) fn observe(
        &mut self,
        residency: &Residency,
        expanded: u32,
        budget_horizon: Option<f32>,
    ) {
        let now = Instant::now();
        self.expanded_faces += u64::from(expanded);
        self.frames += 1;
        match (residency.has_undrawn(), self.filling_since) {
            (false, Some(since)) => {
                self.filling_since = None;
                debug!(
                    target: "cinnabar::shaderpack",
                    seconds = now.duration_since(since).as_secs_f32(),
                    sections = residency.sections.len(),
                    "shader-pack terrain complete"
                );
            }
            (true, None) => self.filling_since = Some(now),
            _ => {}
        }
        let start = *self.window_start.get_or_insert(now);
        if now.duration_since(start) < Duration::from_secs(1) {
            return;
        }
        let resident_faces: u64 = residency
            .sections
            .values()
            .map(|section| u64::from(section.faces.end - section.faces.start))
            .sum();
        debug!(
            target: "cinnabar::shaderpack",
            sections = residency.sections.len(),
            resident_mib = (resident_faces * residency.face_bytes()) >> 20,
            allocated_mib = (residency.capacity_faces() * residency.face_bytes()) >> 20,
            pending = residency.undrawn_len(),
            waiting = residency.waiting_len(),
            budget_horizon,
            expanded_faces = self.expanded_faces,
            frames = self.frames,
            "shader-pack terrain residency"
        );
        *self = Self {
            filling_since: self.filling_since,
            ..Self::default()
        };
    }
}

#[cfg(test)]
#[path = "residency_tests.rs"]
mod tests;
