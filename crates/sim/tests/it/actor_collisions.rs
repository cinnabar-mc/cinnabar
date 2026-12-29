use sim::{
    Aabb, ActorCollider, ActorMover, CollisionRegistry, CollisionWorld, MovementInput,
    PaletteWorld, PlayerState, Simulator, Vec3,
};
use world::{BlockUpdate, ChunkStore, SubChunkKey};

const CUBE: u32 = 1;
const EAST_WALL: u32 = 2;

/// Supplies loaded air around an actor, so every contact comes from its box.
fn terrain() -> (ChunkStore, CollisionRegistry) {
    let mut registry = CollisionRegistry::new();
    registry.register(0, []).unwrap();
    let mut store = ChunkStore::new();
    store
        .mark_sub_chunk_loaded(SubChunkKey::new(0, 0, 0, 0))
        .unwrap();
    (store, registry)
}

fn solid(bounds: Aabb) -> ActorCollider {
    ActorCollider {
        bounds,
        collidable: true,
        stackable: false,
        falling_block: false,
        ejection_limit: [0.1; 3],
    }
}

/// Derives every default solid actor box from the pinned constructor facts.
fn actors() -> Vec<Aabb> {
    assets::facts::entity::EntityFacts::pinned()
        .records
        .iter()
        .filter(|record| record.fact.collidable)
        .map(|record| {
            let [width, height] = record
                .fact
                .collision
                .map(|size| size.map(f64::from))
                .unwrap_or([sim::PLAYER_WIDTH, sim::PLAYER_HEIGHT]);
            Aabb::new(
                Vec3::new(8.0 - width / 2.0, 4.0, 8.0 - width / 2.0),
                Vec3::new(8.0 + width / 2.0, 4.0 + height, 8.0 + width / 2.0),
            )
        })
        .collect()
}

/// Chooses the lowest solid actor as the step-up fixture without repeating its dimensions.
fn lowest_actor() -> Aabb {
    actors()
        .into_iter()
        .min_by(|a, b| a.max.y.total_cmp(&b.max.y))
        .unwrap()
}

#[test]
fn actor_collisions_support_landings_and_standing_without_terrain() {
    let (store, registry) = terrain();
    for shape in actors() {
        let world = PaletteWorld::for_movement(&store, &registry, 0)
            .with_actor_colliders(vec![solid(shape)]);
        let mut state = PlayerState::new(Vec3::new(8.0, shape.max.y + 0.1, 8.0));
        state.velocity.y = -0.2;
        let simulator = Simulator::default();
        simulator
            .tick(&mut state, MovementInput::default(), &world)
            .unwrap();
        assert!((state.position.y - shape.max.y).abs() < 1e-6);
        assert!(state.on_ground);
        for _ in 0..3 {
            simulator
                .tick(&mut state, MovementInput::default(), &world)
                .unwrap();
            assert!((state.position.y - shape.max.y).abs() < 1e-6);
            assert!(state.on_ground);
        }
    }
}

#[test]
fn actor_collisions_block_the_side_and_allow_steps_onto_low_actors() {
    let (store, registry) = terrain();
    for shape in actors() {
        let world = PaletteWorld::for_movement(&store, &registry, 0)
            .with_actor_colliders(vec![solid(shape)]);
        let start = Vec3::new(shape.min.x - 0.4, 4.0, 8.0);
        let mut state = PlayerState::new(start);
        state.velocity.x = 0.4;
        let result = Simulator::default()
            .tick(&mut state, MovementInput::default(), &world)
            .unwrap();
        assert!(result.collisions.x);
        assert!(state.position.x < shape.min.x);
        state = PlayerState::new(start);
        state.on_ground = true;
        state.velocity = Vec3::new(0.4, -0.08, 0.0);
        Simulator::default()
            .tick(&mut state, MovementInput::default(), &world)
            .unwrap();
        if shape == lowest_actor() {
            assert!((state.position.y - shape.max.y).abs() < 1e-6);
            assert!(state.position.x > start.x + 0.3);
        } else {
            assert!(state.position.x < shape.min.x);
        }
    }
}

