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

/// Reports `state` for the piston, moving `attached` blocks named `name` by `offset`.
fn report(store: &mut ChunkStore, state: i8, attached: &[[i32; 3]], offset: [i32; 3], name: &str) {
    report_arm(store, [4, 4, 4], state, attached);
    report_blocks(store, state, attached, offset, name);
}

/// Attaches absolute source cells to a piston at an arbitrary position.
fn report_arm(store: &mut ChunkStore, owner: [i32; 3], state: i8, attached: &[[i32; 3]]) {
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
    set_actor(store, owner, &root);
}

/// Installs the moving blocks carried by the fixture piston.
fn report_blocks(
    store: &mut ChunkStore,
    state: i8,
    attached: &[[i32; 3]],
    offset: [i32; 3],
    name: &str,
) {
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

/// The span along X of the moving blocks' collision after `tick`.
fn span(store: &ChunkStore, registry: &CollisionRegistry, tick: u64) -> [f64; 2] {
    let world = PaletteWorld::for_movement(store, registry, 0);
    world.begin_tick(tick);
    let query = Aabb::new(Vec3::new(1.0, 4.2, 4.2), Vec3::new(9.0, 4.8, 4.8));
    world
        .collision_boxes_with_provenance(query)
        .unwrap()
        .value
        .into_iter()
        .filter(|collider| collider.runtime_id == Some(u64::from(MOVING)))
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
    let world = PaletteWorld::for_movement(store, registry, 0);
    (0..ticks)
        .map(|_| {
            Simulator::default()
                .tick(&mut player, MovementInput::default(), &world)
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
        let spans = [1, 2, 3].map(|tick| span(&store, &registry, tick));
        assert_eq!(spans, expected, "facing {facing}");
    }
}

#[test]
fn a_moved_block_pushes_the_player_out_of_the_cell_it_enters() {
    let registry = registry();
    let mut store = store(EAST);
    report(
        &mut store,
        EXPANDING,
        &[[5, 4, 4]],
        [1, 0, 0],
        "minecraft:stone",
    );
    let faces: Vec<f64> = ride(&mut store, &registry, Vec3::new(6.4, 4.0, 4.5), 3)
        .iter()
        .map(|player| Aabb::player_at(player.position).min.x)
        .collect();
    for (face, expected) in faces.iter().zip([6.1, 7.0, 7.0]) {
        assert!((face - expected).abs() < 1e-5, "{faces:?}");
    }
}

#[test]
fn the_farthest_moved_block_pushes_a_player_beyond_the_arm() {
    let registry = registry();
    for length in [7, 12, 16] {
        let mut store = store(EAST);
        store.mark_chunk_loaded(ChunkKey::new(0, 1, 0)).unwrap();
        let destination = 5 + length;
        for x in 16..=destination + 1 {
            set_block(&mut store, [x, 3, 4], STONE);
        }
        let row: Vec<_> = (5..destination).map(|x| [x, 4, 4]).collect();
        report(&mut store, EXPANDING, &row, [1, 0, 0], "minecraft:stone");
        let feet = Vec3::new(f64::from(destination) + 0.4, 4.0, 4.5);
        let players = ride(&mut store, &registry, feet, 2);
        let face = Aabb::player_at(players[1].position).min.x;
        assert!(
            (face - f64::from(destination + 1)).abs() < 1e-5,
            "{length}: {face}"
        );
    }
}

#[test]
fn a_player_rides_a_block_moved_sideways() {
    let registry = registry();
    let mut pushed = store(EAST);
    report(
        &mut pushed,
        EXPANDING,
        &[[5, 4, 4]],
        [1, 0, 0],
        "minecraft:stone",
    );
    let mut pulled = store(EAST);
    report(&mut pulled, EXPANDED, &[], [0; 3], "minecraft:stone");
    pulled.set_simulation_tick(2).unwrap();
    report(
        &mut pulled,
        RETRACTING,
        &[[6, 4, 4]],
        [-1, 0, 0],
        "minecraft:stone",
    );
    for (store, from, expected) in [
        (&mut pushed, 5.5, [6.0, 6.5, 6.5]),
        (&mut pulled, 6.5, [6.0, 5.5, 5.5]),
    ] {
        let players = ride(store, &registry, Vec3::new(from, 5.0, 4.5), 3);
        for (player, expected) in players.iter().zip(expected) {
            assert!((player.position.x - expected).abs() < 1e-5, "{players:?}");
            assert!((player.position.y - 5.0).abs() < 1e-5, "{players:?}");
        }
    }
}

#[test]
fn only_a_moved_slime_block_reverses_the_player_s_fall() {
    let registry = registry();
    let height = |name| {
        let mut store = store(UP);
        report(&mut store, EXPANDING, &[[4, 5, 4]], [0, 1, 0], name);
        let players = ride(&mut store, &registry, Vec3::new(4.5, 6.0, 4.5), 2);
        assert!((players[0].position.y - 6.0).abs() < 1e-5);
        players[1].position.y
    };
    assert!((height("minecraft:stone") - 7.0).abs() < 1e-5);
    assert!((height("minecraft:slime") - 7.0784).abs() < 1e-5);
}

/// Unrelated moving columns cannot exhaust either the push identity or the tick's observation.
#[test]
fn distant_attached_pistons_leave_local_movement_and_revisions_unchanged() {
    let registry = registry();
    for nearby in [false, true] {
        let mut terrain = store(EAST);
        if nearby {
            report(
                &mut terrain,
                EXPANDING,
                &[[5, 4, 4]],
                [1, 0, 0],
                "minecraft:stone",
            );
        }
        let feet = Vec3::new(5.5, 5.0, 4.5);
        let pushes = |store: &ChunkStore| {
            PaletteWorld::for_movement(store, &registry, 0)
                .observe(|world| {
                    world
                        .piston_pushes(Aabb::player_at(feet), 1)
                        .unwrap()
                        .unwrap()
                })
                .unwrap()
        };
        let local = pushes(&terrain);
        let players = ride(&mut terrain, &registry, feet, 3);
        for index in 0..=MAX_COLLISION_IDENTITY_CHUNKS {
            let column = 8 + i32::try_from(index).unwrap();
            terrain
                .mark_chunk_loaded(ChunkKey::new(0, column, 0))
                .unwrap();
            let x = column * 16 + 4;
            set_block(&mut terrain, [x, 4, 4], body_id(EAST));
            report_arm(&mut terrain, [x, 4, 4], EXPANDING, &[[x + 1, 4, 4]]);
        }
        assert!(terrain.moving_piston_actors(0).count() > MAX_COLLISION_IDENTITY_CHUNKS);
        assert_eq!(pushes(&terrain), local);
        assert_eq!(ride(&mut terrain, &registry, feet, 3), players);
        let expected = if nearby { 6.5 } else { 5.5 };
        assert!((players[1].position.x - expected).abs() < 1e-5);
    }
}

/// Each arm reaches the mover only after the preceding arm has displaced it.
#[test]
fn ordered_pushes_can_reach_beyond_the_initial_piston_search() {
    let registry = registry();
    let mut terrain = store(EAST);
    terrain.mark_chunk_loaded(ChunkKey::new(0, 1, 0)).unwrap();
    for x in 4..=25 {
        set_block(&mut terrain, [x, 4, 4], body_id(EAST));
        report_arm(&mut terrain, [x, 4, 4], EXPANDING, &[[x + 1, 4, 4]]);
    }
    let mut mover = Aabb::player_at(Vec3::new(5.5, 4.0, 4.5));
    let world = PaletteWorld::for_movement(&terrain, &registry, 0);
    let pushes = world.piston_pushes(mover, 1).unwrap().unwrap();
    assert_eq!(pushes.identity.chunks.len(), 2);
    assert_eq!(pushes.value.len(), 22);
    for push in pushes.value {
        mover = mover.translated(push.delta(mover).unwrap());
    }
    assert_eq!(mover.min.x, 26.5);
}
