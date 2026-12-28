//! Collision of shulker boxes whose lid is open.

use sim::{Aabb, CollisionRegistry, CollisionWorld, PaletteWorld, Vec3};
use world::{
    BlockEntityKey, BlockEntityNbt, BlockUpdate, ChunkStore, NbtCompound, NbtValue, SubChunkKey,
};

const BOX: u32 = 1;

/// A shulker box at 8 8 8 that opens toward `facing` since tick 100.
fn opening_box(facing: i8) -> (ChunkStore, CollisionRegistry) {
    let mut registry = CollisionRegistry::new();
    registry.register(0, []).unwrap();
    registry
        .register(BOX, [Aabb::new(Vec3::ZERO, Vec3::ONE)])
        .unwrap();
    let mut store = ChunkStore::new();
    let key = BlockEntityKey::new(0, 8, 8, 8);
    store.mark_sub_chunk_loaded(key.sub_chunk()).unwrap();
    store
        .update_block(
            SubChunkKey::new(0, 0, 0, 0),
            BlockUpdate::new(8, 8, 8, 0, BOX),
            0,
        )
        .unwrap();
    let mut root = NbtCompound::default();
    root.insert("id", NbtValue::String("ShulkerBox".into()));
    root.insert("facing", NbtValue::Byte(facing));
    let nbt = BlockEntityNbt::decode_prefix(&root.encode_root().unwrap())
        .unwrap()
        .0;
    store.commit_block_entity_update(key, nbt).unwrap();
    store.set_simulation_tick(100).unwrap();
    store.turn_shulker_lid(key, true).unwrap();
    (store, registry)
}

/// The colliders around the box on `tick`.
fn colliders(store: &ChunkStore, registry: &CollisionRegistry, tick: u64) -> Vec<Aabb> {
    let world = PaletteWorld::for_movement(store, registry, 0);
    world.begin_tick(tick);
    let around = Aabb::new(Vec3::new(7.0, 7.0, 7.0), Vec3::new(10.0, 10.0, 10.0));
    world.collision_boxes(around).unwrap().value
}

#[test]
fn an_open_lid_stretches_the_one_box_toward_its_facing() {
    let cell = Aabb::new(Vec3::new(8.0, 8.0, 8.0), Vec3::new(9.0, 9.0, 9.0));
    for (facing, axis, up) in [
        (0, 1, false),
        (1, 1, true),
        (2, 2, false),
        (3, 2, true),
        (4, 0, false),
        (5, 0, true),
    ] {
        let (store, registry) = opening_box(facing);
        assert_eq!(colliders(&store, &registry, 101), [cell], "facing {facing}");
        let mut open = cell;
        if up {
            open.max[axis] += 0.5;
        } else {
            open.min[axis] -= 0.5;
        }
        assert_eq!(colliders(&store, &registry, 130), [open], "facing {facing}");
    }
    let (store, registry) = opening_box(9);
    assert_eq!(colliders(&store, &registry, 130), [cell]);
}

/// A body beside the cell meets the lid that reaches into it.
#[test]
fn queries_beside_the_cell_find_the_lid() {
    let (store, registry) = opening_box(5);
    let world = PaletteWorld::for_movement(&store, &registry, 0);
    let beside = Aabb::new(Vec3::new(9.2, 8.1, 8.1), Vec3::new(9.4, 8.9, 8.9));
    world.begin_tick(101);
    assert!(world.collision_boxes(beside).unwrap().value.is_empty());
    world.begin_tick(130);
    assert_eq!(world.collision_boxes(beside).unwrap().value.len(), 1);
}
