//! Per-column scan results, rebuilt only when the column's blocks or block entities change.

use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};

use assets::BlockEntityRouteKind;
use world::{BlockEntityKey, BlockEntityNbt, Chunk, SubChunk};

use super::{
    super::describe::Template,
    beacon::CachedBeam,
    portals::{self, PortalCell},
};

/// A column's portal cells and drawable block entities, valid while its maps are unchanged.
pub(super) struct ColumnScan {
    sub_chunks: Weak<BTreeMap<i32, Arc<SubChunk>>>,
    block_entities: Weak<BTreeMap<BlockEntityKey, Arc<BlockEntityNbt>>>,
    sections: BTreeMap<i32, portals::SectionScan>,
    pub(super) has_portals: bool,
    /// Block entities routed to a model or text overlay, in key order.
    pub(super) entities: Vec<ColumnEntity>,
    /// Beam sections filled only after distance and submission admission.
    pub(super) beacons: BTreeMap<BlockEntityKey, CachedBeam>,
    /// The frame that last used this scan; older scans are dropped after each frame.
    pub(super) seen_frame: u64,
}

/// One routed block entity and the template its NBT and block describe.
pub(super) struct ColumnEntity {
    pub(super) key: BlockEntityKey,
    nbt: Arc<BlockEntityNbt>,
    runtime_id: u32,
    pub(super) template: Option<Template>,
    center_light: Option<(u64, (u8, u8))>,
}

impl ColumnEntity {
    /// Reuses only a fixed, center-lit model in the same submission slot. A changed
    /// visibility prefix can put a different block here even in a settled window.
    pub(super) fn retains(
        &self,
        previous: Option<&render_model::BlockEntitySubmission>,
        revision: Option<u64>,
    ) -> bool {
        let Some(Template::Static(kind)) = &self.template else {
            return false;
        };
        let Some((stamp, (block, sky))) = self.center_light else {
            return false;
        };
        revision == Some(stamp)
            && previous.is_some_and(|slot| {
                slot.block == self.key.position()
                    && slot.kind == *kind
                    && slot.light == super::model_light(kind, block, sky)
            })
    }

    /// Retains the fixed center sample across animation and camera changes. Beds and
    /// moving piston plates use their own sampling paths.
    pub(super) fn center_light(
        &mut self,
        revision: Option<u64>,
        sample: impl FnOnce() -> (u8, u8),
    ) -> (u8, u8) {
        if let Some((old, light)) = self.center_light
            && revision == Some(old)
        {
            return light;
        }
        let light = sample();
        self.center_light = revision.map(|revision| (revision, light));
        light
    }
}

/// Replaces the next visible slot without disturbing later candidates for reuse.
pub(super) fn write_submission(
    slots: &mut Vec<render_model::BlockEntitySubmission>,
    submitted: &mut usize,
    submission: render_model::BlockEntitySubmission,
) {
    if let Some(slot) = slots.get_mut(*submitted) {
        *slot = submission;
    } else {
        slots.push(submission);
    }
    *submitted += 1;
}

/// Rounding a distant block center to f32 can put the actual light sample in
/// another column. In that case there is no reusable local revision.
pub(super) fn center_revision(
    center: bevy::math::Vec3,
    key: world::ChunkKey,
    revision: &mut Option<Option<u64>>,
    stream: &chunk_pipeline::WorldStream,
) -> Option<u64> {
    let side = world::SUB_CHUNK_SIDE as i32;
    if (center.x.floor() as i32).div_euclid(side) == key.x
        && (center.z.floor() as i32).div_euclid(side) == key.z
    {
        *revision.get_or_insert_with(|| stream.column_light_revision(key))
    } else {
        None
    }
}

impl ColumnScan {
    /// Records `chunk`'s current maps so a later edit to either invalidates this scan.
    pub(super) fn new(chunk: &Chunk, entities: Vec<ColumnEntity>) -> Self {
        Self {
            sub_chunks: Arc::downgrade(&chunk.shared_sub_chunks()),
            block_entities: Arc::downgrade(&chunk.shared_block_entities()),
            sections: BTreeMap::new(),
            has_portals: false,
            entities,
            beacons: BTreeMap::new(),
            seen_frame: 0,
        }
    }

