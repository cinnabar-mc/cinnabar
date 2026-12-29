//! Blocks a piston moves: their collision, and how they carry, push and launch the player.

use assets::block_shapes::{
    CompiledBlockShapes, OutlineContext, PickRule, SelectionContext, ShapeBox, ShapeFlags,
};
use sim::{
    Aabb, BlockPhysicsFlags, CollisionRegistry, CollisionWorld, MAX_COLLISION_IDENTITY_CHUNKS,
    MovementInput, PaletteWorld, PlayerState, Simulator, SurfaceResponse, Vec3,
};
use world::{
    BlockEntityKey, BlockEntityNbt, BlockUpdate, ChunkKey, ChunkStore, NbtCompound, NbtValue,
    SubChunkKey, block_state_identity::state_identity,
};

const AIR: u32 = 0;
const STONE: u32 = 1;
const SLIME: u32 = 2;
const MOVING: u32 = 3;
const UP: u8 = 1;
const EAST: u8 = 4;
const WEST: u8 = 5;
const EXPANDING: i8 = 1;
const EXPANDED: i8 = 2;
const RETRACTING: i8 = 3;

fn body_id(facing: u8) -> u32 {
    20 + u32::from(facing)
}

fn compiled(state_identity: [u8; 32], context: SelectionContext) -> CompiledBlockShapes {
    CompiledBlockShapes {
        state_identity,
        actor_facing: None,
        actor_visual: None,
        selection: Box::new([]),
        selection_context: context,
        contextual_selection: Box::new([]),
        outline: None,
        connected_outline: None,
        outline_context: OutlineContext::Static,
        pick_rule: PickRule::Always,
        flags: ShapeFlags::empty(),
        door: None,
        flow: None,
        tags: Box::new([]),
    }
}

fn carried_identity(name: &str) -> [u8; 32] {
    state_identity(name, [])
}

/// Air, full-cube stone and slime, the moving block, and full-cube piston bodies.
fn registry() -> CollisionRegistry {
    let cube = Aabb::new(Vec3::ZERO, Vec3::ONE);
    let mut registry = CollisionRegistry::new();
    registry.register(AIR, []).unwrap();
    registry.register(STONE, [cube]).unwrap();
    registry
        .register_physics(
            SLIME,
            [cube],
            0.8,
            1.0,
            1.0,
            0.0,
            BlockPhysicsFlags::default(),
            SurfaceResponse::Slime,
        )
        .unwrap();
    registry.register(MOVING, []).unwrap();
    for (id, name, context) in [
        (STONE, "minecraft:stone", SelectionContext::Static),
        (SLIME, "minecraft:slime", SelectionContext::Static),
        (
            MOVING,
            "minecraft:moving_block",
            SelectionContext::MovingBlock,
        ),
    ] {
        assert!(registry.set_compiled_selection(id, &compiled(carried_identity(name), context)));
    }
    for facing in [UP, EAST, WEST] {
        registry.register(body_id(facing), [cube]).unwrap();
        let mut body = compiled([facing; 32], SelectionContext::Static);
        body.actor_facing = Some(facing);
        body.selection = Box::new([ShapeBox::new([0.0; 3], [1.0; 3])]);
        assert!(registry.set_compiled_selection(body_id(facing), &body));
    }
    registry
}

fn set_block(store: &mut ChunkStore, [x, y, z]: [i32; 3], id: u32) {
    store
        .update_block(
            SubChunkKey::new(0, x >> 4, y >> 4, z >> 4),
            BlockUpdate::new((x & 15) as u8, (y & 15) as u8, (z & 15) as u8, 0, id),
            0,
        )
        .unwrap();
}

fn set_actor(store: &mut ChunkStore, [x, y, z]: [i32; 3], root: &NbtCompound) {
    let actor = BlockEntityNbt::decode_prefix(&root.encode_root().unwrap())
        .unwrap()
        .0;
    store
        .commit_block_entity_update(BlockEntityKey::new(0, x, y, z), actor)
        .unwrap();
}

