//! Stable geometry slots; visibility changes only the ordered references to them.

use bevy::ecs::entity::EntityHashMap;

use super::sources::{SectionUnits, UnitSources, advance};
use crate::chunk::*;
use render_model::terrain_units::{TerrainUnit, VisibleTerrainUnit};

struct SectionSlots {
    source: Arc<SectionUnits>,
    slots: Vec<u32>,
}

/// Slots are reused after a section leaves; live sections never move for another section's edit.
#[derive(Default)]
pub(super) struct Descriptors {
    /// The sources `sections` was last brought up to.
    synced: Option<Arc<UnitSources>>,
    sections: EntityHashMap<SectionSlots>,
    pub(super) records: Vec<VisibleTerrainUnit>,
    free: Vec<u32>,
    pub(super) dirty: Vec<u32>,
}

impl Descriptors {
    /// Updates the sections that differ from the last synchronized sources, within a single
    /// binding; oversized streams use ordered paging.
    pub(super) fn synchronize(
        &mut self,
        sources: &Arc<UnitSources>,
        stream: usize,
        capacity: usize,
    ) -> bool {
        self.dirty.clear();
        let sections = &sources.streams[stream];
        let count = sections
            .iter()
            .map(|section| section.units.len())
            .sum::<usize>();
        if count > capacity || count == 0 {
            *self = Self::default();
            return count == 0;
        }
        let previous = self.synced.replace(Arc::clone(sources));
        let mut previous = previous
            .as_ref()
            .map_or(&[][..], |old| &old.streams[stream]);
        let mut changed = Vec::new();
        let mut release = |old: &Arc<SectionUnits>| {
            if let Some(section) = self.sections.remove(&old.entity) {
                self.free.extend(section.slots);
            }
        };
        for source in sections {
            match advance(&mut previous, source.main, &mut release) {
                Some(old) if Arc::ptr_eq(old, source) => continue,
                Some(old) if old.entity != source.entity => release(old),
                _ => {}
            }
            changed.push(source);
        }
        previous.iter().for_each(release);
        // Return every shrinking section's excess before growing any other section.
        for source in &changed {
            if let Some(section) = self.sections.get_mut(&source.entity)
                && section.slots.len() > source.units.len()
            {
                self.free.extend(section.slots.drain(source.units.len()..));
            }
        }
        for source in changed {
            let section = self
                .sections
                .entry(source.entity)
                .or_insert_with(|| SectionSlots {
                    source: Arc::clone(source),
                    slots: Vec::new(),
                });
            for (index, unit) in source.units.iter().enumerate() {
                let record = unit.descriptor();
                if index == section.slots.len() {
                    let slot = self.free.pop().unwrap_or_else(|| {
                        let slot = self.records.len() as u32;
                        self.records.push(record);
                        slot
                    });
                    section.slots.push(slot);
                    // A reused slot may contain equal bytes; publishing them is still bounded
                    // by the changed section and also initializes newly allocated slots.
                    self.records[slot as usize] = record;
                    self.dirty.push(slot);
                } else {
                    let slot = section.slots[index];
                    if self.records[slot as usize] != record {
                        self.records[slot as usize] = record;
                        self.dirty.push(slot);
                    }
                }
            }
            section.source = Arc::clone(source);
        }
        self.dirty.sort_unstable();
        self.dirty.dedup();
        debug_assert!(self.records.len() <= capacity);
        true
    }

    /// Emits references in the selected pass order while retaining hidden section descriptors.
    pub(super) fn select(
        &self,
        selected: &[Entity],
        camera: Option<[f64; 3]>,
        references: &mut Vec<u32>,
    ) -> u64 {
        references.clear();
        let mut padded = 0;
        for entity in selected {
            let Some(section) = self.sections.get(entity) else {
                continue;
            };
            section.source.visit(camera, |index, unit| {
                references.push(section.slots[index]);
                padded += u64::from(render_model::terrain_units::QUADS_PER_UNIT - unit.quad_count);
            });
        }
        padded
    }
}

/// Crossing a section centre plane changes which octant is nearest.
pub(super) fn octant_cell(camera: Option<[f64; 3]>) -> Option<[i64; 3]> {
    let side = world::SUB_CHUNK_SIDE as i64;
    camera.map(|p| p.map(|v| (v.floor() as i64).saturating_add(side / 2).div_euclid(side)))
}

impl SectionUnits {
    /// Both stable slots and oversized pages walk the same ordered references.
    pub(super) fn visit(
        &self,
        camera: Option<[f64; 3]>,
        mut emit: impl FnMut(usize, &TerrainUnit),
    ) {
        if self.model
            && self.units.len() > 1
            && let Some(eye) = camera
        {
            let origin = chunk_origin(self.key);
            let side = world::SUB_CHUNK_SIDE as i32;
            let corner = std::array::from_fn(|i| {
                if eye[i] >= f64::from(origin[i]) + f64::from(side) / 2.0 {
                    side
                } else {
                    0
                }
            });
            visit_models(&self.units, corner, emit);
        } else {
            let mask = facing(self.key, camera);
            for (index, unit) in self.units.iter().enumerate() {
                if faces(unit, mask) {
                    emit(index, unit);
                }
            }
        }
    }
}

/// Stable insertion only crosses disjoint boxes. Bounded windows keep work linear even for
/// dense custom geometry, with no per-section allocation when the camera moves.
fn visit_models(
    units: &[TerrainUnit],
    corner: [i32; 3],
    mut emit: impl FnMut(usize, &TerrainUnit),
) {
    const WINDOW: usize = 32;
    let mut order = [(0usize, 0i64); WINDOW];
    for (window, group) in units.chunks(WINDOW).enumerate() {
        for (i, unit) in group.iter().enumerate() {
            let [low, high] = unit.bounds;
            let distance = (0..3)
                .map(|axis| {
                    let delta =
                        i64::from(low[axis]) + i64::from(high[axis]) - 2 * i64::from(corner[axis]);
                    delta * delta
                })
                .sum();
            let mut position = i;
            while position > 0 {
                let (previous, key) = order[position - 1];
                if key <= distance
                    || gpu::model_layout::overlaps(group[previous].bounds, unit.bounds)
                {
                    break;
                }
                order[position] = order[position - 1];
                position -= 1;
            }
            order[position] = (i, distance);
        }
        for &(i, _) in &order[..group.len()] {
            emit(window * WINDOW + i, &group[i]);
        }
    }
}

/// Conservative directional selection shared by retained and oversized streams.
pub(super) fn facing(key: SubChunkKey, camera: Option<[f64; 3]>) -> meshing::FaceMask {
    camera.map_or(meshing::FaceMask::ALL, |camera| {
        meshing::sub_chunk_facing_faces(chunk_origin(key), camera)
    })
}

/// Nondirectional model and liquid units are never removed by cube face selection.
pub(super) fn faces(unit: &TerrainUnit, mask: meshing::FaceMask) -> bool {
    unit.facing
        .is_none_or(|face| mask.contains(meshing::Face::ALL[face as usize]))
}

#[cfg(test)]
mod tests;