#[test]
fn actor_collisions_follow_new_bounds_and_keep_old_bounds_for_replay() {
    let (store, registry) = terrain();
    let shape = lowest_actor();
    let before =
        PaletteWorld::for_movement(&store, &registry, 0).with_actor_colliders(vec![solid(shape)]);
    let snapshot = before.snapshot().unwrap();
    let after = PaletteWorld::for_movement(&store, &registry, 0)
        .with_actor_colliders(vec![solid(shape.translated(Vec3::new(3.0, 0.0, 0.0)))]);
    let mut initial = PlayerState::new(Vec3::new(8.0, shape.max.y, 8.0));
    initial.on_ground = true;
    initial.velocity.y = -0.08;
    let mut retained = initial.clone();
    let simulator = Simulator::default();
    simulator
        .tick(&mut retained, MovementInput::default(), &snapshot)
        .unwrap();
    assert!(retained.on_ground);
    assert!((retained.position.y - shape.max.y).abs() < 1e-6);
    simulator
        .tick(&mut initial, MovementInput::default(), &after)
        .unwrap();
    assert!(!initial.on_ground);
    assert!(initial.position.y < shape.max.y);
    let hits = snapshot.collision_boxes_with_provenance(shape).unwrap();
    assert_eq!(hits.value.len(), 1);
    assert_eq!(hits.value[0].block, None);
    assert_eq!(hits.value[0].runtime_id, None);
}

/// Feet height after one tick 1.5 blocks deep in a solid actor with this vertical limit.
fn feet_after_a_deep_overlap(vertical_limit: f32) -> f64 {
    let (store, registry) = terrain();
    let bounds = Aabb::new(Vec3::new(4.0, 4.0, 4.0), Vec3::new(12.0, 8.0, 12.0));
    let world = PaletteWorld::for_movement(&store, &registry, 0).with_actor_colliders(vec![
        ActorCollider {
            bounds,
            ejection_limit: [0.1, vertical_limit, 0.1],
            ..solid(bounds)
        },
    ]);
    let mut state = PlayerState::new(Vec3::new(8.0, 6.5, 8.0));
    Simulator::default()
        .tick(&mut state, MovementInput::default(), &world)
        .unwrap();
    state.position.y
}

#[test]
fn a_solid_actor_can_eject_deeper_overlaps_than_terrain_does() {
    assert!((feet_after_a_deep_overlap(2.0) - 8.0).abs() < 1e-6);
    assert!(feet_after_a_deep_overlap(0.1) <= 6.5);
}

#[test]
fn ejection_limits_take_the_largest_of_the_solid_actors_within_two_blocks() {
    let (store, registry) = terrain();
    let at = |x: f64, ejection_limit| ActorCollider {
        bounds: Aabb::new(Vec3::new(x, 4.0, 8.0), Vec3::new(x + 1.0, 5.0, 9.0)),
        ejection_limit,
        collidable: true,
        stackable: false,
        falling_block: false,
    };
    let world = PaletteWorld::for_movement(&store, &registry, 0).with_actor_colliders(vec![
        at(10.9, [0.1, 2.0, 0.1]),
        at(5.1, [0.3, 0.0, 0.2]),
        at(11.1, [9.0; 3]),
    ]);
    let mover = Aabb::new(Vec3::new(8.0, 4.0, 8.0), Vec3::new(9.0, 6.0, 9.0));
    assert_eq!(
        world.actor_ejection_limit(ActorMover::Player, mover),
        [0.3, 2.0, 0.2]
    );
    assert_eq!(
        world
            .snapshot()
            .unwrap()
            .actor_ejection_limit(ActorMover::Player, mover),
        [0.3, 2.0, 0.2]
    );
    let away = mover.translated(Vec3::new(0.0, 8.0, 0.0));
    assert_eq!(
        world.actor_ejection_limit(ActorMover::Player, away),
        [0.0; 3]
    );
}

