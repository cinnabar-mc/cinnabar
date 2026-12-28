use std::sync::Arc;

use world::{
    BlockEntityError, BlockEntityKey, ChunkKey, ChunkStore, DecodedBlockEntities,
    DecodedLevelChunk, DecodedSubChunk, DimensionSlots, MAX_BLOCK_ENTITY_BYTES_PER_CHUNK,
    MAX_BLOCK_ENTITY_NBT_BYTES, MAX_NBT_COLLECTION_LENGTH, MAX_NBT_DEPTH, MAX_NBT_STRING_BYTES,
    MAX_NBT_TAGS, RawBiomeIds, RawBlockIds, SubChunkKey,
};

const IDS: RawBlockIds = RawBlockIds { air: 0 };
const BIOMES: RawBiomeIds = RawBiomeIds { default_biome: 0 };
const OVERWORLD_Y: std::ops::Range<i32> = -64..320;

fn var_u32(mut value: u32, out: &mut Vec<u8>) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn zigzag_i32(value: i32, out: &mut Vec<u8>) {
    var_u32(((value << 1) ^ (value >> 31)) as u32, out);
}

fn string(value: &str, out: &mut Vec<u8>) {
    var_u32(value.len() as u32, out);
    out.extend_from_slice(value.as_bytes());
}

fn block_entity(id: &str, position: [i32; 3]) -> Vec<u8> {
    let mut out = vec![10, 0];
    out.push(8);
    string("id", &mut out);
    string(id, &mut out);
    for (name, value) in [("x", position[0]), ("y", position[1]), ("z", position[2])] {
        out.push(3);
        string(name, &mut out);
        zigzag_i32(value, &mut out);
    }
    out.push(0);
    out
}

fn large_positionless_block_entity() -> Vec<u8> {
    let mut out = vec![10, 0];
    for _ in 0..63 {
        out.push(7);
        string("b", &mut out);
        zigzag_i32(16_384, &mut out);
        out.resize(out.len() + 16_384, 0);
    }
    out.push(0);
    out
}

fn large_block_entity(position: [i32; 3]) -> Vec<u8> {
    let mut out = block_entity("Big", position);
    assert_eq!(out.pop(), Some(0));
    for _ in 0..63 {
        out.push(7);
        string("b", &mut out);
        zigzag_i32(16_384, &mut out);
        out.resize(out.len() + 16_384, 0);
    }
    out.push(0);
    out
}

fn uniform_sub_chunk(y: i8, runtime_id: u32) -> Vec<u8> {
    let mut bytes = vec![9, 1, y as u8, 1];
    zigzag_i32(runtime_id as i32, &mut bytes);
    bytes
}

fn uniform_biome(id: u32) -> Vec<u8> {
    let mut bytes = vec![1];
    zigzag_i32(id as i32, &mut bytes);
    bytes
}

#[test]
fn byte_array_does_not_swallow_the_following_block_entity_root() {
    let len = world::MAX_NBT_COLLECTION_LENGTH + 1;
    let mut unknown = vec![10, 0, 7];
    string("Bytes", &mut unknown);
    zigzag_i32(len as i32, &mut unknown);
    unknown.resize(unknown.len() + len, 0xaa);
    unknown.push(0);
    let key = BlockEntityKey::new(0, 1, 64, 1);
    let entity = block_entity("Chest", key.position());
    let tail = [&unknown[..], &entity].concat();
    let sub_chunk = SubChunkKey::new(0, 0, 4, 0);
    let decoded = DecodedBlockEntities::decode_sub_chunk_tail(sub_chunk, &tail);
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded.get(key).unwrap().bytes(), entity);
    let chunk_tail = [&[0][..], &tail].concat();
    let decoded = DecodedBlockEntities::decode_level_chunk_tail(
        ChunkKey::new(0, 0, 0),
        OVERWORLD_Y,
        &chunk_tail,
    );
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded.get(key).unwrap().bytes(), entity);
}

#[test]
fn chunk_tail_keeps_in_scope_entities_after_the_border_block_list() {
    let chunk = ChunkKey::new(0, -2, 3);
    let first_key = BlockEntityKey::new(0, -31, 64, 49);
    let second_key = BlockEntityKey::new(0, -18, -1, 63);
    let first = block_entity("Chest", first_key.position());
    let second = block_entity("Sign", second_key.position());
    for border in [&[0][..], &[2, 0xaa, 0xbb]] {
        let tail = [border, &first, &second].concat();
        let decoded = DecodedBlockEntities::decode_level_chunk_tail(chunk, OVERWORLD_Y, &tail);
        assert_eq!(decoded.bytes_consumed(), tail.len());
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded.get(first_key).unwrap().id(), Some("Chest"));
        assert_eq!(decoded.get(second_key).unwrap().id(), Some("Sign"));
    }
}

