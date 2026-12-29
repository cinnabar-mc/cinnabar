//! Movement beside sections of an arrived column that are still missing.

use sim::{
    BoatBody, BoatBuoyancy, BoatState, CollisionRegistry, CollisionWorld, MovementInput,
    PLAYER_NETWORK_OFFSET, PaletteWorld, PlayerState, SimulationError, Simulator, Vec3,
    WorldQueryError, tick_boat,
};
use world::{BlockUpdate, ChunkKey, ChunkStore, SubChunkKey};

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

/// The movement view of a dimension with the overworld's height.
fn overworld<'a>(store: &'a ChunkStore, registry: &'a CollisionRegistry) -> PaletteWorld<'a> {
    PaletteWorld::for_movement(store, registry, 0).with_dimension_rows(-64..320)
}

fn fall(
    store: &ChunkStore,
    registry: &CollisionRegistry,
    feet: f64,
    ticks: u64,
) -> (PlayerState, Result<(), SimulationError>) {
    let mut state = PlayerState::new(Vec3::new(8.0, feet, 8.0));
    for _ in 0..ticks {
        let world = overworld(store, registry);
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

/// A server can also place the stand-in block itself.
#[test]
fn a_player_waits_while_its_eyes_are_in_a_placed_stand_in_block() {
    // The eyes are in the second row of the section, the feet in the first.
    for (row, held) in [(0, false), (1, true)] {
        let mut store = column([4, 5]);
        let block = BlockUpdate::new(8, row, 8, 0, PLACEHOLDER);
        store
            .update_block(SubChunkKey::new(0, 0, 5, 0), block, 0)
            .unwrap();
        for (stand_in, held) in [(true, held), (false, false)] {
            let (_, result) = fall(&store, &registry(stand_in), BOUNDARY, 1);
            assert_eq!(result.is_ok(), !held, "row {row}, stand-in {stand_in}");
            assert_eq!(waits(result), held);
        }
    }
}

/// A boat keeps its position above the bottom of its box, which can be in the section below.
#[test]
fn a_boat_waits_only_for_the_section_at_its_own_position() {
    let body = BoatBody {
        width: 1.4,
        height: 0.455,
        height_offset: 0.375,
    };
    let boat = BoatState::at_rest(body, [8.0, BOUNDARY as f32 + 0.2, 8.0], 0.0);
    assert!(f64::from(boat.feet_y()) < BOUNDARY);
    let registry = registry(true);
    for (section, held) in [(4, true), (5, false)] {
        let store = column([section]);
        let buoyancy = BoatBuoyancy::Live { wave_draw: 0.5 };
        let result = tick_boat(&overworld(&store, &registry), &boat, [0.0; 2], buoyancy)
            .map(|_| ())
            .map_err(SimulationError::World);
        assert_eq!(result.is_ok(), !held, "section {section}");
        assert_eq!(waits(result), held);
    }
}

/// No reply ever names a section below the dimension, so waiting for one or landing on it would
/// hold the player at the lowest row.
#[test]
fn a_player_falls_out_of_a_partial_column_to_the_floor_under_the_dimension() {
    for stand_in in [true, false] {
        let (state, result) = fall(&column([-4]), &registry(stand_in), -63.0, 100);
        assert_eq!(result, Ok(()));
        assert!(state.on_ground);
        assert!((state.position.y + 104.0).abs() < 1.0e-3, "{state:?}");
    }
}

#[test]
fn a_player_rises_out_of_a_partial_column_above_the_dimension() {
    let store = column([19]);
    for stand_in in [true, false] {
        let registry = registry(stand_in);
        // The head, then also the eyes, are above the highest row.
        for feet in [318.3, 318.5] {
            let mut state = PlayerState::new(Vec3::new(8.0, feet, 8.0));
            state.velocity.y = 1.0;
            let world = overworld(&store, &registry);
            Simulator::default()
                .tick(&mut state, MovementInput::default(), &world)
                .unwrap();
            assert!(state.position.y > feet + 0.9, "{state:?}");
        }
    }
}

/// Outside its height a received column has air, but a column that never arrived stays unknown.
#[test]
fn only_received_columns_are_known_outside_the_height() {
    let (store, registry) = (column([5]), registry(true));
    let absent = ChunkStore::new();
    for y in [-65, 320] {
        let position = Vec3::new(8.5, f64::from(y), 8.5);
        let world = overworld(&store, &registry);
        assert_eq!(world.primary_runtime_id([8, y, 8]), Ok(0));
        for world in [&world as &dyn CollisionWorld, &world.snapshot().unwrap()] {
            assert_eq!(world.ensure_movement_origin(position), Ok(()));
        }
        assert!(
            overworld(&absent, &registry)
                .ensure_movement_origin(position)
                .is_err()
        );
    }
}

/// Terrain that is not read for movement stays unknown.
#[test]
fn other_worlds_do_not_fill_missing_sections() {
    let (store, registry) = (column([5]), registry(true));
    let block = [8, 70, 8];
    let movement = overworld(&store, &registry);
    assert_eq!(movement.primary_runtime_id(block), Ok(PLACEHOLDER));
    let other = PaletteWorld::new(&store, &registry, 0, Default::default());
    assert!(other.primary_runtime_id(block).is_err());
}

/// Reconstructing eye height in f32 keeps exact section boundaries in the section above.
#[test]
fn eye_origin_at_exact_section_boundary_waits_for_the_upper_section() {
    let registry = registry(true);
    for (loaded_section, network_y) in [(3, 64.0_f32), (4, 80.0_f32)] {
        let store = column([loaded_section]);
        let feet = f64::from(network_y - PLAYER_NETWORK_OFFSET);
        let mut state = PlayerState::new(Vec3::new(8.5, feet, 8.5));
        let world = overworld(&store, &registry);
        let result = Simulator::default().tick(&mut state, MovementInput::default(), &world);
        assert!(
            matches!(result, Err(WorldQueryError::UnloadedChunk(_))),
            "network_y {network_y}: {result:?}"
        );
    }
}
