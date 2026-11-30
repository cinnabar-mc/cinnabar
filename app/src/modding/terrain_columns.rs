//! Answers mods' `terrain.list-columns` and `terrain.read-column` subscriptions from the
//! columns the client holds.
use std::{collections::BTreeSet, sync::Arc};

use mod_host::{
    ColumnAnswer, ColumnCheck, ColumnRequest, ListedColumns, TerrainBlockEntity, TerrainColumn,
    TerrainColumnArea, TerrainColumnBiomes, TerrainColumnList, TerrainColumnParts,
    TerrainColumnQuery, TerrainColumnSection, TerrainColumnState, TerrainColumnSummary,
    TerrainPackedStorage, TerrainPosition, TerrainReadError, TerrainStamp,
};
use world::{ChunkKey, ChunkStore, PalettedStorage, SubChunkKey};

/// The block registry's names for runtime IDs, without the tags region reads also report.
pub(super) trait StateNames {
    fn identifier(&self, runtime_id: u32) -> Option<&str>;
    fn canonical_state(&self, runtime_id: u32) -> Option<String>;
}

/// This frame's columns, with the registry's names for their states.
pub(super) struct Source<'a, N> {
    pub store: &'a ChunkStore,
    /// The current dimension's section heights.
    pub sections: std::ops::Range<i32>,
    /// The session, dimension and registry generation; the revision belongs to each column.
    pub scope: TerrainStamp,
    pub names: &'a N,
}

impl<N: StateNames> Source<'_, N> {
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

    /// Copies the selected parts of a held column, or stops once they are certain to be too
    /// large. None when the column is not held.
    fn column(&self, query: &TerrainColumnQuery) -> Option<ColumnAnswer> {
        let key = self.key(query.x, query.z);
        let stamp = self.stamp(key)?;
        let chunk = self.store.chunk(key);
        let parts = query.parts;
        let heights =
            self.sections.start.max(query.min_section)..self.sections.end.min(query.max_section);
        let mut budget = Budget(mod_api::MAX_TERRAIN_COLUMN_BYTES);
        let mut sections = Vec::new();
        let mut ids = BTreeSet::new();
        if parts.intersects(TerrainColumnParts::BLOCKS | TerrainColumnParts::STATES) {
            for y in heights.clone() {
                let section = SubChunkKey::from_chunk(key, y);
                if !self.store.is_sub_chunk_loaded(section) {
                    continue;
                }
                let layers = self
                    .store
                    .sub_chunk_ref(section)
                    .map_or(&[][..], world::SubChunk::storages);
                if parts.contains(TerrainColumnParts::STATES) {
                    ids.extend(layers.iter().flat_map(|layer| layer.palette().values()));
                }
                if parts.contains(TerrainColumnParts::BLOCKS) {
                    let bytes = layers
                        .iter()
                        .map(|layer| packed_bytes(layer.packed_words(), layer.palette()))
                        .sum();
                    if !budget.spend(bytes) {
                        return Some(ColumnAnswer::TooLarge(stamp));
                    }
                    sections.push(TerrainColumnSection {
                        y,
                        layers: layers.iter().map(block_storage).collect(),
                    });
                }
            }
        }
        let mut biomes = Vec::new();
        if let Some(chunk) = chunk.filter(|_| parts.contains(TerrainColumnParts::BIOMES)) {
            for (y, storage) in heights.filter_map(|y| Some((y, chunk.biome_storage(y)?))) {
                let (words, palette) = (storage.packed_words(), storage.palette());
                if !budget.spend(packed_bytes(words, palette)) {
                    return Some(ColumnAnswer::TooLarge(stamp));
                }
                biomes.push(TerrainColumnBiomes {
                    y,
                    storage: packed(storage.bits_per_index(), words, palette),
                });
            }
        }
        let mut states: Vec<TerrainColumnState> = Vec::new();
        let mut state_bytes = 0;
        for &&runtime_id in ids.iter().skip(query.first_state as usize) {
            let identifier = self.names.identifier(runtime_id).map(str::to_owned);
            let canonical_state = self.names.canonical_state(runtime_id);
            state_bytes += [&identifier, &canonical_state]
                .map(|name| name.as_ref().map_or(0, String::len))
                .iter()
                .sum::<usize>();
            if !states.is_empty() && state_bytes > mod_api::MAX_TERRAIN_STATE_BYTES {
                break;
            }
            states.push(TerrainColumnState {
                runtime_id,
                identifier,
                canonical_state,
            });
        }
        let mut block_entity_count = 0;
        let mut block_entities = Vec::new();
        let mut block_entity_nbt = Vec::new();
        if let Some(chunk) = chunk.filter(|_| parts.contains(TerrainColumnParts::BLOCK_ENTITIES)) {
            let stored = chunk.block_entities();
            block_entity_count = stored.len() as u32;
            for (position, nbt) in stored.skip(query.first_block_entity as usize) {
                let nbt = nbt.bytes();
                if !block_entities.is_empty()
                    && block_entity_nbt.len() + nbt.len() > mod_api::MAX_TERRAIN_BLOCK_ENTITY_BYTES
                {
                    break;
                }
                block_entities.push(TerrainBlockEntity {
                    position: TerrainPosition {
                        x: position.x,
                        y: position.y,
                        z: position.z,
                    },
                    nbt_bytes: nbt.len() as u32,
                });
                block_entity_nbt.extend_from_slice(nbt);
            }
        }
        Some(ColumnAnswer::Column(Arc::new(TerrainColumn {
            stamp,
            x: query.x,
            z: query.z,
            complete: self.store.is_chunk_loaded(key),
            sections,
            state_count: ids.len() as u32,
            states,
            biomes,
            block_entity_count,
            block_entities,
            block_entity_nbt,
        })))
    }
}