    /// Reuses palette results and beams whose source cells have not changed.
    pub(super) fn refresh(
        &mut self,
        key: world::ChunkKey,
        chunk: &Chunk,
        classify: impl FnMut(u32) -> Option<render_model::BlockEntityKind>,
        settle: impl FnMut(&mut Vec<PortalCell>),
    ) {
        let sections = chunk.shared_sub_chunks();
        let entities = chunk.shared_block_entities();
        let highest = portals::refresh(key, &sections, &mut self.sections, classify, settle);
        self.has_portals = self
            .sections
            .values()
            .any(|section| !section.cells.is_empty());
        self.beacons.retain(|&key, beam| {
            let Ok(index) = self
                .entities
                .binary_search_by_key(&key, |entity| entity.key)
            else {
                return false;
            };
            let old = &self.entities[index];
            if !entities
                .get(&key)
                .is_some_and(|nbt| Arc::ptr_eq(nbt, &old.nbt))
            {
                return false;
            }
            let y = key.sub_chunk().y;
            if highest < Some(y) {
                return true;
            }
            let [x, local_y, z] = key.position().map(|v| (v & 15) as u8);
            highest == Some(y)
                && sections.get(&y).is_some_and(|section| {
                    section.runtime_id(0, x, local_y, z) == Some(old.runtime_id)
                        && beam.unchanged_above(key, section)
                })
        });
        self.sub_chunks = Arc::downgrade(&sections);
        self.block_entities = Arc::downgrade(&entities);
    }

    /// Only columns with drawable cells need per-frame placement and visibility.
    pub(super) fn active(&self) -> bool {
        self.has_portals || self.entities.iter().any(|entity| entity.template.is_some())
    }

    /// Empty columns bypass the section walk on every frame.
    pub(super) fn portals(&self) -> impl Iterator<Item = &PortalCell> {
        self.has_portals
            .then(|| self.sections.values())
            .into_iter()
            .flatten()
            .flat_map(|section| &section.cells)
    }

    /// Whether `chunk` still holds the maps this scan was built from.
    pub(super) fn is_current(&self, chunk: &Chunk) -> bool {
        chunk.holds_sub_chunks(&self.sub_chunks) && chunk.holds_block_entities(&self.block_entities)
    }
}

/// The terrain and column window one pass scanned: while they are unchanged after a pass
/// that left every column current, no column needs a rescan.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::block_entities) struct ColumnWindow {
    pub(in crate::block_entities) terrain: u64,
    pub(in crate::block_entities) columns: [std::ops::RangeInclusive<i32>; 2],
    pub(in crate::block_entities) eye_column: [i32; 2],
}

impl ColumnWindow {
    /// Preserves submission order while bypassing empty columns in a settled window.
    pub(super) fn keys<'a>(
        &self,
        dimension: i32,
        active: Option<&'a [world::ChunkKey]>,
    ) -> impl Iterator<Item = world::ChunkKey> + use<'a> {
        let [xs, zs] = self.columns.clone();
        active.into_iter().flatten().copied().chain(
            active
                .is_none()
                .then_some(xs)
                .into_iter()
                .flatten()
                .flat_map(move |x| {
                    zs.clone()
                        .map(move |z| world::ChunkKey::new(dimension, x, z))
                }),
        )
    }

    /// Loaded columns of the window outside the eye's near reach whose scans `is_stale`
    /// reports out of date, in scan order.
    pub(in crate::block_entities) fn stale_distant<'a>(
        &'a self,
        dimension: i32,
        store: &'a world::ChunkStore,
        is_stale: impl Fn(world::ChunkKey, &Chunk) -> bool + 'a,
    ) -> impl Iterator<Item = world::ChunkKey> + 'a {
        self.keys(dimension, None).filter(move |key| {
            !is_near_column(self.eye_column, key.x, key.z)
                && store.chunk(*key).is_some_and(|chunk| is_stale(*key, chunk))
        })
    }
}

/// Maximum distant-column rescans per frame; near edits bypass this streaming budget.
pub(in crate::block_entities) const MAX_COLUMN_RESCANS_PER_FRAME: usize = 8;

/// Rotates distant rescan admission without changing the scene's submission order.
#[derive(Default)]
pub(in crate::block_entities) struct RescanOrder {
    cursor: Option<world::ChunkKey>,
}

