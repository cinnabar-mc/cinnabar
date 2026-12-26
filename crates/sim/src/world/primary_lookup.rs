//! Allocation-free single-layer lookups, separate from all-layer collision queries.

use super::{PaletteWorld, SubChunkKey, WorldQueryError, section::SectionCache};

impl PaletteWorld<'_> {
    /// The first-layer runtime id of a loaded block.
    pub fn primary_runtime_id(&self, block: [i32; 3]) -> Result<u32, WorldQueryError> {
        self.layer_runtime_id(0, block)
    }

    /// The second-layer runtime id of a loaded block, air where nothing shares its cell.
    pub fn extra_runtime_id(&self, block: [i32; 3]) -> Result<u32, WorldQueryError> {
        self.layer_runtime_id(1, block)
    }

    /// The runtime id vanilla's liquid lookup reads in a loaded block: the second layer unless
    /// it is air, then the first.
    pub fn liquid_runtime_id(&self, block: [i32; 3]) -> Result<u32, WorldQueryError> {
        Ok(self
            .layers_at(block, &mut SectionCache::default())?
            .liquid())
    }

    fn layer_runtime_id(&self, layer: usize, [x, y, z]: [i32; 3]) -> Result<u32, WorldQueryError> {
        let key = SubChunkKey::new(self.dimension, x >> 4, y >> 4, z >> 4);
        self.record_cell_read(key)?;
        if !self.store.is_sub_chunk_loaded(key) {
            if self.unloaded_boundary_revision(key.chunk()).is_some() {
                return Ok(self.registry.air_runtime_id);
            }
            return Err(WorldQueryError::UnloadedChunk(key.chunk()));
        }
        let Some(sub_chunk) = self.store.sub_chunk_ref(key) else {
            return Ok(self.registry.air_runtime_id);
        };
        if sub_chunk.storages().len() <= layer {
            return Ok(self.registry.air_runtime_id);
        }
        Ok(sub_chunk
            .runtime_id(
                layer,
                x.rem_euclid(16) as u8,
                y.rem_euclid(16) as u8,
                z.rem_euclid(16) as u8,
            )
            .expect("validated palette storage resolves every local coordinate"))
    }
}