#[test]
fn boats_meet_stackable_actors_and_players_collidable_ones() {
    let (store, registry) = terrain();
    let at = |x: f64, collidable, stackable| ActorCollider {
        bounds: Aabb::new(Vec3::new(x, 4.0, 8.0), Vec3::new(x + 1.0, 5.0, 9.0)),
        collidable,
        stackable,
        falling_block: false,
        ejection_limit: [x as f32; 3],
    };
    let [shulker, pile, boat] = [
        at(4.0, true, false),
        at(6.0, false, true),
        at(8.0, true, true),
    ];
    let world = PaletteWorld::for_movement(&store, &registry, 0)
        .with_actor_colliders(vec![shulker, pile, boat]);
    let query = Aabb::new(Vec3::new(3.0, 4.0, 7.0), Vec3::new(10.0, 6.0, 10.0));
    let boxes = |colliders: Vec<sim::ProvenancedCollider>| {
        colliders
            .into_iter()
            .map(|collider| collider.aabb)
            .collect::<Vec<_>>()
    };
    let snapshot = world.snapshot().unwrap();
    let boat_boxes = world.collision_boxes_for_boat(query).unwrap();
    assert_eq!(boxes(boat_boxes.value.clone()), [pile.bounds, boat.bounds]);
    assert_eq!(
        snapshot.collision_boxes_for_boat(query).unwrap(),
        boat_boxes
    );
    assert_eq!(
        boxes(world.collision_boxes_with_provenance(query).unwrap().value),
        [shulker.bounds, boat.bounds]
    );

    let beside_the_shulker = Aabb::new(Vec3::new(2.0, 4.0, 8.0), Vec3::new(3.0, 5.0, 9.0));
    assert_eq!(
        world.actor_ejection_limit(ActorMover::Player, beside_the_shulker),
        [4.0; 3]
    );
    assert_eq!(
        world.actor_ejection_limit(ActorMover::Boat, beside_the_shulker),
        [0.0; 3]
    );
}

/// The push towards open space comes from blocks alone, so a boat around the player leaves the
/// player where they stand.
#[test]
fn a_solid_actor_around_the_player_never_nudges() {
    let (store, registry) = terrain();
    let feet = Vec3::new(8.125, 4.0, 8.0);
    let floor = Aabb::new(Vec3::new(4.0, 3.0, 4.0), Vec3::new(12.0, 4.0, 12.0));
    let boat = Aabb::new(Vec3::new(7.3, 4.0, 7.3), Vec3::new(8.7, 4.455, 8.7));
    let world = PaletteWorld::for_movement(&store, &registry, 0)
        .with_actor_colliders(vec![solid(floor), solid(boat)]);
    let mut state = PlayerState::new(Vec3::new(5.0, 4.0, 5.0));
    let input = MovementInput {
        push_towards_closest_space: true,
        ..MovementInput::default()
    };
    // The flag replaces ejection from the tick after it first applied.
    Simulator::default()
        .tick(&mut state, input, &world)
        .unwrap();
    state.set_position(feet);
    for tick in 0..5 {
        Simulator::default()
            .tick(&mut state, input, &world)
            .unwrap();
        assert_eq!(
            [state.velocity.x, state.velocity.z],
            [0.0; 2],
            "tick {tick}"
        );
        assert_eq!([state.position.x, state.position.z], [feet.x, feet.z]);
    }
}

/// A boat over the head leaves room to stand, so a wet player below it does not start to swim.
#[test]
fn a_solid_actor_never_forces_a_lower_pose() {
    let (store, registry) = terrain();
    let feet = Vec3::new(8.0, 4.0, 8.0);
    let overhead = Aabb::new(Vec3::new(7.3, 5.2, 7.3), Vec3::new(8.7, 5.65, 8.7));
    let world = PaletteWorld::for_movement(&store, &registry, 0)
        .with_actor_colliders(vec![solid(overhead)]);
    assert!(!world.collision_boxes(overhead).unwrap().value.is_empty());
    for sneaking in [false, true] {
        assert!(
            sim::pose_fits(
                &world,
                feet,
                sim::MovementMode::Walking,
                sneaking,
                sim::SneakProfile::Current,
            )
            .unwrap()
        );
    }
}

/// A falling block filling the middle of one cell, with its top at `top`.
fn falling_block(cell_x: f64, top: f64, collidable: bool) -> ActorCollider {
    ActorCollider {
        collidable,
        falling_block: true,
        ..solid(Aabb::new(
            Vec3::new(cell_x + 0.01, top - 0.98, 8.01),
            Vec3::new(cell_x + 0.99, top, 8.99),
        ))
    }
}

