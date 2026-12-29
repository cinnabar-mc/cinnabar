//! Movement beside sections of an arrived column that are still missing.

use sim::{
    CollisionRegistry, MovementInput, PLAYER_NETWORK_OFFSET, PaletteWorld, PlayerState,
    SimulationError, Simulator, Vec3, WorldQueryError,
};
use world::{ChunkKey, ChunkStore, SubChunkKey};

const PLACEHOLDER: u32 = 1;
/// The boundary between the sections at 4 and 5.
const BOUNDARY: f64 = 80.0;

fn registry(placeholder: bool) -> CollisionRegistry {
    let mut registry = CollisionRegistry::new();
    registry.register(0, []).unwrap();
    let cube = sim::Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0));
    registry.register(PLACEHOLDER, [cube]).unwrap();
    if placeholder {
        registry.set_unloaded_section_runtime_id(PLACEHOLDER);
    }
    registry
}

/// Air in the arrived `sections` of one column.
fn column(sections: impl IntoIterator<Item = i32>) -> ChunkStore {
    let mut store = ChunkStore::new();
    for y in sections {
        store
            .mark_sub_chunk_loaded(SubChunkKey::new(0, 0, y, 0))
            .unwrap();
    }
    store
}

fn fall(
    store: &ChunkStore,
    registry: &CollisionRegistry,
    feet: f64,
    ticks: u64,
) -> (PlayerState, Result<(), SimulationError>) {
    let mut state = PlayerState::new(Vec3::new(8.0, feet, 8.0));
    for _ in 0..ticks {
        let world = PaletteWorld::for_movement(store, registry, 0);
        if let Err(error) = Simulator::default().tick(&mut state, MovementInput::default(), &world)
        {
            return (state, Err(error));
        }
    }
    (state, Ok(()))
}

fn waits(result: Result<(), SimulationError>) -> bool {
    matches!(
        result,
        Err(SimulationError::World(WorldQueryError::UnloadedChunk(key)))
            if key == ChunkKey::new(0, 0, 0)
    )
}

#[test]
fn a_player_lands_on_a_missing_section_below_its_eyes() {
    let store = column([5]);
    let (state, result) = fall(&store, &registry(true), BOUNDARY + 1.0, 20);
    assert_eq!(result, Ok(()));
    assert_eq!((state.position.y, state.on_ground), (BOUNDARY, true));
}

#[test]
fn a_player_waits_only_for_the_section_at_its_eyes() {
    let eyes = f64::from(PLAYER_NETWORK_OFFSET);
    let registry = registry(true);
    for (sections, feet, held) in [
        // The feet alone are in the missing section below.
        (5, BOUNDARY - 0.5, false),
        (5, BOUNDARY - eyes - 0.1, true),
        // The eyes alone are in the missing section above.
        (4, BOUNDARY - 0.5, true),
        (4, BOUNDARY - eyes - 0.1, false),
    ] {
        let (state, result) = fall(&column([sections]), &registry, feet, 1);
        assert_eq!(waits(result), held, "section {sections}, feet {feet}");
        assert_eq!(state.tick, u64::from(!held));
    }
}

#[test]
fn a_registry_without_the_stand_in_block_waits_for_every_section() {
    let (_, result) = fall(&column([5]), &registry(false), BOUNDARY, 1);
    assert!(waits(result));
}

/// Terrain that is not read for movement stays unknown.
#[test]
fn other_worlds_do_not_fill_missing_sections() {
    let (store, registry) = (column([5]), registry(true));
    let block = [8, 70, 8];
    let movement = PaletteWorld::for_movement(&store, &registry, 0);
    assert_eq!(movement.primary_runtime_id(block), Ok(PLACEHOLDER));
    let other = PaletteWorld::new(&store, &registry, 0, Default::default());
    assert!(other.primary_runtime_id(block).is_err());
}
