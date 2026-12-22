use super::*;
use std::collections::{HashSet, VecDeque};

/// Builds populated columns with request-mode block authority.
fn populated_store(columns: i32) -> ChunkStore {
    let mut store = ChunkStore::new();
    for x in 0..columns {
        for y in 0..16 {
            let key = SubChunkKey::new(0, x, y, 0);
            store
                .update_block(key, BlockUpdate::new(0, 0, 0, 0, 1), 0)
                .unwrap();
            store.mark_sub_chunk_loaded(key).unwrap();
        }
    }
    store
}

/// Unchanged ticks share all indexes and the live store never owns the retained world.
#[test]
fn unchanged_ticks_share_indexes_without_retaining_a_history() {
    let store = populated_store(1000);
    let first = store.collision_snapshot();
    for _ in 0..10_000 {
        assert!(Arc::ptr_eq(&first, &store.collision_snapshot()));
    }
    let weak = Arc::downgrade(&first);
    drop(first);
    assert!(weak.upgrade().is_none());
}

/// Changing one column copies only its subchunk index, bounded by history length.
#[test]
fn changed_columns_share_untouched_indexes_under_history_churn() {
    let mut store = populated_store(64);
    let mut history = VecDeque::new();
    const HISTORY: usize = 32;
    for tick in 0..10_000 {
        let key = SubChunkKey::new(0, tick % 64, 0, 0);
        store
            .update_block(key, BlockUpdate::new(1, 0, 0, 0, 1 + (tick / 64) as u32), 0)
            .unwrap();
        if history.len() == HISTORY {
            history.pop_front();
        }
        history.push_back(store.collision_snapshot());
        if tick % 100 == 0 {
            let indexes: HashSet<_> = history
                .iter()
                .flat_map(|snapshot| snapshot.chunks.iter())
                .chain(store.chunks.iter())
                .map(|(_, chunk)| Arc::as_ptr(&chunk.sub_chunks))
                .collect();
            assert!(indexes.len() <= store.chunks.iter().count() + HISTORY);
        }
    }
    let oldest = Arc::downgrade(history.front().unwrap());
    history.pop_front();
    assert!(oldest.upgrade().is_none());
    let newest = Arc::downgrade(history.back().unwrap());
    drop(history);
    assert!(newest.upgrade().is_none());
}

/// Availability, mutation and eviction retire the cached generation atomically.
#[test]
fn snapshot_preserves_authority_and_palettes_across_replacements() {
    let mut store = populated_store(2);
    let key = SubChunkKey::new(0, 0, 0, 0);
    let old = store.collision_snapshot();
    let revision = old.collision_revision(key.chunk());
    store
        .update_block(key, BlockUpdate::new(0, 0, 0, 0, 2), 0)
        .unwrap();
    let changed = store.collision_snapshot();
    assert!(!Arc::ptr_eq(&old, &changed));
    assert_eq!(old.sub_chunk(key).unwrap().runtime_id(0, 0, 0, 0), Some(1));
    assert_eq!(
        changed.sub_chunk(key).unwrap().runtime_id(0, 0, 0, 0),
        Some(2)
    );
    assert_eq!(old.collision_revision(key.chunk()), revision);
    assert_ne!(changed.collision_revision(key.chunk()), revision);
    let untouched = ChunkKey::new(0, 1, 0);
    assert!(Arc::ptr_eq(
        &old.chunk(untouched).unwrap().sub_chunks,
        &changed.chunk(untouched).unwrap().sub_chunks,
    ));
    let air = SubChunkKey::new(0, 2, 0, 0);
    store.mark_sub_chunk_loaded(air).unwrap();
    let available = store.collision_snapshot();
    assert!(!changed.is_sub_chunk_loaded(air));
    assert!(available.is_sub_chunk_loaded(air));
    store.mark_chunk_loaded(air.chunk()).unwrap();
    let complete = store.collision_snapshot();
    assert!(!available.is_sub_chunk_loaded(SubChunkKey { y: 1, ..air }));
    assert!(complete.is_sub_chunk_loaded(SubChunkKey { y: 1, ..air }));
    store.evict_chunk(key.chunk());
    let evicted = store.collision_snapshot();
    assert!(old.is_sub_chunk_loaded(key));
    assert!(!evicted.is_sub_chunk_loaded(key));
}

/// Palette changes still invalidate the cache before authority is granted.
#[test]
fn unauthoritative_palette_changes_do_not_reuse_old_indexes() {
    let mut store = ChunkStore::new();
    let key = SubChunkKey::new(0, 0, 0, 0);
    let empty = store.collision_snapshot();
    store
        .update_block(key, BlockUpdate::new(0, 0, 0, 0, 1), 0)
        .unwrap();
    let populated = store.collision_snapshot();
    assert!(!Arc::ptr_eq(&empty, &populated));
    assert!(empty.sub_chunk(key).is_none());
    assert_eq!(
        populated.sub_chunk(key).unwrap().runtime_id(0, 0, 0, 0),
        Some(1)
    );
}

