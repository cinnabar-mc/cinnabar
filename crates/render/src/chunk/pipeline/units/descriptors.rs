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
            let mask = facing(section.source.key, camera);
            for (unit, &slot) in section.source.units.iter().zip(&section.slots) {
                if faces(unit, mask) {
                    references.push(slot);
                    padded +=
                        u64::from(render_model::terrain_units::QUADS_PER_UNIT - unit.quad_count);
                }
            }
        }
        padded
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
