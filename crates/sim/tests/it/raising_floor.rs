use sim::{
    Aabb, CollisionRegistry, MovementInput, PaletteWorld, PlayerState, PredictionHistory,
    Simulator, Vec3,
};
use world::{BlockUpdate, ChunkStore, SubChunkKey};

const DIRT: u32 = 1;
const FARMLAND: u32 = 2;
/// Shaped like farmland without its reaction to being replaced.
const PATH: u32 = 3;

/// The player's height one tick after dirt replaced one of the two blocks it stood on.
fn height_after_replacing(floor: u32, z: f64, replaced: u8) -> f64 {
    let shallow = Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.9375, 1.0));
    let mut registry = CollisionRegistry::new();
    registry.register(0, []).unwrap();
    registry
        .register(DIRT, [Aabb::new(Vec3::ZERO, Vec3::ONE)])
        .unwrap();
    registry.register(FARMLAND, [shallow]).unwrap();
    registry.register(PATH, [shallow]).unwrap();
    assert!(registry.set_raises_occupant(FARMLAND));
    let key = SubChunkKey::new(0, 0, 0, 0);
    let mut store = ChunkStore::new();
    store.mark_sub_chunk_loaded(key).unwrap();
    let place = |store: &mut ChunkStore, z, block| {
        store
            .update_block(key, BlockUpdate::new(8, 8, z, 0, block), 0)
            .unwrap();
    };
    for z in [8, 9] {
        place(&mut store, z, floor);
    }
    // Vanilla servers set this flag, which keeps an embedded body from being ejected.
    let input = MovementInput {
        push_towards_closest_space: true,
        ..MovementInput::default()
    };
    let simulator = Simulator::default();
    let mut state = PlayerState::new(Vec3::new(8.5, 8.9375, z));
    let mut history = PredictionHistory::new(4).unwrap();
    let mut tick = |store: &ChunkStore| {
        let world = PaletteWorld::new(store, &registry, 0, Default::default());
        history
            .predict(&mut state, input, &simulator, &world)
            .unwrap();
        state.position.y
    };
    assert_eq!(tick(&store), 8.9375);
    place(&mut store, replaced, DIRT);
    tick(&store)
}

#[test]
fn trampled_farmland_lifts_whoever_stands_on_it() {
    assert_eq!(height_after_replacing(FARMLAND, 8.5, 8), 9.0);
    assert!(height_after_replacing(PATH, 8.5, 8) < 8.9375);
}

/// The body need not rest on the replaced block, only reach into its cell.
#[test]
fn either_block_under_the_feet_lifts_the_body() {
    for replaced in [8, 9] {
        for z in [8.8, 9.2] {
            assert_eq!(
                height_after_replacing(FARMLAND, z, replaced),
                9.0,
                "z={z} replaced={replaced}"
            );
        }
    }
}

/// A correction from a server that had already replaced the mud starts on top of the new block,
/// and the replayed tick still adds its lift.
#[test]
fn a_replayed_tick_repeats_its_lift() {
    let mud = Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.875, 1.0));
    let mut registry = CollisionRegistry::new();
    registry.register(0, []).unwrap();
    registry
        .register(DIRT, [Aabb::new(Vec3::ZERO, Vec3::ONE)])
        .unwrap();
    registry.register(FARMLAND, [mud]).unwrap();
    assert!(registry.set_raises_occupant(FARMLAND));
    let key = SubChunkKey::new(0, 0, 0, 0);
    let mut store = ChunkStore::new();
    store.mark_sub_chunk_loaded(key).unwrap();
    let simulator = Simulator::default();
    let mut state = PlayerState::new(Vec3::new(8.5, 8.875, 8.5));
    state.velocity.y = -0.0784;
    let mut history = PredictionHistory::new(4).unwrap();
    for block in [FARMLAND, DIRT] {
        store
            .update_block(key, BlockUpdate::new(8, 8, 8, 0, block), 0)
            .unwrap();
        let world = PaletteWorld::new(&store, &registry, 0, Default::default());
        history
            .predict(&mut state, MovementInput::default(), &simulator, &world)
            .unwrap();
        assert!(state.on_ground);
    }
    let mut corrected = history.state_at(1).unwrap().clone();
    corrected.set_position(Vec3::new(8.5, 9.0, 8.5));
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    history
        .rewind_and_replay(&mut state, corrected, &simulator, &world)
        .unwrap();
    assert!(!state.on_ground);
    assert!(state.position.y > 9.0);
}

/// A player the server moved off its farmland is not lifted onto the dirt that replaces it.
#[test]
fn a_placed_player_leaves_its_raising_floor_behind() {
    let shallow = Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.9375, 1.0));
    let mut registry = CollisionRegistry::new();
    registry.register(0, []).unwrap();
    registry
        .register(DIRT, [Aabb::new(Vec3::ZERO, Vec3::ONE)])
        .unwrap();
    registry.register(FARMLAND, [shallow]).unwrap();
    assert!(registry.set_raises_occupant(FARMLAND));
    let key = SubChunkKey::new(0, 0, 0, 0);
    for (place, expected) in [
        ([2.5, 4.0, 2.5], 4.0),
        ([8.5, 4.0, 8.5], 4.0),
        ([8.6, 8.9375, 8.6], 9.0),
    ] {
        let mut store = ChunkStore::new();
        store.mark_sub_chunk_loaded(key).unwrap();
        let mut state = PlayerState::new(Vec3::new(8.5, 8.9375, 8.5));
        for block in [FARMLAND, DIRT] {
            store
                .update_block(key, BlockUpdate::new(8, 8, 8, 0, block), 0)
                .unwrap();
            let world = PaletteWorld::new(&store, &registry, 0, Default::default());
            Simulator::default()
                .tick(&mut state, MovementInput::default(), &world)
                .unwrap();
            if block == FARMLAND {
                assert_eq!(state.position.y, 8.9375);
                state.set_position(Vec3::new(place[0], place[1], place[2]));
            }
        }
        assert!((state.position.y - expected).abs() < 0.1, "{place:?}");
    }
}
