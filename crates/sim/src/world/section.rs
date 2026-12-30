//! Cached sub-chunk reads shared by every per-cell palette scan.

use world::{ChunkKey, SubChunk, SubChunkKey};

use super::{
    BlockPhysicsFacts, PaletteWorld, PhysicsLayers, SurfaceResponse, WorldCollisionIdentity,
    WorldQueryError,
};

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
pub(super) struct SectionCache<'world> {
    key: Option<SubChunkKey>,
    /// `None` when the section is unloaded; `Some(None)` when loaded with no palette storage.
    section: Option<Option<&'world SubChunk>>,
}

impl<'world> SectionCache<'world> {
    /// The loaded section at `key` (`Some(None)` for an all-air one), or `None` when unloaded.
    pub(super) fn get(
        &mut self,
        world: &PaletteWorld<'world>,
        key: SubChunkKey,
    ) -> Option<Option<&'world SubChunk>> {
        world.record_cell_read(key).ok()?;
        if self.key != Some(key) {
            self.key = Some(key);
            self.section = world
                .store
                .is_sub_chunk_loaded(key)
                .then(|| world.store.sub_chunk_ref(key));
        }
        self.section
    }
}

/// Every storage layer's runtime id at one block, borrowed from a [`SectionCache`].
///
/// A block without palette storage (a storage-free section, or an unloaded one that movement
/// fills) reads as one layer of `air`, which is the stand-in block in a section movement awaits.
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

impl<'world> PaletteWorld<'world> {
    /// Reads the layers of a loaded block through `section`.
    ///
    /// An unloaded section reads as [`Self::unloaded_section_block`].
    pub(super) fn layers_at(
        &self,
        [x, y, z]: [i32; 3],
        section: &mut SectionCache<'world>,
    ) -> Result<BlockLayers<'world>, WorldQueryError> {
        let key = SubChunkKey::new(self.dimension, x >> 4, y >> 4, z >> 4);
        let air = self.registry.air_runtime_id;
        let Some(loaded) = section.get(self, key) else {
            return self.unloaded_section_block(key).map(|block| BlockLayers {
                section: None,
                local: [0; 3],
                air: block,
            });
        };
        Ok(BlockLayers::new(loaded, [x, y, z], air))
    }

    /// The block every cell of the unloaded `section` reads as.
    ///
    /// For movement, that is air inside an unloaded boundary column or outside the dimension's
    /// height, and the registry's stand-in block elsewhere. Without either, it fails with
    /// [`WorldQueryError::UnloadedChunk`] for the section's column.
    pub(super) fn unloaded_section_block(
        &self,
        section: SubChunkKey,
    ) -> Result<u32, WorldQueryError> {
        let column = section.chunk();
        if self.unloaded_collision_barriers {
            let outside = self
                .dimension_rows
                .as_ref()
                .is_some_and(|rows| !rows.contains(&(section.y * world::SUB_CHUNK_SIDE as i32)));
            if outside || self.unloaded_boundary_revision(column).is_some() {
                return Ok(self.registry.air_runtime_id);
            }
            if let Some(block) = self.registry.unloaded_section_runtime_id {
                return Ok(block);
            }
        }
        Err(WorldQueryError::UnloadedChunk(column))
    }

    /// The physics of `runtime_id` placed at `block`. A moving block bounces as the slime it
    /// carries.
    pub(super) fn facts_at(
        &self,
        runtime_id: u32,
        block: [i32; 3],
    ) -> Result<BlockPhysicsFacts, WorldQueryError> {
        let mut facts = self
            .registry
            .movement_facts(runtime_id)
            .ok_or(WorldQueryError::UnknownRuntimeId { runtime_id, block })?;
        if self.carries_slime(runtime_id, block) {
            facts.surface_response = SurfaceResponse::MovedSlime;
        }
        Ok(facts)
    }

    /// Keeps the common one- and two-layer reads on the stack.
    pub(super) fn read_layers(
        &self,
        block: [i32; 3],
        identity: &mut Option<WorldCollisionIdentity>,
    ) -> Result<PhysicsLayers, WorldQueryError> {
        let revision =
            self.column_revision(ChunkKey::new(self.dimension, block[0] >> 4, block[2] >> 4))?;
        let layers = self.layers_at(block, &mut SectionCache::default())?;
        let facts = |runtime_id| self.facts_at(runtime_id, block);
        let sample = match layers.len() {
            1 => PhysicsLayers::Single(facts(layers.get(0).expect("primary layer"))?),
            2 => PhysicsLayers::Pair([
                facts(layers.get(0).expect("primary layer"))?,
                facts(layers.get(1).expect("secondary layer"))?,
            ]),
            _ => PhysicsLayers::Owned(layers.iter().map(facts).collect::<Result<_, _>>()?),
        };
        if !identity
            .as_ref()
            .is_some_and(|reads| reads.covers(self.registry.identity(), revision))
        {
            WorldCollisionIdentity::accumulate(
                identity,
                WorldCollisionIdentity::single(self.registry.identity(), revision),
            )?;
        }
        Ok(sample)
    }

    /// A missing response in every primary palette rules out the whole vertical probe.
    pub(super) fn section_may_have_surface(
        &self,
        [x, bottom, z]: [i32; 3],
        top: i32,
        surface: SurfaceResponse,
    ) -> bool {
        // Observations must see each actual read, including missing terrain.
        if self.read_observation.is_some() {
            return true;
        }
        let matches = |id| {
            self.registry
                .physics(id)
                .is_some_and(|physics| physics.surface_response == surface)
        };
        (bottom >> 4..=top >> 4).any(|y| {
            let key = SubChunkKey::new(self.dimension, x >> 4, y, z >> 4);
            let layer = self
                .store
                .sub_chunk_ref(key)
                .and_then(|section| section.storages().first());
            match layer {
                None => matches(self.registry.air_runtime_id),
                Some(layer) => layer.palette().values().iter().copied().any(matches),
            }
        })
    }
}