/// Bytes an answer may still copy; the host checks its exact size afterwards.
struct Budget(usize);

impl Budget {
    /// Spends `bytes`, or returns false when they do not fit.
    fn spend(&mut self, bytes: usize) -> bool {
        let left = self.0.checked_sub(bytes);
        self.0 = left.unwrap_or(self.0);
        left.is_some()
    }
}

fn packed_bytes(words: &[u32], palette: &world::Palette) -> usize {
    size_of_val(words) + size_of_val(palette.values())
}

fn block_storage(storage: &PalettedStorage) -> TerrainPackedStorage {
    packed(
        storage.bits_per_index(),
        storage.packed_words(),
        storage.palette(),
    )
}

fn packed(bits: u8, words: &[u32], palette: &world::Palette) -> TerrainPackedStorage {
    TerrainPackedStorage {
        bits,
        words: words.to_vec(),
        palette: palette.values().to_vec(),
    }
}

impl<N: StateNames> mod_host::ColumnSource for Source<'_, N> {
    fn check(&mut self, request: &ColumnRequest, retained: Option<&ColumnAnswer>) -> ColumnCheck {
        let current = match (request, retained) {
            (ColumnRequest::List(_), Some(ColumnAnswer::List(listed))) => {
                (listed.content, listed.list.session, listed.list.dimension)
                    == (
                        self.store.content_revision(),
                        self.scope.session,
                        self.scope.dimension,
                    )
            }
            (ColumnRequest::Read(query), retained) => {
                let Some(stamp) = self.stamp(self.key(query.x, query.z)) else {
                    return ColumnCheck::Failed(TerrainReadError::Unavailable);
                };
                match retained {
                    Some(ColumnAnswer::Column(column)) => column.stamp == stamp,
                    Some(ColumnAnswer::TooLarge(checked)) => *checked == stamp,
                    _ => false,
                }
            }
            _ => false,
        };
        if current {
            ColumnCheck::Current
        } else {
            ColumnCheck::Stale
        }
    }

    fn sample(&mut self, request: &ColumnRequest) -> Result<ColumnAnswer, TerrainReadError> {
        match request {
            ColumnRequest::List(area) => Ok(ColumnAnswer::List(Arc::new(ListedColumns {
                content: self.store.content_revision(),
                list: self.list(area),
            }))),
            ColumnRequest::Read(query) => self.column(query).ok_or(TerrainReadError::Unavailable),
        }
    }
}

#[cfg(test)]
mod tests;