impl RescanOrder {
    /// Selects at most the frame limit from sorted dirty keys, wrapping after the last admission.
    pub(in crate::block_entities) fn select(
        &mut self,
        dirty: impl Iterator<Item = world::ChunkKey>,
    ) -> [Option<world::ChunkKey>; MAX_COLUMN_RESCANS_PER_FRAME] {
        let mut selected = [None; MAX_COLUMN_RESCANS_PER_FRAME];
        let mut wrapped = [None; MAX_COLUMN_RESCANS_PER_FRAME];
        let (mut next, mut first) = (0, 0);
        for key in dirty {
            if self.cursor.is_none_or(|cursor| key > cursor) {
                selected[next] = Some(key);
                next += 1;
                if next == selected.len() {
                    break;
                }
            } else if first < wrapped.len() {
                wrapped[first] = Some(key);
                first += 1;
            }
        }
        for key in wrapped.into_iter().take(first).take(selected.len() - next) {
            selected[next] = key;
            next += 1;
        }
        if next > 0 {
            self.cursor = selected[next - 1];
        }
        selected
    }
}
/// Columns within this many columns of the eye's rescan on every change outside the budget,
/// so blocks the player edits within reach never wait for streaming elsewhere.
const NEAR_COLUMN_REACH: i32 = 1;

/// Whether column (`chunk_x`, `chunk_z`) is one of the eye column's near neighbours.
pub(in crate::block_entities) fn is_near_column(
    eye_column: [i32; 2],
    chunk_x: i32,
    chunk_z: i32,
) -> bool {
    (chunk_x - eye_column[0]).abs() <= NEAR_COLUMN_REACH
        && (chunk_z - eye_column[1]).abs() <= NEAR_COLUMN_REACH
}

/// Reuses current scans and refreshes near or budgeted columns.
/// Deferred columns keep their stale scan, or return `None` until first scanned.
/// `is_current` checks the scan against the chunk without rebuilding it.
pub(in crate::block_entities) fn frame_scan<S>(
    previous: Option<S>,
    chunk: &Chunk,
    near: bool,
    rescans_left: &mut usize,
    is_current: impl Fn(&S, &Chunk) -> bool,
    rescan: impl FnOnce(Option<S>) -> S,
) -> Option<S> {
    match previous {
        Some(scan) if is_current(&scan, chunk) => Some(scan),
        previous if near => Some(rescan(previous)),
        previous if *rescans_left > 0 => {
            *rescans_left -= 1;
            Some(rescan(previous))
        }
        stale => stale,
    }
}

/// `chunk`'s block entities that route to a model or text overlay, or are an overlay host's
/// cell overlays, and sit on a loaded block.
/// An entity whose NBT and block are unchanged keeps its template from `previous`;
/// `describe` builds the rest from `(id, runtime id, NBT, block position)`.
pub(super) fn routed_entities(
    chunk: &Chunk,
    mut previous: Vec<ColumnEntity>,
    mut describe: impl FnMut(&str, u32, &BlockEntityNbt, [i32; 3]) -> Option<Template>,
) -> Vec<ColumnEntity> {
    let sub_chunks = chunk.shared_sub_chunks();
    let mut entities = Vec::new();
    for (key, nbt) in chunk.shared_block_entities().iter() {
        let Some(id) = nbt.id() else {
            continue;
        };
        if nbt.cell_overlays().is_none()
            && !matches!(
                assets::block_entity_route(id),
                Some(BlockEntityRouteKind::Model | BlockEntityRouteKind::TextOverlay)
            )
        {
            continue;
        }
        let [x, y, z] = key.position();
        let Some(runtime_id) = sub_chunks.get(&key.sub_chunk().y).and_then(|sub_chunk| {
            sub_chunk.runtime_id(0, (x & 15) as u8, (y & 15) as u8, (z & 15) as u8)
        }) else {
            continue;
        };
        let unchanged = previous
            .binary_search_by(|entity| entity.key.cmp(key))
            .ok()
            .filter(|&index| {
                Arc::ptr_eq(&previous[index].nbt, nbt) && previous[index].runtime_id == runtime_id
            });
        let template = match unchanged {
            Some(index) => previous[index].template.take(),
            None => describe(id, runtime_id, nbt, [x, y, z]),
        };
        entities.push(ColumnEntity {
            key: *key,
            nbt: Arc::clone(nbt),
            runtime_id,
            template,
            center_light: None,
        });
    }
    entities
}

#[cfg(test)]
#[path = "columns_tests.rs"]
mod tests;