/// Everything a collision query can read about one column.
#[derive(Debug, PartialEq)]
struct ColumnFacts {
    known: bool,
    loaded: bool,
    loaded_sections: Vec<bool>,
    revision: Option<ChunkCollisionRevision>,
    sections: Option<Vec<(i32, *const SubChunk)>>,
    block_entities: Option<Vec<(BlockEntityKey, *const BlockEntityNbt)>>,
}

fn facts(store: &ChunkStore, columns: &[ChunkKey]) -> Vec<ColumnFacts> {
    columns
        .iter()
        .map(|&column| ColumnFacts {
            known: store.contains_column(column),
            loaded: store.is_chunk_loaded(column),
            loaded_sections: (-1..4)
                .map(|y| store.is_sub_chunk_loaded(SubChunkKey::from_chunk(column, y)))
                .collect(),
            revision: store.collision_revision(column),
            sections: store.chunk(column).map(|chunk| {
                chunk
                    .sub_chunks()
                    .map(|(y, section)| (y, Arc::as_ptr(&section)))
                    .collect()
            }),
            block_entities: store.chunk(column).map(|chunk| {
                chunk
                    .block_entities()
                    .map(|(key, nbt)| (key, Arc::as_ptr(&nbt)))
                    .collect()
            }),
        })
        .collect()
}

fn block_entity(tick: u32) -> BlockEntityNbt {
    let id = if tick.is_multiple_of(2) {
        b"Sign"
    } else {
        b"Bell"
    };
    let mut bytes = vec![10, 0, 8, 2];
    bytes.extend(b"id");
    bytes.push(4);
    bytes.extend(id);
    bytes.push(0);
    BlockEntityNbt::decode_prefix(&bytes).unwrap().0
}

/// Every retained snapshot answers exactly as the store did when it was captured, whatever
/// kind of change follows and whether or not that change reaches the column's own region.
#[test]
fn retained_snapshots_match_a_full_copy_through_every_kind_of_change() {
    let columns: Vec<_> = (-10..10)
        .flat_map(|x| (-10..10).map(move |z| ChunkKey::new(0, x, z)))
        .chain((0..4).map(|x| ChunkKey::new(1, x, 0)))
        .collect();
    let mut store = ChunkStore::new();
    let mut retained: Vec<(Arc<ChunkStore>, Vec<ColumnFacts>)> = Vec::new();
    for tick in 0..3_000_u32 {
        let random = tick.wrapping_mul(0x9e37_79b9).rotate_left(13) ^ tick;
        let column = columns[random as usize % columns.len()];
        let section = SubChunkKey::from_chunk(column, (random >> 12) as i32 % 3);
        let entity = BlockEntityKey::new(
            column.dimension,
            column.x * 16,
            section.y * 16,
            column.z * 16,
        );
        match (random >> 16) % 11 {
            0..=2 => {
                store
                    .update_block(section, BlockUpdate::new(1, 0, 0, 0, tick % 3), 0)
                    .unwrap();
            }
            3 => {
                store.mark_sub_chunk_loaded(section).unwrap();
            }
            4 => {
                store.mark_chunk_loaded(column).unwrap();
            }
            5 => {
                store.apply_all_air(section).unwrap();
            }
            6 => {
                store
                    .commit_block_entity_update(entity, block_entity(tick))
                    .unwrap();
            }
            7 => {
                store.remove_block_entity(entity).unwrap();
            }
            8 => {
                let replacement = DecodedLevelChunk::decode(
                    0,
                    1,
                    &[9, 1, 0, 1, 2 * (1 + (tick % 3) as u8)],
                    &crate::RawBlockIds { air: 0 },
                );
                store.commit_level_chunk(column, replacement).unwrap();
            }
            9 => {
                let biomes = DecodedBiomeColumn::decode(
                    0,
                    1,
                    &[1, 2 * (tick % 3) as u8],
                    &crate::RawBiomeIds { default_biome: 0 },
                );
                store.commit_biome_column(column, biomes);
            }
            _ => {
                store.evict_chunk(column);
            }
        }
        let snapshot = store.collision_snapshot();
        if retained
            .last()
            .is_none_or(|(last, _)| !Arc::ptr_eq(last, &snapshot))
        {
            let expected = facts(&store, &columns);
            assert_eq!(facts(&snapshot, &columns), expected);
            retained.push((snapshot, expected));
        }
        if retained.len() > 32 {
            let (oldest, expected) = retained.remove(0);
            assert_eq!(facts(&oldest, &columns), expected);
        }
    }
    for (snapshot, expected) in &retained {
        assert_eq!(&facts(snapshot, &columns), expected);
    }
}

/// A block change copies its own region of columns; distant columns stay physically shared.
#[test]
fn a_changed_column_leaves_distant_regions_shared() {
    let mut store = populated_store(64);
    let old = store.collision_snapshot();
    store
        .update_block(
            SubChunkKey::new(0, 0, 0, 0),
            BlockUpdate::new(1, 0, 0, 0, 2),
            0,
        )
        .unwrap();
    let new = store.collision_snapshot();
    let copied = (0..64)
        .map(|x| ChunkKey::new(0, x, 0))
        .filter(|&column| !std::ptr::eq(old.chunk(column).unwrap(), new.chunk(column).unwrap()))
        .count();
    assert_eq!(copied, 8);
}