/// A piston at [4, 4, 4] above a stone floor.
fn store(facing: u8) -> ChunkStore {
    let mut store = ChunkStore::new();
    store.mark_chunk_loaded(ChunkKey::new(0, 0, 0)).unwrap();
    for x in 0..16 {
        set_block(&mut store, [x, 3, 4], STONE);
    }
    set_block(&mut store, [4, 4, 4], body_id(facing));
    store
}

/// Reports `state` for the piston with its `attached` blocks still in place.
fn attach(store: &mut ChunkStore, state: i8, attached: &[[i32; 3]]) {
    attach_at(store, [4, 4, 4], state, attached);
}

/// [`attach`] for the piston at `cell`.
fn attach_at(store: &mut ChunkStore, cell: [i32; 3], state: i8, attached: &[[i32; 3]]) {
    let mut root = NbtCompound::default();
    root.insert("id", NbtValue::String("PistonArm".into()));
    root.insert("State", NbtValue::Byte(state));
    root.insert(
        "AttachedBlocks",
        NbtValue::List(
            attached
                .iter()
                .flatten()
                .copied()
                .map(NbtValue::Int)
                .collect(),
        ),
    );
    set_actor(store, cell, &root);
}

/// Reports `state` for the piston, moving `attached` blocks named `name` by `offset`.
fn report(store: &mut ChunkStore, state: i8, attached: &[[i32; 3]], offset: [i32; 3], name: &str) {
    attach(store, state, attached);
    for block in attached {
        let mut carried = NbtCompound::default();
        carried.insert("name", NbtValue::String(name.into()));
        carried.insert("states", NbtValue::Compound(NbtCompound::default()));
        let mut root = NbtCompound::default();
        root.insert("id", NbtValue::String("MovingBlock".into()));
        root.insert("movingBlock", NbtValue::Compound(carried));
        for (key, value) in [("pistonPosX", 4), ("pistonPosY", 4), ("pistonPosZ", 4)] {
            root.insert(key, NbtValue::Int(value));
        }
        root.insert("expanding", NbtValue::Byte(i8::from(state == EXPANDING)));
        let cell = std::array::from_fn(|axis| block[axis] + offset[axis]);
        set_block(store, cell, MOVING);
        set_actor(store, cell, &root);
    }
}

/// The span along X of the collision of the blocks named `id` after `tick`.
fn span(store: &ChunkStore, registry: &CollisionRegistry, tick: u64, id: u32) -> [f64; 2] {
    let world = PaletteWorld::for_movement(store, registry, 0);
    world.begin_tick(tick);
    let query = Aabb::new(Vec3::new(1.0, 4.2, 4.2), Vec3::new(9.0, 4.8, 4.8));
    world
        .collision_boxes_with_provenance(query)
        .unwrap()
        .value
        .into_iter()
        .filter(|collider| collider.runtime_id == Some(u64::from(id)))
        .fold([f64::MAX, f64::MIN], |[min, max], collider| {
            [min.min(collider.aabb.min.x), max.max(collider.aabb.max.x)]
        })
}

/// The states after each of `ticks` ticks of a player that starts at rest on `feet`.
fn ride(
    store: &mut ChunkStore,
    registry: &CollisionRegistry,
    feet: Vec3,
    ticks: usize,
) -> Vec<PlayerState> {
    let mut player = PlayerState::new(feet);
    player.on_ground = true;
    player.velocity.y = f64::from(-0.0784_f32);
    player.tick = store.simulation_tick();
    let input = MovementInput {
        push_towards_closest_space: true,
        ..MovementInput::default()
    };
    let world = PaletteWorld::for_movement(store, registry, 0);
    (0..ticks)
        .map(|_| {
            Simulator::default()
                .tick(&mut player, input, &world)
                .unwrap();
            player.clone()
        })
        .collect()
}