#[test]
fn chunk_tail_skips_bad_entities_individually_and_first_duplicate_wins() {
    let chunk = ChunkKey::new(0, -2, 3);
    let key = BlockEntityKey::new(0, -31, 64, 49);
    let kept = block_entity("Chest", key.position());
    let mut duplicate_id = vec![10, 0];
    for id in ["Chest", "Barrel"] {
        duplicate_id.push(8);
        string("id", &mut duplicate_id);
        string(id, &mut duplicate_id);
    }
    duplicate_id.push(0);
    let skipped = [
        vec![3],                                // Non-compound root: one byte.
        vec![10, 0, 8, 2, b'i', b'd', 0, 0],    // No position.
        block_entity("Chest", [-17, 64, 64]),   // Outside the chunk.
        block_entity("Chest", [-31, 320, 49]),  // Above the dimension.
        duplicate_id,                           // Semantic NBT error.
        block_entity("Barrel", key.position()), // Duplicate position.
    ];
    let mut tail = vec![0];
    tail.extend_from_slice(&kept);
    for entity in &skipped {
        tail.extend_from_slice(entity);
    }
    let decoded = DecodedBlockEntities::decode_level_chunk_tail(chunk, OVERWORLD_Y, &tail);
    assert_eq!(decoded.bytes_consumed(), tail.len());
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded.get(key).unwrap().id(), Some("Chest"));
}

/// An unknown tag leaves the stream after its header and a negative array length after the length,
/// so the next root still reads; a short read has used up the rest of the tail.
#[test]
fn malformed_compound_does_not_hide_the_entities_after_it() {
    let chunk = ChunkKey::new(0, 0, 0);
    let key = BlockEntityKey::new(0, 1, 64, 1);
    let entity = block_entity("Chest", key.position());
    for malformed in [&[0, 10, 0, 99, 1, b'a'][..], &[0, 10, 0, 7, 1, b'a', 1]] {
        let tail = [malformed, &entity].concat();
        let decoded = DecodedBlockEntities::decode_level_chunk_tail(chunk, OVERWORLD_Y, &tail);
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded.skipped(), 1);
        assert!(decoded.get(key).is_some());
        assert_eq!(decoded.bytes_consumed(), tail.len());
    }

    let truncated = [10, 0, 8, 2, b'i', b'd', 0xff, 0xff, 0x03];
    let tail = [&[0][..], &truncated, &entity].concat();
    let decoded = DecodedBlockEntities::decode_level_chunk_tail(chunk, OVERWORLD_Y, &tail);
    assert!(decoded.is_empty());
    assert_eq!(decoded.skipped(), 1);
    assert_eq!(decoded.bytes_consumed(), tail.len());

    let tail = [&[0][..], &entity, &[10]].concat();
    let decoded = DecodedBlockEntities::decode_level_chunk_tail(chunk, OVERWORLD_Y, &tail);
    assert_eq!(decoded.len(), 1);
}

/// Reading on inside a malformed record can meet a nested compound that has a position but names
/// no actor. The real block entity after it must still get that position.
#[test]
fn a_record_without_an_id_gives_its_position_to_one_that_has_an_id() {
    let chunk = ChunkKey::new(0, 0, 0);
    let key = BlockEntityKey::new(0, 1, 64, 1);
    let mut nested = vec![10, 1, b'n'];
    for (name, value) in [("x", 1), ("y", 64), ("z", 1)] {
        nested.push(3);
        string(name, &mut nested);
        zigzag_i32(value, &mut nested);
    }
    nested.push(0);
    // The array's negative length ends the outer record right before the nested compound.
    let malformed = [&[10, 0, 7, 1, b'a', 1][..], &nested, &[0]].concat();
    let entity = block_entity("Chest", key.position());
    for tail in [
        [&[0][..], &malformed, &entity].concat(),
        [&[0][..], &entity, &nested].concat(),
    ] {
        let decoded = DecodedBlockEntities::decode_level_chunk_tail(chunk, OVERWORLD_Y, &tail);
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded.get(key).unwrap().bytes(), entity);
    }
}

