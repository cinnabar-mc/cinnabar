use sim::{
    Aabb, CollisionRegistry, CollisionWorld, MovementInput, PaletteWorld, PlayerState,
    PredictionHistory, Simulator, Vec3,
};
use world::{BlockUpdate, ChunkStore, SubChunkKey};

/// Walks four ticks south from Z 8.5, sets `placed` to a full block and replays the last three
/// from `offset` away.
fn replay_after_block_change(placed: [u8; 3], offset: Vec3) -> PlayerState {
    let mut registry = CollisionRegistry::new();
    registry.register(0, []).unwrap();
    registry
        .register(1, [Aabb::new(Vec3::ZERO, Vec3::ONE)])
        .unwrap();
    let mut store = ChunkStore::new();
    let key = SubChunkKey::new(0, 0, 0, 0);
    store.mark_sub_chunk_loaded(key).unwrap();
    let simulator = Simulator::default();
    let mut state = PlayerState::new(Vec3::new(8.5, 8.0, 8.5));
    state.velocity.z = 0.2;
    let mut history = PredictionHistory::new(8).unwrap();
    let input = MovementInput {
        forward: 1.0,
        ..MovementInput::default()
    };
    let ticks: Vec<PlayerState> = (0..4)
        .map(|_| {
            let world = PaletteWorld::new(&store, &registry, 0, Default::default());
            history
                .predict(&mut state, input, &simulator, &world)
                .unwrap();
            state.clone()
        })
        .collect();
    assert!(state.position.z > 9.0);
    let [x, y, z] = placed;
    store
        .update_block(key, BlockUpdate::new(x, y, z, 0, 1), 0)
        .unwrap();
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let mut corrected = ticks[0].clone();
    corrected.position += offset;
    history
        .rewind_and_replay(&mut state, corrected, &simulator, &world)
        .unwrap();
    state
}

/// A replayed tick meets the blocks its live tick met, so one that appeared since does not stop
/// it, unless the replay moves two blocks or more away or leaves the reach of the first move.
#[test]
fn a_replay_meets_the_blocks_its_live_ticks_met() {
    let replayed = replay_after_block_change([8, 8, 9], Vec3::ZERO);
    assert!(!replayed.collisions.z);
    assert!(replayed.position.z > 9.0, "{:?}", replayed.position);

    let far = replay_after_block_change([11, 8, 9], Vec3::new(3.0, 0.0, 0.0));
    assert!(far.collisions.z);
    assert!(far.position.z < 8.8, "{:?}", far.position);

    let outside = replay_after_block_change([9, 8, 9], Vec3::new(1.2, 0.0, 0.0));
    assert!(outside.collisions.z);
    assert!(outside.position.z < 8.8, "{:?}", outside.position);
}

/// Snapshots keep block geometry, provenance and collision revisions immutable.
#[test]
fn snapshot_keeps_collision_identity_and_geometry_after_live_replacement() {
    let mut registry = CollisionRegistry::new();
    registry.register(0, []).unwrap();
    registry
        .register(1, [Aabb::new(Vec3::ZERO, Vec3::ONE)])
        .unwrap();
    let mut store = ChunkStore::new();
    let key = SubChunkKey::new(0, 0, 0, 0);
    store.mark_sub_chunk_loaded(key).unwrap();
    store
        .update_block(key, BlockUpdate::new(8, 8, 8, 0, 1), 0)
        .unwrap();
    let query = Aabb::new(Vec3::new(8.0, 8.0, 8.0), Vec3::new(9.0, 9.0, 9.0));
    let original = PaletteWorld::new(&store, &registry, 0, Default::default());
    let expected = original.collision_boxes_with_provenance(query).unwrap();
    let expected_material = original.primary_is_air([8, 8, 8]).unwrap().unwrap();
    assert!(!expected_material.value);
    let snapshot = original.snapshot().unwrap();
    store
        .update_block(key, BlockUpdate::new(8, 8, 8, 0, 0), 0)
        .unwrap();
    assert_ne!(
        PaletteWorld::new(&store, &registry, 0, Default::default())
            .collision_boxes_with_provenance(query)
            .unwrap(),
        expected
    );
    assert_eq!(
        snapshot.collision_boxes_with_provenance(query).unwrap(),
        expected
    );
    let live_material = PaletteWorld::new(&store, &registry, 0, Default::default())
        .primary_is_air([8, 8, 8])
        .unwrap()
        .unwrap();
    assert!(live_material.value);
    assert_ne!(live_material.identity, expected_material.identity);
    assert_eq!(
        snapshot.primary_is_air([8, 8, 8]).unwrap().unwrap(),
        expected_material
    );
}
