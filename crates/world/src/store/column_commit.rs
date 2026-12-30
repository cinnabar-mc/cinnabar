//! Swapping a worker-decoded column into the store.

use std::{collections::BTreeSet, sync::Arc};

use super::{ApplyLevelChunk, ChunkStore, DecodedLevelChunk, helpers::*};
use crate::{Chunk, ChunkKey, DecodeError, SubChunkKey};

impl ChunkStore {
    /// Atomically swaps a fully worker-decoded column into the store.
    pub fn commit_level_chunk(
        &mut self,
        key: ChunkKey,
        decoded: DecodedLevelChunk,
    ) -> Result<ApplyLevelChunk, DecodeError> {
        let newly_loaded = !self.loaded_chunks.contains_key(&key);
        let old = self.chunks.get(&key);
        let DecodedLevelChunk {
            mut sub_chunks,
            biomes,
            block_entities,
            block_bytes_consumed,
            bytes_consumed,
            work: _,
        } = decoded;
        let skipped = block_entities.as_ref().map_or(0, |tail| tail.skipped());
        self.skipped_block_entities += skipped as u64;
        for (&y, replacement) in &mut sub_chunks {
            if let Some(previous) =
                old.and_then(|chunk| chunk.sub_chunks.get(&y))
                    .filter(|previous| {
                        Arc::ptr_eq(previous, replacement) || previous.blocks_match(replacement)
                    })
            {
                if !Arc::ptr_eq(previous, replacement) {
                    previous.retain_inline_identity_from(replacement);
                }
                *replacement = Arc::clone(previous);
            }
        }
        let old_biomes = old.and_then(|chunk| chunk.biomes.as_ref());
        let biomes = match biomes {
            Some(mut replacement) => {
                reuse_equal_biome_arcs(&mut replacement, old_biomes.map(Arc::as_ref));
                match old_biomes {
                    Some(previous) if previous.as_ref() == &replacement => {
                        Some(Arc::clone(previous))
                    }
                    _ => Some(Arc::new(replacement)),
                }
            }
            None => old_biomes.cloned(),
        };
        let same_entities = block_entities.as_ref().is_none_or(|incoming| {
            old.map_or(incoming.is_empty(), |chunk| {
                incoming.entities().eq(chunk
                    .block_entities
                    .iter()
                    .map(|(&key, nbt)| (key, nbt.as_ref())))
            })
        });
        if !newly_loaded
            && same_entities
            && match (biomes.as_ref(), old_biomes) {
                (Some(current), Some(previous)) => Arc::ptr_eq(current, previous),
                (None, None) => true,
                _ => false,
            }
            && old.map_or(sub_chunks.is_empty(), |chunk| {
                sub_chunks.len() == chunk.sub_chunks.len()
                    && sub_chunks.iter().all(|(y, section)| {
                        chunk
                            .sub_chunks
                            .get(y)
                            .is_some_and(|previous| Arc::ptr_eq(previous, section))
                    })
            })
        {
            return Ok(ApplyLevelChunk {
                block_changed: Vec::new(),
                changed: Vec::new(),
                dirty: Vec::new(),
                bytes_consumed,
                block_bytes_consumed,
            });
        }
        let (block_entities, block_entity_bytes, moving) = if same_entities {
            let entities = old
                .map(|chunk| Arc::clone(&chunk.block_entities))
                .unwrap_or_default();
            (
                entities,
                old.map_or(0, |chunk| chunk.block_entity_bytes),
                Vec::new(),
            )
        } else {
            let mut entities = block_entities.expect("replacement differs").into_entities();
            let moving = super::pistons::report(old, self.simulation_tick, &mut entities);
            if let Some(previous) = old {
                for (&entity_key, replacement) in &mut entities {
                    if let Some(previous) = previous
                        .block_entities
                        .get(&entity_key)
                        .filter(|previous| previous.as_ref() == replacement.as_ref())
                    {
                        *replacement = Arc::clone(previous);
                    }
                }
            }
            let bytes = entities.values().map(|entity| entity.bytes().len()).sum();
            (Arc::new(entities), bytes, moving)
        };

        let ys = old
            .into_iter()
            .flat_map(|chunk| chunk.sub_chunks.keys().copied())
            .chain(sub_chunks.keys().copied())
            .collect::<BTreeSet<_>>();
        let block_changed = ys
            .into_iter()
            .filter(|y| {
                let previous = old.and_then(|chunk| chunk.sub_chunks.get(y));
                let replacement = sub_chunks.get(y);
                match (previous, replacement) {
                    (Some(previous), Some(replacement)) => !Arc::ptr_eq(previous, replacement),
                    (None, None) => false,
                    _ => true,
                }
            })
            .collect::<BTreeSet<_>>();
        let biome_changed = changed_biome_ys(old_biomes.map(Arc::as_ref), biomes.as_deref());
        let collision_changed = !block_changed.is_empty();
        let revision = if newly_loaded || collision_changed {
            Some(self.collision_revision_allocator.allocate()?)
        } else if same_entities {
            None
        } else {
            self.reserve_actor_replacement(
                key,
                None,
                block_entities.iter().map(|(&key, nbt)| (key, nbt.as_ref())),
            )?
        };
        let changed = &block_changed | &biome_changed;
        let dirty = column_mesh_dependents(key, &changed, &biome_changed);
        let sources = |ys: BTreeSet<i32>| {
            ys.into_iter()
                .map(|y| SubChunkKey::from_chunk(key, y))
                .collect()
        };

        let column = (!sub_chunks.is_empty() || biomes.is_some() || !block_entities.is_empty())
            .then(|| Chunk {
                sub_chunks: if collision_changed {
                    Arc::new(sub_chunks)
                } else {
                    old.map_or_else(
                        || Arc::new(sub_chunks),
                        |chunk| Arc::clone(&chunk.sub_chunks),
                    )
                },
                biomes,
                block_entity_bytes,
                block_entities,
            });
        match column {
            Some(column) => self.chunks.insert_column(&mut self.content, key, column),
            None => {
                self.chunks.remove_column(&mut self.content, key);
            }
        }
        if newly_loaded {
            self.loaded_chunks.insert_column(&mut self.content, key, ());
            self.authoritative_sub_chunks
                .remove_column(&mut self.content, key);
        }
        self.apply_reserved_revision(key, revision);
        self.moving_pistons.extend(moving);
        self.forget_removed_lids();
        Ok(ApplyLevelChunk {
            block_changed: sources(block_changed),
            changed: sources(changed),
            dirty,
            bytes_consumed,
            block_bytes_consumed,
        })
    }
}