/// Sets the primary blocks of loaded air to a full cube, or to a wall that starts 0.52 in.
fn place(blocks: &[([u8; 3], u32)]) -> (ChunkStore, CollisionRegistry) {
    let (mut store, mut registry) = terrain();
    for (id, start) in [(CUBE, 0.0), (EAST_WALL, 0.52)] {
        registry
            .register(id, [Aabb::new(Vec3::new(start, 0.0, 0.0), Vec3::ONE)])
            .unwrap();
    }
    for ([x, y, z], id) in blocks {
        store
            .update_block(
                SubChunkKey::new(0, 0, 0, 0),
                BlockUpdate::new(*x, *y, *z, 0, *id),
                0,
            )
            .unwrap();
    }
    (store, registry)
}

/// Loaded air over a floor whose top is at 4.
fn floor() -> (ChunkStore, CollisionRegistry) {
    place(&std::array::from_fn::<_, 6, _>(|x| {
        ([x as u8 + 5, 3, 8], CUBE)
    }))
}

#[test]
fn a_free_drop_ends_at_the_highest_floor_below() {
    let (store, registry) = place(&[([8, 6, 8], CUBE), ([8, 8, 8], CUBE)]);
    let world = PaletteWorld::for_movement(&store, &registry, 0);
    let drop = |x: f64, bottom: f64| {
        let body = Aabb::new(
            Vec3::new(x + 0.01, bottom, 8.01),
            Vec3::new(x + 0.99, bottom + 0.98, 8.99),
        );
        sim::free_drop(&world, body, 4.0)
    };
    assert_eq!(drop(8.0, 11.25), 2.25);
    assert_eq!(drop(8.0, 9.0), 0.0);
    // The block around the body does not hold it, the one below does.
    assert_eq!(drop(8.0, 8.5), 1.5);
    assert_eq!(drop(10.0, 9.0), 4.0, "nothing below within reach");
    assert_eq!(drop(500.0, 5.0), 0.0, "unloaded terrain");
}

#[test]
fn an_uncollidable_falling_block_is_solid_only_under_the_feet() {
    let (store, registry) = terrain();
    let height_after = |top| {
        let world = PaletteWorld::for_movement(&store, &registry, 0)
            .with_actor_colliders(vec![falling_block(8.0, top, false)]);
        let mut state = PlayerState::new(Vec3::new(8.5, 6.0, 8.5));
        state.velocity.y = -0.5;
        Simulator::default()
            .tick(&mut state, MovementInput::default(), &world)
            .unwrap();
        (state.position.y, state.on_ground)
    };
    assert_eq!(height_after(6.0), (6.0, true));
    assert_eq!(height_after(5.75), (5.75, true));
    assert_eq!(height_after(6.01), (5.5, false), "above the feet");
}

/// The server's flag makes a falling block an ordinary solid actor on top of its own support.
#[test]
fn a_collidable_falling_block_blocks_the_side() {
    let (store, registry) = terrain();
    for collidable in [false, true] {
        let world = PaletteWorld::for_movement(&store, &registry, 0)
            .with_actor_colliders(vec![falling_block(8.0, 6.0, collidable)]);
        let mut state = PlayerState::new(Vec3::new(7.5, 5.0, 8.5));
        state.velocity.x = 0.4;
        let result = Simulator::default()
            .tick(&mut state, MovementInput::default(), &world)
            .unwrap();
        assert_eq!(result.collisions.x, collidable);
        assert_eq!(state.position.x < 7.75, collidable);
    }
}