/// Well-formed roots, each past one retention limit of [`world::BlockEntityNbt`].
fn over_limit_roots() -> Vec<(&'static str, Vec<u8>)> {
    let named = |tag: u8, out: &mut Vec<u8>| {
        out.push(tag);
        string("v", out);
    };
    let mut bytes = vec![10, 0];
    named(7, &mut bytes);
    zigzag_i32(MAX_BLOCK_ENTITY_NBT_BYTES as i32, &mut bytes);
    bytes.resize(bytes.len() + MAX_BLOCK_ENTITY_NBT_BYTES, 10);
    bytes.push(0);

    let mut text = vec![10, 0];
    named(8, &mut text);
    string(&"\n".repeat(MAX_NBT_STRING_BYTES + 1), &mut text);
    text.push(0);

    let mut depth = vec![10, 0];
    for _ in 0..=MAX_NBT_DEPTH {
        named(10, &mut depth);
    }
    depth.extend(std::iter::repeat_n(0, MAX_NBT_DEPTH + 2));

    let mut tags = vec![10, 0];
    for _ in 0..=MAX_NBT_TAGS {
        named(1, &mut tags);
        tags.push(10);
    }
    tags.push(0);

    let mut nested_list = vec![10, 0];
    named(9, &mut nested_list);
    nested_list.push(9);
    zigzag_i32((MAX_NBT_COLLECTION_LENGTH + 1) as i32, &mut nested_list);
    for _ in 0..=MAX_NBT_COLLECTION_LENGTH {
        nested_list.push(3);
        zigzag_i32(2, &mut nested_list);
        zigzag_i32(-70_000, &mut nested_list);
        zigzag_i32(5, &mut nested_list);
    }
    nested_list.push(0);

    let mut longs = vec![10, 0];
    named(12, &mut longs);
    zigzag_i32((MAX_NBT_COLLECTION_LENGTH + 1) as i32, &mut longs);
    longs.resize(longs.len() + MAX_NBT_COLLECTION_LENGTH + 1, 10);
    longs.push(0);

    vec![
        ("bytes", bytes),
        ("string", text),
        ("depth", depth),
        ("tags", tags),
        ("list", nested_list),
        ("long array", longs),
    ]
}

/// One root past a retention limit costs only itself, in either packet's tail.
#[test]
fn over_limit_roots_do_not_hide_the_entities_after_them() {
    let chunk = ChunkKey::new(0, 0, 0);
    let sub_chunk = SubChunkKey::from_chunk(chunk, 4);
    let key = BlockEntityKey::new(0, 1, 64, 1);
    let entity = block_entity("Chest", key.position());
    for (limit, root) in over_limit_roots() {
        let tail = [&root[..], &entity].concat();
        let decoded = DecodedBlockEntities::decode_sub_chunk_tail(sub_chunk, &tail);
        assert_eq!(decoded.len(), 1, "sub-chunk tail after the {limit} limit");
        assert_eq!(decoded.skipped(), 1);
        assert_eq!(decoded.get(key).unwrap().bytes(), entity);
        let decoded = DecodedBlockEntities::decode_level_chunk_tail(
            chunk,
            OVERWORLD_Y,
            &[&[0][..], &tail].concat(),
        );
        assert_eq!(decoded.len(), 1, "column tail after the {limit} limit");
        assert_eq!(decoded.get(key).unwrap().bytes(), entity);
    }
}

/// Nesting a hostile tail far past the limit must not exhaust the decoding thread's stack.
#[test]
fn extreme_nesting_is_stepped_over_without_recursion() {
    const LEVELS: usize = 1_000_000;
    let mut root = vec![10, 0, 9, 0];
    for _ in 0..LEVELS {
        root.push(9);
        zigzag_i32(1, &mut root);
    }
    root.push(1);
    zigzag_i32(0, &mut root);
    root.push(0);
    let key = BlockEntityKey::new(0, 1, 64, 1);
    let entity = block_entity("Chest", key.position());
    let decoded = DecodedBlockEntities::decode_sub_chunk_tail(
        SubChunkKey::new(0, 0, 4, 0),
        &[&root[..], &entity].concat(),
    );
    assert_eq!(decoded.len(), 1);
    assert!(decoded.get(key).is_some());
}

/// Four full sub-chunks of block entities already pass 16,384 records.
#[test]
fn a_column_keeps_a_block_entity_for_every_cell_it_is_sent() {
    let chunk = ChunkKey::new(0, 0, 0);
    let count = 4 * 4_096 + 1;
    let mut tail = vec![0];
    for index in 0..count {
        tail.extend(block_entity(
            "",
            [index & 15, index >> 8, (index >> 4) & 15],
        ));
    }
    let decoded = DecodedBlockEntities::decode_level_chunk_tail(chunk, OVERWORLD_Y, &tail);
    assert_eq!(decoded.len(), count as usize);
    let mut store = ChunkStore::new();
    store.commit_chunk_block_entities(chunk, decoded).unwrap();

    let key = SubChunkKey::from_chunk(chunk, 5);
    let added = BlockEntityKey::new(0, 3, 80, 3);
    let mut payload = uniform_sub_chunk(5, 9);
    payload.extend(block_entity("Chest", added.position()));
    let decoded = DecodedSubChunk::decode(key, &payload, &IDS);
    assert_eq!(store.commit_decoded_sub_chunk(key, decoded), Ok(Some(key)));
    assert!(store.block_entity(added).is_some());
}