#[test]
fn a_moved_block_collides_in_the_whole_cells_its_last_step_crossed() {
    let registry = registry();
    for (facing, attached, offset, expected) in [
        (EAST, 5, 1, [[5.0, 6.0], [5.0, 7.0], [6.0, 7.0]]),
        (WEST, 3, -1, [[2.0, 4.0], [2.0, 3.0], [2.0, 3.0]]),
    ] {
        let mut store = store(facing);
        report(
            &mut store,
            EXPANDING,
            &[[attached, 4, 4]],
            [offset, 0, 0],
            "minecraft:stone",
        );
        let spans = [1, 2, 3].map(|tick| span(&store, &registry, tick, MOVING));
        assert_eq!(spans, expected, "facing {facing}");
    }
}

/// The server carries a player who stands on a moved block. The client itself does not.
#[test]
fn a_block_moved_sideways_leaves_its_rider_to_the_server() {
    let registry = registry();
    let mut store = store(EAST);
    report(
        &mut store,
        EXPANDING,
        &[[5, 4, 4]],
        [1, 0, 0],
        "minecraft:stone",
    );
    let players = ride(&mut store, &registry, Vec3::new(5.8, 5.0, 4.5), 3);
    assert!(
        players
            .iter()
            .all(|player| player.position == Vec3::new(5.8_f32.into(), 5.0, 4.5)),
        "{players:?}"
    );
}

/// One moved block throws the player back once, even while the server has already sent the moving
/// block but not yet cleared the cell it left.
#[test]
fn only_a_moved_slime_block_reverses_the_player_s_fall() {
    let registry = registry();
    let heights = |name, left_behind| {
        let mut store = store(UP);
        set_block(&mut store, [4, 5, 4], left_behind);
        report(&mut store, EXPANDING, &[[4, 5, 4]], [0, 1, 0], name);
        ride(&mut store, &registry, Vec3::new(4.5, 6.0, 4.5), 2)
            .iter()
            .map(|player| player.position.y as f32)
            .collect::<Vec<_>>()
    };
    for (name, block, expected) in [
        ("minecraft:slime", SLIME, [6.0, 6.0784]),
        ("minecraft:stone", STONE, [6.0, 5.9216]),
    ] {
        assert_eq!(heights(name, AIR), expected);
        assert_eq!(heights(name, block), expected, "{name} left behind");
    }
}

/// The client carries a piston's blocks off by itself when the server's updates lag behind.
#[test]
fn attached_blocks_move_before_the_server_replaces_them() {
    let registry = registry();
    for (state, attached, expected) in [
        (
            EXPANDING,
            5,
            [[5.0, 6.0], [5.0, 7.0], [6.0, 7.0], [6.0, 7.0]],
        ),
        (
            RETRACTING,
            6,
            [[5.0, 7.0], [5.0, 6.0], [5.0, 6.0], [5.0, 6.0]],
        ),
    ] {
        let mut store = store(EAST);
        if state == RETRACTING {
            attach(&mut store, EXPANDED, &[]);
            store.set_simulation_tick(2).unwrap();
        }
        set_block(&mut store, [attached, 4, 4], STONE);
        attach(&mut store, state, &[[attached, 4, 4]]);
        let reported = store.simulation_tick();
        let spans = [1, 2, 3, 9].map(|tick| {
            store.set_simulation_tick(reported + tick).unwrap();
            span(&store, &registry, reported + tick, STONE)
        });
        assert_eq!(spans, expected, "state {state}");
        // The server's moving block takes over from the client's.
        set_block(&mut store, [attached, 4, 4], AIR);
        assert_eq!(
            span(&store, &registry, reported + 9, STONE),
            [f64::MAX, f64::MIN]
        );
    }
}

/// A fall that ends on a moved slime block bounces as on slime itself.
#[test]
fn landing_on_a_moved_slime_block_bounces() {
    let registry = registry();
    let rebound = |name| {
        let mut store = store(UP);
        report(&mut store, EXPANDING, &[[4, 5, 4]], [0, 1, 0], name);
        let world = PaletteWorld::for_movement(&store, &registry, 0);
        let mut player = PlayerState::new(Vec3::new(4.5, 7.024_459_838_867_188, 4.5));
        player.velocity.y = f64::from(-0.227_688_48_f32);
        player.tick = 2;
        Simulator::default()
            .tick(&mut player, MovementInput::default(), &world)
            .unwrap();
        player.velocity.y as f32
    };
    assert_eq!(rebound("minecraft:slime"), 0.153_003_75);
    assert_eq!(rebound("minecraft:stone"), -0.0784);
}

