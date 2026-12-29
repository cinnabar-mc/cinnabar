//! Collision of shulker boxes whose lid is open.

use std::ops::ControlFlow;

use sim::{
    Aabb, BlockPhysicsFlags, ColliderCache, CollisionRegistry, CollisionWorld, PaletteWorld,
    SurfaceResponse, Vec3,
};
use world::{
    BlockEntityKey, BlockEntityNbt, BlockUpdate, ChunkStore, NbtCompound, NbtValue, SubChunkKey,
};

const AIR: u32 = 0;
const BOX: u32 = 1;
const WATER: u32 = 2;
const SLAB: u32 = 3;

/// A shulker box at 8 8 8 that opens toward `facing` since tick 100.
fn opening_box(facing: i8) -> (ChunkStore, CollisionRegistry) {
    let mut registry = CollisionRegistry::new();
    registry.register(AIR, []).unwrap();
    registry
        .register(BOX, [Aabb::new(Vec3::ZERO, Vec3::ONE)])
        .unwrap();
    assert!(registry.set_shulker_box(BOX));
    registry
        .register_physics(
            WATER,
            [],
            0.6,
            1.0,
            1.0,
            1.0,
            BlockPhysicsFlags::WATER,
            SurfaceResponse::None,
        )
        .unwrap();
    registry
        .register(SLAB, [Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))])
        .unwrap();
    let mut store = ChunkStore::new();
    let key = BlockEntityKey::new(0, 8, 8, 8);
    store.mark_sub_chunk_loaded(key.sub_chunk()).unwrap();
    place(&mut store, 0, BOX);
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

/// Puts `id` in `layer` of the box's cell, as a predicted break or placement does.
fn place(store: &mut ChunkStore, layer: u32, id: u32) {
    let update = BlockUpdate::new(8, 8, 8, layer, id);
    store
        .update_block(SubChunkKey::new(0, 0, 0, 0), update, AIR)
        .unwrap();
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

/// Water or air in the box's second layer has no lid of its own.
#[test]
fn a_second_layer_never_takes_the_lid() {
    for shared in [WATER, AIR] {
        let (mut store, registry) = opening_box(1);
        place(&mut store, 1, WATER);
        place(&mut store, 1, shared);
        let world = PaletteWorld::for_movement(&store, &registry, 0);
        world.begin_tick(130);
        let around = Aabb::new(Vec3::new(7.0, 7.0, 7.0), Vec3::new(10.0, 10.0, 10.0));
        let found = world.collision_boxes_with_provenance(around).unwrap().value;
        assert_eq!(found.len(), 1, "layer 1 holds {shared}: {found:?}");
        assert_eq!(found[0].runtime_id, Some(BOX.into()));
        assert_eq!(found[0].aabb.max.y, 9.5);
    }
}

/// The actor outlives a predicted break until the server removes it.
#[test]
fn a_block_that_replaced_the_box_keeps_its_own_shape() {
    for (replacement, tops) in [(AIR, vec![]), (SLAB, vec![8.5])] {
        let (mut store, registry) = opening_box(1);
        place(&mut store, 0, replacement);
        assert!(
            store
                .open_shulker_lid(BlockEntityKey::new(0, 8, 8, 8))
                .is_some()
        );
        let found: Vec<_> = colliders(&store, &registry, 130)
            .iter()
            .map(|shape| shape.max.y)
            .collect();
        assert_eq!(found, tops, "replaced by {replacement}");
    }
}

/// A cached scan that starts in the next cell still has to look at the box's own.
#[test]
fn cached_queries_beside_the_cell_find_the_lid() {
    let (mut store, registry) = opening_box(5);
    let beside = Aabb::new(Vec3::new(9.2, 8.1, 8.1), Vec3::new(9.4, 8.9, 8.9));
    let mut cache = ColliderCache::default();
    for (tick, expected) in [(101, 0), (130, 1)] {
        store.set_simulation_tick(tick).unwrap();
        let world = PaletteWorld::new(&store, &registry, 0, Default::default());
        let mut direct = Vec::new();
        world
            .visit_colliders(beside, &mut |shape| {
                direct.push(shape);
                ControlFlow::Continue(())
            })
            .unwrap();
        let mut cached = Vec::new();
        world
            .visit_colliders_cached(beside, Vec3::ZERO, &mut cache, &mut |shape| {
                cached.push(shape);
                ControlFlow::Continue(())
            })
            .unwrap();
        assert_eq!(direct.len(), expected, "tick {tick}");
        assert_eq!(cached, direct, "tick {tick}");
    }
    assert_eq!(cache.palette_scans(), 2);
}

/// A correction replays ticks in which the lid was still closing, although it has closed since.
#[test]
fn a_replayed_tick_meets_the_lid_as_it_was() {
    let (mut store, registry) = opening_box(1);
    store.set_simulation_tick(130).unwrap();
    store
        .turn_shulker_lid(BlockEntityKey::new(0, 8, 8, 8), false)
        .unwrap();
    store.set_simulation_tick(200).unwrap();
    let top = |tick| colliders(&store, &registry, tick)[0].max.y;
    assert_eq!(top(131), 9.5);
    assert!(top(140) > 9.0 && top(140) < 9.5);
    assert_eq!(top(200), 9.0);
    assert_eq!(top(201), 9.0);
}

/// Fallback picks without compiled selection shapes stay on the closed cube while the lid opens.
#[test]
fn fallback_picks_keep_the_closed_cube() {
    let (mut store, registry) = opening_box(1);
    store.set_simulation_tick(130).unwrap();
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let hit = world
        .block_interaction_ray_current(Vec3::new(8.5, 9.75, 8.5), Vec3::new(0.0, -1.0, 0.0), 2.0)
        .unwrap()
        .expect("closed shulker box hit");
    assert_eq!(hit.block_pos, [8, 8, 8]);
    assert!(
        (hit.hit_world.y - 9.0).abs() < 1e-6,
        "expected closed top at y=9.0, got {}",
        hit.hit_world.y
    );
}