#[test]
fn sub_chunk_entry_ignores_its_y_byte_and_a_truncated_entity_tail() {
    let key = SubChunkKey::new(0, 0, -4, 0);
    let mut payload = uniform_sub_chunk(-3, 9);
    payload.push(10);
    let decoded = DecodedSubChunk::decode(key, &payload, &IDS);
    assert_eq!(decoded.sub_chunk().y_index(), Some(-3));
    let mut store = ChunkStore::new();
    assert_eq!(store.commit_decoded_sub_chunk(key, decoded), Ok(Some(key)));
    assert_eq!(
        store.sub_chunk(key).unwrap().runtime_id(0, 0, 0, 0),
        Some(9)
    );
}

fn decode_inline(chunk: ChunkKey, payload: &[u8]) -> DecodedLevelChunk {
    let slots = DimensionSlots {
        base_sub_chunk_y: -4,
        count: 1,
    };
    DecodedLevelChunk::decode_inline(chunk, slots, 1, payload, &IDS, &BIOMES)
}

#[test]
fn inline_level_chunk_replaces_the_entity_map_even_when_its_tail_is_malformed() {
    let chunk = ChunkKey::new(0, 1, 2);
    let sub_chunk = SubChunkKey::from_chunk(chunk, -4);
    let old_key = BlockEntityKey::new(0, 17, -63, 33);
    let new_key = BlockEntityKey::new(0, 18, -62, 34);
    let mut store = ChunkStore::new();
    let old = DecodedBlockEntities::decode_live(old_key, &block_entity("Old", old_key.position()))
        .unwrap();
    store.commit_block_entity_update(old_key, old).unwrap();
    store
        .apply_sub_chunk(sub_chunk, &uniform_sub_chunk(-4, 7), &IDS)
        .unwrap();

    let mut malformed = uniform_sub_chunk(-4, 9);
    malformed.extend(uniform_biome(5));
    malformed.push(0);
    malformed.extend_from_slice(&[10, 0, 8, 2, b'i']);
    let decoded = decode_inline(chunk, &malformed);
    assert_eq!(decoded.bytes_consumed(), malformed.len());
    store.commit_level_chunk(chunk, decoded).unwrap();
    assert_eq!(
        store.sub_chunk(sub_chunk).unwrap().runtime_id(0, 0, 0, 0),
        Some(9)
    );
    assert_eq!(store.biome_id(sub_chunk, 0, 0, 0), Some(5));
    assert!(store.block_entity(old_key).is_none());

    let mut valid = uniform_sub_chunk(-4, 9);
    valid.extend(uniform_biome(6));
    valid.push(0);
    valid.extend(block_entity("New", new_key.position()));
    let decoded = decode_inline(chunk, &valid);
    assert_eq!(decoded.bytes_consumed(), valid.len());
    store.commit_level_chunk(chunk, decoded).unwrap();
    assert_eq!(store.biome_id(sub_chunk, 0, 0, 0), Some(6));
    assert_eq!(store.block_entity(new_key).unwrap().id(), Some("New"));
}

