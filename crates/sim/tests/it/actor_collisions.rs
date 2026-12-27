use sim::{
    Aabb, ActorCollider, ActorMover, CollisionRegistry, CollisionWorld, MovementInput,
    PaletteWorld, PlayerState, Simulator, Vec3,
};
use world::{ChunkStore, SubChunkKey};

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

/// A player falls with the sand beneath them, and only a block wholly below their feet holds them.
#[test]
fn a_falling_block_is_solid_only_under_the_feet() {
    let (store, registry) = terrain();
    let block = |top: f64| ActorCollider {
        falling_block: true,
        ..solid(Aabb::new(
            Vec3::new(7.51, top - 0.98, 7.51),
            Vec3::new(8.49, top, 8.49),
        ))
    };
    let height_after = |top: f64, collidable| {
        let world = PaletteWorld::for_movement(&store, &registry, 0).with_actor_colliders(vec![
            ActorCollider {
                collidable,
                ..block(top)
            },
        ]);
        let mut state = PlayerState::new(Vec3::new(8.0, 6.0, 8.0));
        state.velocity.y = -0.5;
        Simulator::default()
            .tick(&mut state, MovementInput::default(), &world)
            .unwrap();
        (state.position.y, state.on_ground)
    };
    for collidable in [false, true] {
        assert_eq!(height_after(6.0, collidable), (6.0, true));
        assert_eq!(height_after(5.75, collidable), (5.75, true));
        assert_eq!(
            height_after(6.01, collidable),
            (5.5, false),
            "above the feet"
        );
    }
    let world =
        PaletteWorld::for_movement(&store, &registry, 0).with_actor_colliders(vec![block(6.0)]);
    let query = Aabb::new(Vec3::new(7.0, 5.0, 7.0), Vec3::new(9.0, 7.0, 9.0));
    assert!(world.collision_boxes(query).unwrap().value.is_empty());
    assert_eq!(
        world.actor_ejection_limit(ActorMover::Player, query),
        [0.1; 3]
    );
}