/// A landing asks the cell at the lower corner of the moving block's collision, which the slime
/// has already left while it is pushed along a positive axis.
#[test]
fn slime_pushed_along_a_positive_axis_bounces_only_once_it_has_arrived() {
    let registry = registry();
    for (facing, attached, offset, feet, tick, bounces) in [
        (EAST, 5, 1, 5.5, 1, false),
        (EAST, 5, 1, 6.5, 2, false),
        (EAST, 5, 1, 6.5, 3, true),
        (WEST, 3, -1, 2.5, 1, true),
        (WEST, 3, -1, 2.5, 3, true),
    ] {
        let mut store = store(facing);
        report(
            &mut store,
            EXPANDING,
            &[[attached, 4, 4]],
            [offset, 0, 0],
            "minecraft:slime",
        );
        let world = PaletteWorld::for_movement(&store, &registry, 0);
        let mut player = PlayerState::new(Vec3::new(feet, 5.024_459_838_867_188, 4.5));
        player.velocity.y = f64::from(-0.227_688_48_f32);
        player.tick = tick - 1;
        Simulator::default()
            .tick(&mut player, MovementInput::default(), &world)
            .unwrap();
        let expected = if bounces { 0.153_003_75 } else { -0.0784 };
        assert_eq!(player.velocity.y as f32, expected, "{facing} at {tick}");
    }
}

/// Only slime at rest slows the body on it.
#[test]
fn a_moved_slime_block_slows_no_one_standing_on_it() {
    let registry = registry();
    let speed = |name| {
        let mut store = store(EAST);
        report(&mut store, EXPANDING, &[[5, 4, 4]], [1, 0, 0], name);
        let world = PaletteWorld::for_movement(&store, &registry, 0);
        let mut player = PlayerState::new(Vec3::new(6.4, 5.0, 4.5));
        player.velocity = Vec3::new(0.2, f64::from(-0.0784_f32), 0.0);
        player.on_ground = true;
        player.tick = 2;
        Simulator::default()
            .tick(&mut player, MovementInput::default(), &world)
            .unwrap();
        assert!(player.on_ground, "{name}");
        player.velocity.x
    };
    assert_eq!(speed("minecraft:slime"), speed("minecraft:stone"));
}

/// Moving pistons elsewhere in the dimension neither fail a query nor join what it read.
#[test]
fn distant_pistons_leave_local_collision_unchanged() {
    let registry = registry();
    let mut terrain = store(EAST);
    set_block(&mut terrain, [5, 4, 4], STONE);
    attach(&mut terrain, EXPANDING, &[[5, 4, 4]]);
    terrain.set_simulation_tick(2).unwrap();
    let read = |store: &ChunkStore| {
        let world = PaletteWorld::for_movement(store, &registry, 0);
        world.begin_tick(2);
        world
            .collision_boxes(Aabb::player_at(Vec3::new(6.5, 4.0, 4.5)))
            .unwrap()
    };
    let near = read(&terrain);
    assert!(!near.value.is_empty());
    for column in 8..=8 + i32::try_from(MAX_COLLISION_IDENTITY_CHUNKS).unwrap() {
        terrain
            .mark_chunk_loaded(ChunkKey::new(0, column, 0))
            .unwrap();
        let x = column * 16 + 4;
        set_block(&mut terrain, [x, 4, 4], body_id(EAST));
        set_block(&mut terrain, [x + 1, 4, 4], STONE);
        attach_at(&mut terrain, [x, 4, 4], EXPANDING, &[[x + 1, 4, 4]]);
    }
    assert!(terrain.moving_piston_actors(0).count() > MAX_COLLISION_IDENTITY_CHUNKS);
    assert_eq!(read(&terrain), near);
}
