use std::sync::Arc;

use super::{ChunkStore, ColumnMap, ContentRevisions, Revised};
use crate::{
    BlockEntityKey, BlockEntityNbt, BlockUpdate, ChunkKey, DecodedBiomeColumn, NbtCompound,
    NbtValue, RawBiomeIds, SubChunkKey,
};

/// Encodes a sign at the origin through the public NBT decoder.
fn sign(text: &str) -> BlockEntityNbt {
    let mut root = NbtCompound::default();
    root.insert("id", NbtValue::String("Sign".into()));
    for key in ["x", "y", "z"] {
        root.insert(key, NbtValue::Int(0));
    }
    root.insert("Text", NbtValue::String(text.into()));
    BlockEntityNbt::decode_prefix(&root.encode_root().unwrap())
        .unwrap()
        .0
}

/// Whether `change` retired the store's content revision.
fn changes(store: &mut ChunkStore, change: impl FnOnce(&mut ChunkStore)) -> bool {
    let before = store.content_revision();
    change(store);
    store.content_revision() != before
}

#[test]
fn every_visible_change_retires_the_revision_and_no_op_commits_keep_it() {
    let mut store = ChunkStore::new();
    let key = SubChunkKey::new(0, 0, 0, 0);
    let entity = BlockEntityKey::new(0, 0, 0, 0);
    assert_ne!(
        store.content_revision(),
        ChunkStore::new().content_revision()
    );

    assert!(changes(&mut store, |store| {
        store.mark_sub_chunk_loaded(key).unwrap();
    }));
    assert!(!changes(&mut store, |store| {
        store.mark_sub_chunk_loaded(key).unwrap();
    }));
    assert!(changes(&mut store, |store| {
        store.mark_chunk_loaded(key.chunk()).unwrap();
    }));
    assert!(!changes(&mut store, |store| {
        store.mark_chunk_loaded(key.chunk()).unwrap();
    }));

    let place = BlockUpdate::new(1, 2, 3, 0, 7);
    assert!(changes(&mut store, |store| {
        store.update_block(key, place, 0).unwrap();
    }));
    assert!(!changes(&mut store, |store| {
        store.update_block(key, place, 0).unwrap();
    }));
    assert!(changes(&mut store, |store| {
        store
            .update_block(key, BlockUpdate::new(1, 2, 3, 0, 0), 0)
            .unwrap();
    }));

    assert!(changes(&mut store, |store| {
        store.commit_block_entity_update(entity, sign("a")).unwrap();
    }));
    assert!(!changes(&mut store, |store| {
        store.commit_block_entity_update(entity, sign("a")).unwrap();
    }));
    assert!(changes(&mut store, |store| {
        store.commit_block_entity_update(entity, sign("b")).unwrap();
    }));

    assert!(changes(&mut store, |store| {
        store.commit_biome_column(
            key.chunk(),
            DecodedBiomeColumn::decode(0, 1, &[1, 84], &RawBiomeIds { default_biome: 0 }),
        );
    }));
    assert!(changes(&mut store, |store| {
        store.evict_chunk(key.chunk());
    }));
    assert!(!changes(&mut store, |store| {
        store.evict_chunk(ChunkKey::new(0, 5, 5));
    }));
}

#[test]
fn snapshots_never_share_a_revision_with_their_source() {
    let mut store = ChunkStore::new();
    let key = SubChunkKey::new(0, 0, 0, 0);
    store
        .update_block(key, BlockUpdate::new(0, 0, 0, 0, 1), 0)
        .unwrap();
    let snapshot = store.collision_snapshot();
    assert_ne!(snapshot.content_revision(), store.content_revision());
    assert_eq!(
        snapshot.content_revision(),
        store.collision_snapshot().content_revision()
    );
    // A snapshot can hold older biomes, so its columns are other contents than its source's.
    let column = key.chunk();
    assert!(snapshot.column_revision(column).is_some());
    assert_ne!(
        snapshot.column_revision(column),
        store.column_revision(column)
    );
    assert_eq!(snapshot.column_revision(ChunkKey::new(0, 9, 9)), None);
}

