use sim::{
    Aabb, BlockPhysicsFlags, CollisionRegistry, CollisionWorld, FlowBlockFacts, MovementInput,
    MovementMode, PaletteWorld, PlayerState, Simulator, SurfaceResponse, Vec3,
};
use world::{BlockUpdate, ChunkKey, ChunkStore, SubChunkKey};

const AIR: u32 = 0;
const STONE: u32 = 1;
const PLANT: u32 = 2;
const POWDER_SNOW: u32 = 3;
const BUBBLES: u32 = 4;
/// Stairs whose backs face east, west, south and north.
const STAIRS: u32 = 5;
/// Water of depth `n` is `WATER + n`.
const WATER: u32 = 10;

const OPEN: FlowBlockFacts = FlowBlockFacts {
    blocks_motion: false,
    is_solid: false,
    blocked_faces: 0,
    allowed_faces: 0x3f,
    stairs: false,
    liquid_depth: None,
};
const SOLID: FlowBlockFacts = FlowBlockFacts {
    blocks_motion: true,
    is_solid: true,
    ..OPEN
};

fn registry() -> CollisionRegistry {
    let mut registry = CollisionRegistry::new();
    let mut add = |id, flags, flow| {
        let wet = flags == BlockPhysicsFlags::WATER;
        let height = if wet { 1.0 } else { 0.0 };
        let response = if id == BUBBLES {
            SurfaceResponse::BubbleUp
        } else {
            SurfaceResponse::None
        };
        registry
            .register_physics(id, [], 0.6, 1.0, 1.0, height, flags, response)
            .unwrap();
        assert!(registry.set_flow_facts(id, flow));
    };
    let dry = BlockPhysicsFlags::PASSABLE;
    let wet = BlockPhysicsFlags::WATER;
    add(AIR, dry, OPEN);
    add(STONE, dry, SOLID);
    add(PLANT, dry, OPEN);
    add(
        POWDER_SNOW,
        dry,
        FlowBlockFacts {
            is_solid: false,
            ..SOLID
        },
    );
    add(BUBBLES, wet, OPEN);
    for (id, back) in (STAIRS..).zip([5, 4, 3, 2]) {
        add(
            id,
            dry,
            FlowBlockFacts {
                allowed_faces: 0x3f & !(1 << back),
                stairs: true,
                ..SOLID
            },
        );
    }
    for depth in 0..8 {
        add(
            WATER + depth,
            wet,
            FlowBlockFacts {
                liquid_depth: Some(depth as u8),
                ..OPEN
            },
        );
    }
    for id in [18, 19] {
        add(id, dry, SOLID);
    }
    registry.set_custom_flow(18, SOLID, [16, 0]);
    registry.set_custom_flow(19, SOLID, [0, 16]);
    registry
}

/// Samples the horizontal current at `[8, 1, 8]`, which holds water of depth 1 walled in by
/// stone apart from `blocks`, given as offset, primary block and extra layer.
fn current(blocks: &[([i32; 3], u32, u32)]) -> Option<(f64, f64)> {
    let registry = registry();
    let mut store = ChunkStore::new();
    store.mark_chunk_loaded(ChunkKey::new(0, 0, 0)).unwrap();
    let mut set = |[x, y, z]: [i32; 3], layer, id| {
        store
            .update_block(
                SubChunkKey::new(0, 0, 0, 0),
                BlockUpdate::new((8 + x) as u8, (1 + y) as u8, (8 + z) as u8, layer, id),
                0,
            )
            .unwrap();
    };
    for wall in [[1, 0, 0], [-1, 0, 0], [0, 0, 1], [0, 0, -1]] {
        set(wall, 0, STONE);
    }
    set([0, 0, 0], 0, WATER + 1);
    for &(offset, primary, extra) in blocks {
        set(offset, 0, primary);
        set(offset, 1, extra);
    }
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let body = Aabb::new(Vec3::new(8.2, 1.1, 8.2), Vec3::new(8.8, 1.9, 8.8));
    world
        .liquid_current(body)
        .unwrap()
        .map(|query| (query.value.x, query.value.z))
}

const EAST: [i32; 3] = [1, 0, 0];
const BELOW_EAST: [i32; 3] = [1, -1, 0];
const PUSH: f64 = 0.014_f32 as f64;

#[test]
fn water_falls_past_open_blocks_but_not_past_ones_that_block_motion() {
    let ledge = |block| current(&[(EAST, block, AIR), (BELOW_EAST, WATER, AIR)]);
    assert_eq!(ledge(AIR), Some((PUSH, 0.0)));
    assert_eq!(ledge(PLANT), Some((PUSH, 0.0)));
    assert_eq!(ledge(STONE), Some((0.0, 0.0)));
    assert_eq!(ledge(POWDER_SNOW), Some((0.0, 0.0)));
}

#[test]
fn a_bubble_column_flows_only_with_the_water_in_its_extra_layer() {
    assert_eq!(
        current(&[(EAST, BUBBLES, WATER + 2)]),
        Some((PUSH, 0.0)),
        "waterlogged column"
    );
    assert_eq!(
        current(&[(EAST, BUBBLES, AIR), (BELOW_EAST, WATER, AIR)]),
        Some((PUSH, 0.0)),
        "bare column over water"
    );
}