#[test]
fn sub_chunk_payload_replaces_only_its_sparse_entity_slice_atomically() {
    let key = SubChunkKey::new(0, 4, -4, -7);
    let here = BlockEntityKey::new(0, 65, -63, -111);
    let other = BlockEntityKey::new(0, 66, -47, -110);
    let mut store = ChunkStore::new();
    let other_nbt =
        DecodedBlockEntities::decode_live(other, &block_entity("Other", other.position())).unwrap();
    store.commit_block_entity_update(other, other_nbt).unwrap();

    let mut first_payload = uniform_sub_chunk(-4, 20);
    first_payload.extend(block_entity("Chest", here.position()));
    let first = DecodedSubChunk::decode(key, &first_payload, &IDS);
    store.commit_decoded_sub_chunk(key, first).unwrap();
    let before_block = store.sub_chunk(key).unwrap();
    assert!(store.block_entity(here).is_some());

    // Entities outside the 16^3 slice are skipped; a truncated root ends the tail.
    let mut replacement = uniform_sub_chunk(-4, 21);
    replacement.extend(block_entity("Other", [66, -63, -110]));
    replacement.extend(block_entity("Stray", other.position()));
    replacement.extend_from_slice(&[10, 0, 8]);
    let decoded = DecodedSubChunk::decode(key, &replacement, &IDS);
    store.commit_decoded_sub_chunk(key, decoded).unwrap();
    assert!(!Arc::ptr_eq(&before_block, &store.sub_chunk(key).unwrap()));
    assert!(store.block_entity(here).is_none());
    assert_eq!(
        store
            .block_entity(BlockEntityKey::new(0, 66, -63, -110))
            .unwrap()
            .id(),
        Some("Other")
    );
    assert_eq!(store.block_entity(other).unwrap().id(), Some("Other"));

    let mut restored = uniform_sub_chunk(-4, 23);
    restored.extend(block_entity("Chest", here.position()));
    store
        .commit_decoded_sub_chunk(key, DecodedSubChunk::decode(key, &restored, &IDS))
        .unwrap();
    assert!(store.block_entity(here).is_some());
    assert_eq!(store.apply_all_air(key).unwrap(), Some(key));
    assert!(store.block_entity(here).is_none());
    assert_eq!(store.block_entity(other).unwrap().id(), Some("Other"));
}

#[test]
fn live_update_uses_packet_position_and_rejects_conflicting_embedded_position() {
    let key = BlockEntityKey::new(2, -1, 70, 31);
    let mut store = ChunkStore::new();
    let decoded =
        DecodedBlockEntities::decode_live(key, &block_entity("Sign", key.position())).unwrap();
    assert!(store.commit_block_entity_update(key, decoded).unwrap());
    let before = store.block_entity(key).unwrap();

    let equal =
        DecodedBlockEntities::decode_live(key, &block_entity("Sign", key.position())).unwrap();
    assert!(!store.commit_block_entity_update(key, equal).unwrap());
    assert!(Arc::ptr_eq(&before, &store.block_entity(key).unwrap()));

    let conflict = block_entity("Sign", [-1, 71, 31]);
    assert!(matches!(
        DecodedBlockEntities::decode_live(key, &conflict),
        Err(BlockEntityError::PositionMismatch { .. })
    ));
    assert!(Arc::ptr_eq(&before, &store.block_entity(key).unwrap()));
}

#[test]
fn entity_only_columns_are_sparse_and_evict_with_the_chunk() {
    let chunk = ChunkKey::new(1, -4, 8);
    let key = BlockEntityKey::new(1, -64, 90, 128);
    let mut store = ChunkStore::new();
    let decoded =
        DecodedBlockEntities::decode_live(key, &block_entity("Note", key.position())).unwrap();
    store.commit_block_entity_update(key, decoded).unwrap();

    assert!(store.chunk(chunk).is_some());
    assert!(store.sub_chunk(SubChunkKey::from_chunk(chunk, 5)).is_none());
    assert!(store.block_entity(key).is_some());
    assert!(store.evict_chunk(chunk).is_empty());
    assert!(store.chunk(chunk).is_none());
    assert!(store.block_entity(key).is_none());
}

#[test]
fn live_updates_enforce_the_cumulative_column_byte_limit() {
    let encoded = large_positionless_block_entity();
    assert!(encoded.len() < MAX_BLOCK_ENTITY_BYTES_PER_CHUNK);
    let mut store = ChunkStore::new();
    let mut committed = 0_usize;
    loop {
        let key = BlockEntityKey::new(0, 0, committed as i32, 0);
        let decoded = DecodedBlockEntities::decode_live(key, &encoded).unwrap();
        match store.commit_block_entity_update(key, decoded) {
            Ok(true) => committed += 1,
            Err(BlockEntityError::ChunkEntityBytesTooLarge { len, max }) => {
                assert!(len > max);
                assert_eq!(max, MAX_BLOCK_ENTITY_BYTES_PER_CHUNK);
                break;
            }
            result => panic!("unexpected bounded live-update result: {result:?}"),
        }
    }
    assert!(committed > 1);
}