/// Sand falling past a player wedged in terrain must not restart the ejection that has settled.
#[test]
fn only_a_collidable_falling_block_keeps_ejecting_a_player_stuck_in_terrain() {
    let (store, registry) = place(&[
        ([7, 3, 8], CUBE),
        ([8, 3, 8], CUBE),
        ([7, 4, 8], CUBE),
        ([7, 5, 8], CUBE),
        ([8, 4, 8], EAST_WALL),
        ([8, 5, 8], EAST_WALL),
    ]);
    for collidable in [false, true] {
        let world = PaletteWorld::for_movement(&store, &registry, 0)
            .with_actor_colliders(vec![falling_block(8.0, 7.98, collidable)]);
        let mut state = PlayerState::new(Vec3::new(8.26, 4.0, 8.5));
        state.on_ground = true;
        for tick in 0..6 {
            Simulator::default()
                .tick(&mut state, MovementInput::default(), &world)
                .unwrap();
            if tick >= 2 {
                assert_eq!(state.movement.x != 0.0, collidable, "tick {tick}");
            }
        }
    }
}

#[test]
fn players_step_onto_only_collidable_falling_blocks() {
    let (store, registry) = floor();
    for (collidable, height) in [(false, 4.0), (true, 4.5)] {
        let world = PaletteWorld::for_movement(&store, &registry, 0)
            .with_actor_colliders(vec![falling_block(8.0, 4.5, collidable)]);
        let mut state = PlayerState::new(Vec3::new(7.5, 4.0, 8.5));
        state.on_ground = true;
        state.velocity = Vec3::new(0.4, -0.08, 0.0);
        Simulator::default()
            .tick(&mut state, MovementInput::default(), &world)
            .unwrap();
        assert!(state.position.x > 7.8);
        assert_eq!(state.position.y, height);
    }
}

/// The highest and final feet heights of one jump from the floor at 4.
fn jump_beside(block: ActorCollider) -> (f64, f64) {
    let (store, registry) = floor();
    let world = PaletteWorld::for_movement(&store, &registry, 0).with_actor_colliders(vec![block]);
    let mut state = PlayerState::new(Vec3::new(8.5, 4.0, 8.5));
    state.on_ground = true;
    let mut peak = state.position.y;
    for tick in 0..20 {
        let input = MovementInput {
            jumping: tick == 0,
            jump_pressed: tick == 0,
            ..MovementInput::default()
        };
        Simulator::default()
            .tick(&mut state, input, &world)
            .unwrap();
        peak = peak.max(state.position.y);
    }
    assert!(state.on_ground);
    (peak, state.position.y)
}

#[test]
fn a_jump_rises_through_an_uncollidable_falling_block_and_lands_on_it() {
    let inside = f64::from(4.98_f32);
    let (peak, rest) = jump_beside(falling_block(8.0, inside, false));
    assert!(peak > 5.2);
    assert_eq!(rest, inside);
    let (peak, rest) = jump_beside(falling_block(8.0, 6.98, false));
    assert!(peak > 5.2, "through one overhead");
    assert_eq!(rest, 4.0);
    let (peak, rest) = jump_beside(falling_block(8.0, 6.98, true));
    assert!(peak < 4.25, "stopped by a collidable one overhead");
    assert_eq!(rest, 4.0);
}

#[test]
fn each_falling_block_follows_its_own_flag() {
    let (store, registry) = terrain();
    let support = |cell_x| falling_block(cell_x, 6.0, false);
    let passable = ActorCollider {
        ejection_limit: [9.0; 3],
        ..falling_block(7.0, 6.98, false)
    };
    let blocking = ActorCollider {
        ejection_limit: [0.3; 3],
        ..falling_block(9.0, 6.98, true)
    };
    let world = PaletteWorld::for_movement(&store, &registry, 0).with_actor_colliders(vec![
        support(7.0),
        support(8.0),
        support(9.0),
        passable,
        blocking,
    ]);
    let start = Vec3::new(8.5, 6.0, 8.5);
    for (speed, blocked) in [(-0.4, false), (0.4, true)] {
        let mut state = PlayerState::new(start);
        state.on_ground = true;
        state.velocity = Vec3::new(speed, -0.08, 0.0);
        let result = Simulator::default()
            .tick(&mut state, MovementInput::default(), &world)
            .unwrap();
        assert_eq!(result.collisions.x, blocked);
        assert_eq!((state.position.y, state.on_ground), (6.0, true));
    }
    assert_eq!(
        world.actor_ejection_limit(ActorMover::Player, Aabb::player_at(start)),
        [0.3; 3]
    );
}