#[test]
fn held_indexes_match_shared_identity_until_an_edit() {
    let mut store = ChunkStore::new();
    let key = SubChunkKey::new(0, 0, 0, 0);
    let entity = BlockEntityKey::new(0, 0, 0, 0);
    store
        .update_block(key, BlockUpdate::new(0, 0, 0, 0, 1), 0)
        .unwrap();
    store.commit_block_entity_update(entity, sign("a")).unwrap();
    let chunk = store.chunk(key.chunk()).unwrap();
    let sections = Arc::downgrade(&chunk.shared_sub_chunks());
    let entities = Arc::downgrade(&chunk.shared_block_entities());
    assert!(chunk.holds_sub_chunks(&sections));
    assert!(chunk.holds_block_entities(&entities));
    assert!(!chunk.holds_sub_chunks(&std::sync::Weak::new()));

    store
        .update_block(key, BlockUpdate::new(1, 0, 0, 0, 1), 0)
        .unwrap();
    let chunk = store.chunk(key.chunk()).unwrap();
    assert!(!chunk.holds_sub_chunks(&sections));
    assert!(chunk.holds_block_entities(&entities));

    store.commit_block_entity_update(entity, sign("b")).unwrap();
    let chunk = store.chunk(key.chunk()).unwrap();
    assert!(!chunk.holds_block_entities(&entities));
    // The reference-counted check agrees with the pointer check after each edit.
    assert!(
        !sections
            .upgrade()
            .is_some_and(|held| Arc::ptr_eq(&held, &chunk.shared_sub_chunks()))
    );
}

/// Whether `change` retired `column`'s revision while leaving every other column's alone.
fn changes_only(
    store: &mut ChunkStore,
    column: ChunkKey,
    change: impl FnOnce(&mut ChunkStore),
) -> bool {
    let other = ChunkKey::new(column.dimension, column.x + 1, column.z);
    let before = [column, other].map(|key| store.column_revision(key));
    change(store);
    assert_eq!(store.column_revision(other), before[1]);
    store.column_revision(column) != before[0]
}

#[test]
fn column_revisions_follow_blocks_biomes_entities_and_residency_of_that_column_only() {
    let mut store = ChunkStore::new();
    let key = SubChunkKey::new(0, 0, 0, 0);
    let column = key.chunk();
    let entity = BlockEntityKey::new(0, 0, 0, 0);
    assert_eq!(store.column_revision(column), None);
    store.mark_chunk_loaded(ChunkKey::new(0, 1, 0)).unwrap();
    assert!(store.column_revision(ChunkKey::new(0, 1, 0)).is_some());

    assert!(changes_only(&mut store, column, |store| {
        store.mark_sub_chunk_loaded(key).unwrap();
    }));
    assert!(changes_only(&mut store, column, |store| {
        store.mark_chunk_loaded(column).unwrap();
    }));
    assert!(changes_only(&mut store, column, |store| {
        store
            .update_block(key, BlockUpdate::new(1, 2, 3, 0, 7), 0)
            .unwrap();
    }));
    assert!(!changes_only(&mut store, column, |store| {
        store
            .update_block(key, BlockUpdate::new(1, 2, 3, 0, 7), 0)
            .unwrap();
    }));
    for text in ["a", "b"] {
        assert!(changes_only(&mut store, column, |store| {
            store
                .commit_block_entity_update(entity, sign(text))
                .unwrap();
        }));
    }
    assert!(changes_only(&mut store, column, |store| {
        store.commit_biome_column(
            column,
            DecodedBiomeColumn::decode(0, 1, &[1, 84], &RawBiomeIds { default_biome: 0 }),
        );
    }));

    let held = store.column_revision(column);
    store.evict_chunk(column);
    assert_eq!(store.column_revision(column), None);
    store.mark_chunk_loaded(column).unwrap();
    assert_ne!(store.column_revision(column), held);
}

#[test]
fn a_column_emptied_without_residency_has_no_revision() {
    let mut store = ChunkStore::new();
    let entity = BlockEntityKey::new(0, 0, 0, 0);
    store.commit_block_entity_update(entity, sign("a")).unwrap();
    assert!(store.column_revision(entity.chunk()).is_some());
    store.remove_block_entity(entity).unwrap();
    assert_eq!(store.column_revision(entity.chunk()), None);
}

/// Editing a column that is not stored neither retires revisions nor tracks it.
#[test]
fn edits_of_absent_columns_leave_revisions_alone() {
    let mut chunks = Revised::<ColumnMap<u8>>::default();
    let mut revisions = ContentRevisions::default();
    let key = ChunkKey::new(0, 0, 0);
    let before = revisions.store();
    assert_eq!(chunks.column_mut(&mut revisions, key), None);
    assert_eq!(chunks.remove_column(&mut revisions, key), None);
    assert_eq!((revisions.store(), revisions.column(key)), (before, before));

    chunks.insert_column(&mut revisions, key, 1);
    let inserted = revisions.column(key);
    assert_ne!(inserted, before);
    assert_eq!(chunks.remove_column(&mut revisions, key), Some(1));
    assert_ne!(revisions.column(key), inserted);
}