#[test]
fn waterlogged_stairs_close_their_back() {
    let [back_east, back_west, back_south, back_north] = [0, 1, 2, 3].map(|n| STAIRS + n);
    for (stairs, expected) in [
        (back_east, PUSH),
        (back_west, 0.0),
        (back_south, PUSH),
        (back_north, PUSH),
    ] {
        assert_eq!(
            current(&[(EAST, stairs, WATER + 2)]),
            Some((expected, 0.0)),
            "stairs {stairs}"
        );
    }
}

#[test]
fn an_inner_corner_closes_the_side_its_front_neighbor_backs_onto() {
    let back_west = STAIRS + 1;
    let back_south = STAIRS + 2;
    let back_east = STAIRS;
    let corner = |front| current(&[(EAST, back_south, WATER + 2), ([1, 0, -1], front, AIR)]);
    assert_eq!(corner(back_west), Some((0.0, 0.0)));
    assert_eq!(corner(back_east), Some((PUSH, 0.0)));
    assert_eq!(corner(STONE), Some((PUSH, 0.0)));
}

#[test]
fn current_across_a_section_edge_keeps_both_columns_and_replays_the_same_flow() {
    let registry = registry();
    let mut store = ChunkStore::new();
    for (chunk, x, depth) in [(0, 15, 1), (1, 0, 2)] {
        store.mark_chunk_loaded(ChunkKey::new(0, chunk, 0)).unwrap();
        store
            .update_block(
                SubChunkKey::new(0, chunk, 0, 0),
                BlockUpdate::new(x, 1, 8, 0, WATER + depth),
                AIR,
            )
            .unwrap();
    }
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let body = Aabb::player_at(Vec3::new(16.0, 1.0, 8.5));
    let current = world.liquid_current(body).unwrap().unwrap();
    assert_eq!(current.value, Vec3::new(PUSH, 0.0, 0.0));
    assert_eq!(current.identity.chunks.len(), 2);
    let replay = world.snapshot().unwrap();
    assert_eq!(replay.liquid_current(body).unwrap(), Some(current));
}

/// Bedrock reads liquids before a server move eases the body and clears its speed, so the current
/// moves nobody in that tick, and the tick falls as in the place the body has left.
#[test]
fn an_eased_body_feels_the_liquid_it_leaves_without_its_current() {
    let registry = registry();
    let mut store = ChunkStore::new();
    store.mark_chunk_loaded(ChunkKey::new(0, 0, 0)).unwrap();
    for (x, id) in [(8, WATER + 1), (9, WATER + 2)] {
        store
            .update_block(
                SubChunkKey::new(0, 0, 0, 0),
                BlockUpdate::new(x, 1, 8, 0, id),
                0,
            )
            .unwrap();
    }
    let world = PaletteWorld::for_movement(&store, &registry, 0);
    let (wet, dry) = (Vec3::new(8.5, 1.0, 8.5), Vec3::new(4.5, 1.0, 8.5));
    let unloaded = Vec3::new(40.5, 1.0, 8.5);
    for (from, to, flows, falls) in [
        (None, wet, true, -0.005),
        (Some(wet), wet, false, -0.005),
        (Some(dry), wet, false, -0.0784),
        (Some(wet), dry, false, -0.005),
        (Some(unloaded), wet, false, -0.0784),
    ] {
        let mut player = PlayerState::new(to);
        let input = MovementInput {
            eased_from: from,
            ..MovementInput::default()
        };
        Simulator::default()
            .tick(&mut player, input, &world)
            .unwrap();
        if flows {
            assert!(player.velocity.x > 0.0, "{from:?} to {to:?}");
        } else {
            assert_eq!(player.velocity.x, 0.0, "{from:?} to {to:?}");
            assert_eq!(player.velocity.z, 0.0, "{from:?} to {to:?}");
        }
        assert_eq!(player.velocity.y as f32, falls, "{from:?} to {to:?}");
    }
}

/// Water at the destination cannot enable a swimming jump from an unloaded origin.
#[test]
fn an_unloaded_ease_origin_keeps_the_swimmers_head_dry() {
    let registry = registry();
    let mut store = ChunkStore::new();
    store.mark_chunk_loaded(ChunkKey::new(0, 0, 0)).unwrap();
    store
        .update_block(
            SubChunkKey::new(0, 0, 0, 0),
            BlockUpdate::new(8, 1, 8, 0, WATER),
            AIR,
        )
        .unwrap();
    let world = PaletteWorld::for_movement(&store, &registry, 0);
    let mut player = PlayerState::new(Vec3::new(8.5, 1.0, 8.5));
    player.on_ground = true;
    player.swim_amount = 1.0;
    player.swim_pose_active = true;
    let input = MovementInput {
        eased_from: Some(Vec3::new(40.5, 1.0, 8.5)),
        mode: MovementMode::Swimming,
        jumping: true,
        jump_pressed: true,
        liquid_attach_height: Some(0.5),
        ..MovementInput::default()
    };
    let result = Simulator::default()
        .tick_with_controls(&mut player, input, &world)
        .unwrap();
    assert!(!result.jump_initiated);
    assert_eq!(player.jump_delay, 0);
}

#[test]
fn a_custom_west_face_can_stop_only_water_or_only_lava() {
    assert_eq!(current(&[(EAST, 18, WATER + 2)]), Some((0.0, 0.0)));
    assert_eq!(current(&[(EAST, 19, WATER + 2)]), Some((PUSH, 0.0)));
}