/// Block entities past the column's byte limit are dropped on their own; the sub-chunk's blocks
/// and the entities that still fit commit.
#[test]
fn sub_chunk_terrain_commits_when_its_block_entities_pass_the_column_byte_limit() {
    let mut store = ChunkStore::new();
    for sub_y in [-4, -3] {
        let key = SubChunkKey::new(0, 0, sub_y, 0);
        let mut payload = uniform_sub_chunk(sub_y as i8, 7);
        for local_x in 0..4 {
            payload.extend(large_block_entity([local_x, sub_y * 16, 0]));
        }
        store
            .commit_decoded_sub_chunk(key, DecodedSubChunk::decode(key, &payload, &IDS))
            .unwrap();
    }

    let key = SubChunkKey::new(0, 0, -2, 0);
    let dropped = BlockEntityKey::new(0, 0, -32, 0);
    let kept = BlockEntityKey::new(0, 1, -32, 0);
    let mut payload = uniform_sub_chunk(-2, 9);
    payload.extend(large_block_entity(dropped.position()));
    payload.extend(block_entity("Chest", kept.position()));
    let decoded = DecodedSubChunk::decode(key, &payload, &IDS);
    assert_eq!(store.commit_decoded_sub_chunk(key, decoded), Ok(Some(key)));
    assert_eq!(
        store.sub_chunk(key).unwrap().runtime_id(0, 0, 0, 0),
        Some(9)
    );
    assert!(store.block_entity(dropped).is_none());
    assert!(store.block_entity(kept).is_some());
    assert_eq!(store.skipped_block_entities(), 1);
    let retained: usize = store
        .chunk(key.chunk())
        .unwrap()
        .block_entities()
        .map(|(_, nbt)| nbt.bytes().len())
        .sum();
    assert!(retained <= MAX_BLOCK_ENTITY_BYTES_PER_CHUNK);

    // Replacing a full sub-chunk frees its share first, so the same payload then fits whole.
    let freed = SubChunkKey::new(0, 0, -3, 0);
    store.apply_all_air(freed).unwrap();
    store
        .commit_decoded_sub_chunk(key, DecodedSubChunk::decode(key, &payload, &IDS))
        .unwrap();
    assert!(store.block_entity(dropped).is_some());
    assert!(store.block_entity(kept).is_some());
    assert_eq!(store.skipped_block_entities(), 1);
}

/// A block entity whose encoded root takes exactly `bytes`.
fn sized_block_entity(position: [i32; 3], bytes: usize) -> Vec<u8> {
    let mut out = block_entity("Big", position);
    assert_eq!(out.pop(), Some(0));
    out.push(7);
    string("b", &mut out);
    let length = bytes - out.len() - 4;
    zigzag_i32(length as i32, &mut out);
    out.resize(bytes, 0);
    out
}

/// Records the column has no room for must not use up the budget of the ones that would fit.
#[test]
fn records_that_do_not_fit_leave_their_room_to_later_ones() {
    let mut store = ChunkStore::new();
    for sub_y in [-4, -3] {
        let key = SubChunkKey::new(0, 0, sub_y, 0);
        let mut payload = uniform_sub_chunk(sub_y as i8, 7);
        for local_x in 0..4 {
            payload.extend(large_block_entity([local_x, sub_y * 16, 0]));
        }
        store
            .commit_decoded_sub_chunk(key, DecodedSubChunk::decode(key, &payload, &IDS))
            .unwrap();
    }

    let key = SubChunkKey::new(0, 0, -2, 0);
    let chest = BlockEntityKey::new(0, 15, -32, 15);
    let bytes = MAX_BLOCK_ENTITY_NBT_BYTES - 1;
    let mut payload = uniform_sub_chunk(-2, 9);
    for local_x in 0..8 {
        payload.extend(sized_block_entity([local_x, -32, 0], bytes));
    }
    let small = block_entity("Chest", chest.position());
    assert!(8 * bytes + small.len() > MAX_BLOCK_ENTITY_BYTES_PER_CHUNK);
    payload.extend(small);
    let decoded = DecodedSubChunk::decode(key, &payload, &IDS);
    assert_eq!(store.commit_decoded_sub_chunk(key, decoded), Ok(Some(key)));
    assert!(store.block_entity(chest).is_some());
    assert_eq!(
        store.chunk(key.chunk()).unwrap().block_entities().count(),
        9
    );
    assert_eq!(store.skipped_block_entities(), 8);
}

