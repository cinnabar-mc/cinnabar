//! Answers mods' `terrain.list-columns` and `terrain.read-column` subscriptions from the
//! columns the client holds.
use std::ops::Range;

use mod_host::{
    ColumnAnswer, ColumnCheck, ColumnRequest, ListedColumns, TerrainBlockEntity, TerrainColumn,
    TerrainColumnArea, TerrainColumnBiomes, TerrainColumnList, TerrainColumnParts,
    TerrainColumnQuery, TerrainColumnSection, TerrainColumnState, TerrainColumnSummary,
    TerrainPackedStorage, TerrainPosition, TerrainReadError, TerrainStamp,
};
use world::{Chunk, ChunkKey, ChunkStore, Palette, PalettedStorage, SubChunk, SubChunkKey};

/// This frame's columns.
pub(super) struct Source<'a, D> {
    pub store: &'a ChunkStore,
    /// The current dimension's section heights.
    pub sections: Range<i32>,
    /// The session, dimension and registry generation; the revision belongs to each column.
    pub scope: TerrainStamp,
    /// Names a runtime ID as the block registry knows it.
    pub describe: D,
}

impl<D: Fn(u32) -> TerrainColumnState> Source<'_, D> {
    fn key(&self, x: i32, z: i32) -> ChunkKey {
        ChunkKey::new(self.scope.dimension, x, z)
    }

    /// The stamp of a held column's current contents.
    fn stamp(&self, key: ChunkKey) -> Option<TerrainStamp> {
        Some(TerrainStamp {
            revision: self.store.column_revision(key)?,
            ..self.scope
        })
    }

    fn list(&self, area: &TerrainColumnArea) -> TerrainColumnList {
        let columns = (area.min_x..area.max_x)
            .flat_map(|x| (area.min_z..area.max_z).map(move |z| (x, z)))
            .filter_map(|(x, z)| {
                let key = self.key(x, z);
                Some(TerrainColumnSummary {
                    x,
                    z,
                    revision: self.store.column_revision(key)?,
                    complete: self.store.is_chunk_loaded(key),
                })
            })
            .collect();
        TerrainColumnList {
            session: self.scope.session,
            dimension: self.scope.dimension,
            columns,
        }
    }

    /// Copies the selected parts of a held column; none when the column is not held.
    fn column(&self, query: &TerrainColumnQuery) -> Option<ColumnAnswer> {
        let key = self.key(query.x, query.z);
        let stamp = self.stamp(key)?;
        let mut column = TerrainColumn {
            stamp,
            x: query.x,
            z: query.z,
            complete: self.store.is_chunk_loaded(key),
            sections: Vec::new(),
            state_count: 0,
            states: Vec::new(),
            biomes: Vec::new(),
            block_entity_count: 0,
            block_entities: Vec::new(),
            block_entity_nbt: Vec::new(),
        };
        Some(match self.copy_parts(key, query, &mut column) {
            Some(()) => ColumnAnswer::Column(column),
            None => ColumnAnswer::TooLarge(stamp),
        })
    }

    /// Fills in the selected parts; none once they need more than one column answer may hold.
    fn copy_parts(
        &self,
        key: ChunkKey,
        query: &TerrainColumnQuery,
        column: &mut TerrainColumn,
    ) -> Option<()> {
        let parts = query.parts;
        let heights =
            self.sections.start.max(query.min_section)..self.sections.end.min(query.max_section);
        let mut budget = Budget(mod_api::MAX_TERRAIN_COLUMN_BYTES);
        if parts.contains(TerrainColumnParts::BLOCKS) {
            for (y, layers) in self.known_sections(key, heights.clone()) {
                let layers = layers
                    .iter()
                    .map(|layer| {
                        budget.pack(
                            layer.bits_per_index(),
                            layer.packed_words(),
                            layer.palette(),
                        )
                    })
                    .collect::<Option<Vec<_>>>()?;
                column.sections.push(TerrainColumnSection { y, layers });
            }
        }
        if parts.contains(TerrainColumnParts::STATES) {
            let layers = self
                .known_sections(key, heights.clone())
                .flat_map(|(_, layers)| layers);
            self.copy_states(layers, query.first_state, &mut budget, column)?;
        }
        let Some(chunk) = self.store.chunk(key) else {
            return Some(());
        };
        if parts.contains(TerrainColumnParts::BIOMES) {
            for (y, biomes) in heights.filter_map(|y| Some((y, chunk.biome_storage(y)?))) {
                let storage = budget.pack(
                    biomes.bits_per_index(),
                    biomes.packed_words(),
                    biomes.palette(),
                )?;
                column.biomes.push(TerrainColumnBiomes { y, storage });
            }
        }
        if parts.contains(TerrainColumnParts::BLOCK_ENTITIES) {
            copy_block_entities(chunk, query.first_block_entity, &mut budget, column)?;
        }
        Some(())
    }

    /// The layers of each section the server has sent, from the bottom up.
    fn known_sections(
        &self,
        key: ChunkKey,
        heights: Range<i32>,
    ) -> impl Iterator<Item = (i32, &[PalettedStorage])> {
        heights.filter_map(move |y| {
            let section = SubChunkKey::from_chunk(key, y);
            self.store.is_sub_chunk_loaded(section).then(|| {
                let blocks = self.store.sub_chunk_ref(section);
                (y, blocks.map(SubChunk::storages).unwrap_or_default())
            })
        })
    }

    /// Names one page of the distinct runtime IDs in `layers`. Scanning a palette spends as much
    /// as copying it, which bounds the IDs collected here.
    fn copy_states<'s>(
        &self,
        layers: impl Iterator<Item = &'s PalettedStorage>,
        first: u32,
        budget: &mut Budget,
        column: &mut TerrainColumn,
    ) -> Option<()> {
        let mut ids = Vec::new();
        for layer in layers {
            let palette = layer.palette().values();
            budget.spend(size_of_val(palette))?;
            ids.extend_from_slice(palette);
        }
        ids.sort_unstable();
        ids.dedup();
        column.state_count = ids.len() as u32;
        let mut page = 0;
        for &runtime_id in ids.iter().skip(first as usize) {
            let state = (self.describe)(runtime_id);
            let bytes = mod_host::terrain_state_bytes(&state);
            page += bytes;
            if page > mod_api::MAX_TERRAIN_STATE_BYTES && !column.states.is_empty() {
                break;
            }
            budget.spend(bytes)?;
            column.states.push(state);
        }
        Some(())
    }
}

