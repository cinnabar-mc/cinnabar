//! Cached sub-chunk reads shared by every per-cell palette scan.

use std::sync::Arc;

use world::{SubChunk, SubChunkKey};

use super::{PaletteWorld, WorldQueryError};

/// Which sides of the swept cells can have owners in this section.
#[derive(Clone, Copy, Default)]
pub(super) struct Reach {
    pub(super) below: u8,
    pub(super) above: u8,
}

impl Reach {
    /// A set bit admits owners on that side of the swept cells along one axis.
    pub(super) fn include(&mut self, axis: usize, below: bool, above: bool) {
        self.below |= u8::from(below) << axis;
        self.above |= u8::from(above) << axis;
    }

    /// All shapes stay inside their owner cells.
    #[inline]
    pub(super) fn confined(self) -> bool {
        self.below | self.above == 0
    }
}

/// Runtime IDs a scan may encounter, including implicit air in a storage-free section.
pub(super) fn section_ids(section: Option<&SubChunk>, air: u32) -> impl Iterator<Item = u32> {
    let layers = section.map_or(&[][..], SubChunk::storages);
    layers
        .iter()
        .flat_map(|layer| layer.palette().values().iter().copied())
        .chain(layers.is_empty().then_some(air))
}

/// Adjacent sections, including those meeting at a corner, occupy distinct slots.
pub(super) fn section_slot(key: SubChunkKey) -> usize {
    ((key.x & 1) << 2 | (key.y & 1) << 1 | (key.z & 1)) as usize
}

/// The sub-chunk a scan read last, so its cells look the section up once instead of once each.
#[derive(Default)]
pub(super) struct SectionCache {
    key: Option<SubChunkKey>,
    /// `None` when the section is unloaded; `Some(None)` when loaded with no palette storage.
    section: Option<Option<Arc<SubChunk>>>,
}

impl SectionCache {
    /// The loaded section at `key` (`Some(None)` for an all-air one), or `None` when unloaded.
    pub(super) fn get(
        &mut self,
        world: &PaletteWorld<'_>,
        key: SubChunkKey,
    ) -> Option<&Option<Arc<SubChunk>>> {
        world.record_cell_read(key).ok()?;
        if self.key != Some(key) {
            self.key = Some(key);
            self.section = world
                .store
                .is_sub_chunk_loaded(key)
                .then(|| world.store.sub_chunk(key));
        }
        self.section.as_ref()
    }
}

/// Every storage layer's runtime id at one block, borrowed from a [`SectionCache`].
///
/// A block without palette storage (an absent or storage-free section, or an unloaded
/// movement-boundary column) reads as one air layer.
#[derive(Clone, Copy)]
pub(super) struct BlockLayers<'a> {
    section: Option<&'a SubChunk>,
    local: [u8; 3],
    air: u32,
}

impl<'a> BlockLayers<'a> {
    /// The layers of the block at `position` in a loaded section.
    pub(super) fn new(section: Option<&'a SubChunk>, position: [i32; 3], air: u32) -> Self {
        Self {
            section: section.filter(|section| !section.storages().is_empty()),
            local: position.map(|coordinate| coordinate.rem_euclid(16) as u8),
            air,
        }
    }

    /// Number of layers; always at least one.
    pub(super) fn len(self) -> usize {
        self.section.map_or(1, |section| section.storages().len())
    }

    /// The runtime id stored on `layer`, or `None` past the last layer.
    pub(super) fn get(self, layer: usize) -> Option<u32> {
        match self.section {
            None => (layer == 0).then_some(self.air),
            Some(section) => {
                let [x, y, z] = self.local;
                section.runtime_id(layer, x, y, z)
            }
        }
    }

    /// The runtime id vanilla's liquid lookup reads: the second layer unless it is air, then
    /// the primary.
    pub(super) fn liquid(self) -> u32 {
        self.get(1)
            .filter(|id| *id != self.air)
            .or_else(|| self.get(0))
            .expect("validated palette storage resolves every local coordinate")
    }

    /// Runtime ids from the primary layer upward.
    pub(super) fn iter(self) -> impl Iterator<Item = u32> {
        (0..self.len()).map(move |layer| {
            self.get(layer)
                .expect("validated palette storage resolves every local coordinate")
        })
    }
}

impl PaletteWorld<'_> {
    /// Reads the layers of a loaded block through `section`.
    ///
    /// An unloaded section reads as air only inside an unloaded movement-boundary column;
    /// otherwise it fails with [`WorldQueryError::UnloadedChunk`] for its column.
    pub(super) fn layers_at<'c>(
        &self,
        [x, y, z]: [i32; 3],
        section: &'c mut SectionCache,
    ) -> Result<BlockLayers<'c>, WorldQueryError> {
        let key = SubChunkKey::new(self.dimension, x >> 4, y >> 4, z >> 4);
        let air = self.registry.air_runtime_id;
        let Some(loaded) = section.get(self, key) else {
            if self.unloaded_boundary_revision(key.chunk()).is_some() {
                return Ok(BlockLayers {
                    section: None,
                    local: [0; 3],
                    air,
                });
            }
            return Err(WorldQueryError::UnloadedChunk(key.chunk()));
        };
        Ok(BlockLayers::new(loaded.as_deref(), [x, y, z], air))
    }
}