/// A record the column has no room for leaves its position to a later one that fits, in either
/// packet's tail.
#[test]
fn a_record_that_does_not_fit_leaves_its_position_to_a_later_one() {
    let chunk = ChunkKey::new(0, 0, 0);
    let key = SubChunkKey::from_chunk(chunk, 0);
    let contested = BlockEntityKey::new(0, 15, 0, 0);
    let small = block_entity("Chest", contested.position());
    let mut tail = Vec::new();
    for x in 0..8 {
        tail.extend(large_block_entity([x, 0, 0]));
    }
    tail.extend(large_block_entity(contested.position()));
    tail.extend(&small);
    tail.extend(block_entity("Barrel", contested.position()));

    let mut payload = uniform_sub_chunk(0, 7);
    payload.extend(&tail);
    let mut by_sub_chunk = ChunkStore::new();
    by_sub_chunk
        .commit_decoded_sub_chunk(key, DecodedSubChunk::decode(key, &payload, &IDS))
        .unwrap();

    let tail = [&[0][..], &tail].concat();
    let decoded = DecodedBlockEntities::decode_level_chunk_tail(chunk, OVERWORLD_Y, &tail);
    let mut by_column = ChunkStore::new();
    by_column
        .commit_chunk_block_entities(chunk, decoded)
        .unwrap();

    for store in [by_sub_chunk, by_column] {
        assert_eq!(store.block_entity(contested).unwrap().bytes(), small);
        assert_eq!(store.chunk(chunk).unwrap().block_entities().count(), 9);
        assert_eq!(store.skipped_block_entities(), 1);
    }
}

/// Records take the column's room in arrival order, so one that fitted when it arrived keeps its
/// place whatever position a later one names.
#[test]
fn a_later_record_does_not_take_the_room_of_a_retry_that_fitted() {
    let chunk = ChunkKey::new(0, 0, 0);
    let key = SubChunkKey::from_chunk(chunk, 0);
    let retried = BlockEntityKey::new(0, 15, 0, 0);
    let late = BlockEntityKey::new(0, 0, 0, 0);
    let mut tail = Vec::new();
    let full = MAX_BLOCK_ENTITY_NBT_BYTES - 16;
    for x in 1..9 {
        tail.extend(sized_block_entity([x, 0, 0], full));
    }
    // 128 bytes are left: too few for the first record of the position, enough for its retry.
    tail.extend(sized_block_entity(retried.position(), 20_000));
    let retry = block_entity(&"r".repeat(28), retried.position());
    let last = block_entity(&"l".repeat(76), late.position());
    assert_eq!((retry.len(), last.len()), (48, 96));
    tail.extend(&retry);
    tail.extend(last);

    let mut payload = uniform_sub_chunk(0, 7);
    payload.extend(&tail);
    let mut by_sub_chunk = ChunkStore::new();
    by_sub_chunk
        .commit_decoded_sub_chunk(key, DecodedSubChunk::decode(key, &payload, &IDS))
        .unwrap();
    let tail = [&[0][..], &tail].concat();
    let decoded = DecodedBlockEntities::decode_level_chunk_tail(chunk, OVERWORLD_Y, &tail);
    let mut by_column = ChunkStore::new();
    by_column
        .commit_chunk_block_entities(chunk, decoded)
        .unwrap();

    for store in [by_sub_chunk, by_column] {
        assert_eq!(store.block_entity(retried).unwrap().bytes(), retry);
        assert!(store.block_entity(late).is_none());
        assert_eq!(store.skipped_block_entities(), 2);
    }
}

/// Tiny repeats of one position cost far more memory decoded than sent, so they must not be held
/// until the sub-chunk commits.
#[test]
fn repeated_records_of_a_position_are_not_retained() {
    let key = SubChunkKey::new(0, 0, 0, 0);
    let record = block_entity("Chest", [1, 2, 3]);
    let mut without_id = block_entity("", [1, 2, 3]);
    without_id.drain(2..7);
    let decode = |tail: &[u8]| DecodedBlockEntities::decode_sub_chunk_tail(key, tail);
    assert_eq!(
        decode(&without_id)
            .get(BlockEntityKey::new(0, 1, 2, 3))
            .unwrap()
            .id(),
        None
    );

    let repeats = [
        without_id.repeat(1_000),
        record.repeat(1_000),
        without_id.repeat(1_000),
    ]
    .concat();
    let mut once = record.clone();
    once.resize(repeats.len(), 0); // bytes between roots, which decode to nothing
    assert!(decode(&repeats) == decode(&once), "repeats stay in memory");
}