/// Copies one page of a column's block entities.
fn copy_block_entities(
    chunk: &Chunk,
    first: u32,
    budget: &mut Budget,
    column: &mut TerrainColumn,
) -> Option<()> {
    let stored = chunk.block_entities();
    column.block_entity_count = stored.len() as u32;
    for (position, nbt) in stored.skip(first as usize) {
        let nbt = nbt.bytes();
        if column.block_entity_nbt.len() + nbt.len() > mod_api::MAX_TERRAIN_BLOCK_ENTITY_BYTES
            && !column.block_entities.is_empty()
        {
            break;
        }
        budget.spend(nbt.len())?;
        column.block_entities.push(TerrainBlockEntity {
            position: TerrainPosition {
                x: position.x,
                y: position.y,
                z: position.z,
            },
            nbt_bytes: nbt.len() as u32,
        });
        column.block_entity_nbt.extend_from_slice(nbt);
    }
    Some(())
}

/// Bytes one sample may still copy or scan. The host checks the answer's exact size.
struct Budget(usize);

impl Budget {
    /// Spends `bytes`; none when they do not fit.
    fn spend(&mut self, bytes: usize) -> Option<()> {
        self.0 = self.0.checked_sub(bytes)?;
        Some(())
    }

    /// Copies one packed storage; none when it does not fit.
    fn pack(&mut self, bits: u8, words: &[u32], palette: &Palette) -> Option<TerrainPackedStorage> {
        let palette = palette.values();
        self.spend(size_of_val(words) + size_of_val(palette))?;
        Some(TerrainPackedStorage {
            bits,
            words: words.to_vec(),
            palette: palette.to_vec(),
        })
    }
}

impl<D: Fn(u32) -> TerrainColumnState> mod_host::ColumnSource for Source<'_, D> {
    fn check(&mut self, request: &ColumnRequest, retained: Option<&ColumnAnswer>) -> ColumnCheck {
        let current = match request {
            ColumnRequest::List(_) => {
                let held = (
                    self.store.content_revision(),
                    self.scope.session,
                    self.scope.dimension,
                );
                matches!(retained, Some(ColumnAnswer::List(listed))
                    if (listed.content, listed.list.session, listed.list.dimension) == held)
            }
            ColumnRequest::Read(query) => {
                let Some(held) = self.stamp(self.key(query.x, query.z)) else {
                    return ColumnCheck::Failed(TerrainReadError::Unavailable);
                };
                matches!(retained, Some(
                    ColumnAnswer::Column(TerrainColumn { stamp, .. })
                    | ColumnAnswer::TooLarge(stamp),
                ) if *stamp == held)
            }
        };
        if current {
            ColumnCheck::Current
        } else {
            ColumnCheck::Stale
        }
    }

    fn sample(&mut self, request: &ColumnRequest) -> Result<ColumnAnswer, TerrainReadError> {
        match request {
            ColumnRequest::List(area) => Ok(ColumnAnswer::List(ListedColumns {
                content: self.store.content_revision(),
                list: self.list(area),
            })),
            ColumnRequest::Read(query) => self.column(query).ok_or(TerrainReadError::Unavailable),
        }
    }
}

#[cfg(test)]
mod tests;