/// The room a sub-chunk's records get is known only when it commits. Of the records that share a
/// position, the first to fit then must still be there.
#[test]
fn the_first_record_of_a_position_that_fits_at_commit_is_kept() {
    let key = SubChunkKey::new(0, 0, 0, 0);
    let contested = BlockEntityKey::new(0, 1, 2, 3);
    let records = [1_000, 2_000, 500, 600, 500, 100]
        .map(|bytes| sized_block_entity(contested.position(), bytes));
    for (room, kept) in [(4_096, 0), (800, 2), (200, 5)] {
        let neighbour = SubChunkKey::new(0, 0, 1, 0);
        let mut store = ChunkStore::new();
        let mut payload = uniform_sub_chunk(1, 7);
        for x in 0..8 {
            payload.extend(sized_block_entity(
                [x, 16, 0],
                MAX_BLOCK_ENTITY_NBT_BYTES - room / 8,
            ));
        }
        store
            .commit_decoded_sub_chunk(
                neighbour,
                DecodedSubChunk::decode(neighbour, &payload, &IDS),
            )
            .unwrap();
        let mut payload = uniform_sub_chunk(0, 7);
        payload.extend(records.concat());
        store
            .commit_decoded_sub_chunk(key, DecodedSubChunk::decode(key, &payload, &IDS))
            .unwrap();
        let entity = store.block_entity(contested).unwrap();
        assert!(
            records[kept].starts_with(entity.bytes()),
            "{room} bytes left"
        );
    }
}

/// A sub-chunk tail may also replace a whole column, which must stay within its byte limit.
#[test]
fn a_sub_chunk_tail_committed_as_a_column_keeps_the_column_byte_limit() {
    let chunk = ChunkKey::new(0, 0, 0);
    let mut tail = Vec::new();
    for x in 0..9 {
        tail.extend(large_block_entity([x, 0, 0]));
    }
    let decoded =
        DecodedBlockEntities::decode_sub_chunk_tail(SubChunkKey::from_chunk(chunk, 0), &tail);
    let mut store = ChunkStore::new();
    store.commit_chunk_block_entities(chunk, decoded).unwrap();
    let column = store.chunk(chunk).unwrap();
    assert_eq!(column.block_entities().count(), 8);
    assert_eq!(store.skipped_block_entities(), 1);
}

#[test]
fn scoped_tails_bound_retained_nbt_and_continue_after_budget_rejections() {
    let chunk = ChunkKey::new(0, 0, 0);
    let mut tail = vec![0];
    for x in 0..9 {
        tail.extend(large_block_entity([x, 0, 0]));
    }
    let last = BlockEntityKey::new(0, 15, 0, 0);
    tail.extend(block_entity("Chest", last.position()));
    let decoded = DecodedBlockEntities::decode_level_chunk_tail(chunk, OVERWORLD_Y, &tail);
    assert_eq!(decoded.bytes_consumed(), tail.len());
    assert_eq!(decoded.len(), 9);
    assert!(decoded.get(BlockEntityKey::new(0, 8, 0, 0)).is_none());
    assert!(decoded.get(last).is_some());
    let mut store = ChunkStore::new();
    store.commit_chunk_block_entities(chunk, decoded).unwrap();
    let retained: usize = store
        .chunk(chunk)
        .unwrap()
        .block_entities()
        .map(|(_, nbt)| nbt.bytes().len())
        .sum();
    assert!(retained <= MAX_BLOCK_ENTITY_BYTES_PER_CHUNK);

    let key = SubChunkKey::new(0, 0, 0, 0);
    let mut payload = uniform_sub_chunk(0, 7);
    payload.extend_from_slice(&tail[1..]);
    let decoded = DecodedSubChunk::decode(key, &payload, &IDS);
    let mut store = ChunkStore::new();
    store.commit_decoded_sub_chunk(key, decoded).unwrap();
    assert!(store.block_entity(last).is_some());
}

#[test]
fn sub_chunk_block_entities_are_exactly_those_inside_the_sub_chunk() {
    let mut store = ChunkStore::new();
    let positions = [
        [16, 0, -1],
        [31, 15, -16],
        [20, 16, -5],
        [20, -1, -5],
        [24, 7, -9],
    ];
    for position in positions {
        let key = BlockEntityKey::new(0, position[0], position[1], position[2]);
        let nbt = DecodedBlockEntities::decode_live(key, &block_entity("Chest", position)).unwrap();
        store.commit_block_entity_update(key, nbt).unwrap();
    }
    let chunk = store.chunk(ChunkKey::new(0, 1, -1)).unwrap();
    let inside = |y| {
        chunk
            .sub_chunk_block_entities(SubChunkKey::new(0, 1, y, -1))
            .map(|(key, _)| key.position())
            .collect::<Vec<_>>()
    };
    assert_eq!(inside(0), [[16, 0, -1], [24, 7, -9], [31, 15, -16]]);
    assert_eq!(inside(1), [[20, 16, -5]]);
    assert_eq!(inside(-1), [[20, -1, -5]]);
    assert!(inside(2).is_empty());
    assert_eq!(
        chunk
            .sub_chunk_block_entities(SubChunkKey::new(0, 1, i32::MAX, -1))
            .count(),
        0,
        "a sub-chunk past the coordinate range holds nothing"
    );
}
