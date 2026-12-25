//! Third-party servers have rejected endless zero-input ejection as a movement cheat, so a player
//! sealed inside blocks must come to rest.

use sim::{
    Aabb, CollisionQuery, CollisionWorld, MovementInput, PlayerState, ProvenancedCollider,
    Simulator, Vec3, WorldQueryError,
};

struct BoxWorld {
    colliders: Vec<Aabb>,
    actor_ejection_limit: [f32; 3],
}

impl BoxWorld {
    fn new(colliders: Vec<Aabb>) -> Self {
        Self {
            colliders,
            actor_ejection_limit: [0.0; 3],
        }
    }
}

impl CollisionWorld for BoxWorld {
    fn actor_ejection_limit(&self, _mover: sim::ActorMover, _body: Aabb) -> [f32; 3] {
        self.actor_ejection_limit
    }

    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(
            self.colliders
                .iter()
                .copied()
                .filter(|shape| shape.intersects(query))
                .collect(),
        ))
    }
}

fn overlap_free(world: &BoxWorld, feet: Vec3) -> bool {
    let player = Aabb::player_at(feet);
    world
        .colliders
        .iter()
        .all(|collider| !player.intersects(*collider))
}

#[test]
fn single_block_embedment_exits_in_one_tick() {
    // Baseline pin: one fully-overlapping block resolves through a single
    // minimal-translation application on the first zero-input tick.
    let world = BoxWorld::new(vec![Aabb::new(
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(1.0, 1.0, 1.0),
    )]);
    let mut state = PlayerState::new(Vec3::new(0.5, 0.5, 0.5));
    let simulator = Simulator::default();

    let result = simulator
        .tick(&mut state, MovementInput::default(), &world)
        .expect("embedded single-block tick completes");

    assert_eq!(result.tick, 1);
    assert!(
        overlap_free(&world, state.position),
        "one tick must eject a single-block embedment, feet at {:?}",
        state.position,
    );
}

fn grounded(position: Vec3) -> PlayerState {
    let mut state = PlayerState::new(position);
    state.on_ground = true;
    state
}

fn walled_floor(walls: &[(Vec3, Vec3)]) -> BoxWorld {
    let mut shapes = vec![Aabb::new(
        Vec3::new(-8.0, -1.0, -8.0),
        Vec3::new(8.0, 0.0, 8.0),
    )];
    shapes.extend(walls.iter().map(|(min, max)| Aabb::new(*min, *max)));
    BoxWorld::new(shapes)
}

const EAST_BLOCK: (Vec3, Vec3) = (Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 2.0, 1.0));

fn ticks(world: &BoxWorld, start: Vec3, input: MovementInput, count: usize) -> Vec<PlayerState> {
    let mut state = grounded(start);
    (0..count)
        .map(|_| {
            Simulator::default().tick(&mut state, input, world).unwrap();
            state.clone()
        })
        .collect()
}

#[test]
fn a_horizontal_overlap_is_ejected_without_leaving_velocity() {
    let world = walled_floor(&[EAST_BLOCK]);
    let after = &ticks(
        &world,
        Vec3::new(-0.1, 0.0, 0.5),
        MovementInput::default(),
        1,
    )[0];
    assert_eq!(after.position.x as f32, -0.3);
    assert_eq!(after.position.z, 0.5);
    assert_eq!((after.velocity.x, after.velocity.z), (0.0, 0.0));
    assert!(overlap_free(&world, after.position));
}

#[test]
fn a_nearby_solid_actor_keeps_ejecting_a_stuck_player() {
    let mut world = walled_floor(&[
        (Vec3::new(-2.0, 0.0, -2.0), Vec3::new(0.0, 3.0, 2.0)),
        (Vec3::new(0.52, 0.0, -2.0), Vec3::new(2.0, 3.0, 2.0)),
    ]);
    for (limit, moves) in [(0.0, false), (0.1, true)] {
        world.actor_ejection_limit = [limit; 3];
        let states = ticks(
            &world,
            Vec3::new(0.26, 0.0, 0.0),
            MovementInput::default(),
            6,
        );
        for state in &states[2..] {
            assert_eq!(state.movement.x != 0.0, moves, "limit {limit}");
        }
    }
}

#[test]
fn ejection_stops_after_two_ticks_without_escaping() {
    let world = walled_floor(&[
        (Vec3::new(-2.0, 0.0, -2.0), Vec3::new(0.30, 3.0, 2.0)),
        (Vec3::new(0.36, 0.0, -2.0), Vec3::new(2.0, 3.0, 2.0)),
    ]);
    let states = ticks(
        &world,
        Vec3::new(0.33, 0.0, 0.0),
        MovementInput::default(),
        6,
    );
    assert_ne!(states[0].movement.x, 0.0);
    for state in &states[2..] {
        assert_eq!((state.movement.x, state.movement.z), (0.0, 0.0));
        assert_eq!(state.position.y, 0.0);
    }
}

fn pushed() -> MovementInput {
    MovementInput {
        push_towards_closest_space: true,
        ..MovementInput::default()
    }
}

#[test]
fn the_closest_space_flag_replaces_ejection_with_a_gentle_push() {
    let world = walled_floor(&[EAST_BLOCK]);
    let states = ticks(&world, Vec3::new(-0.1, 0.0, 0.5), pushed(), 1);
    assert!(overlap_free(&world, states[0].position));

    let mut state = grounded(Vec3::new(5.0, 0.0, 5.0));
    Simulator::default()
        .tick(&mut state, pushed(), &world)
        .unwrap();
    state.set_position(Vec3::new(-0.1, 0.0, 0.5));
    Simulator::default()
        .tick(&mut state, pushed(), &world)
        .unwrap();
    assert_eq!(state.movement.x, 0.0);
    assert_eq!(state.velocity.x as f32, -0.1);
    assert_eq!(state.velocity.z, 0.0);
    for _ in 0..12 {
        Simulator::default()
            .tick(&mut state, pushed(), &world)
            .unwrap();
    }
    assert!(overlap_free(&world, state.position), "{state:?}");
}

#[test]
fn the_closest_space_push_turns_away_from_an_occupied_neighbour() {
    let world = walled_floor(&[
        EAST_BLOCK,
        (Vec3::new(-1.0, 0.0, 0.0), Vec3::new(0.0, 2.0, 1.0)),
    ]);
    let mut state = grounded(Vec3::new(5.0, 0.0, 5.0));
    Simulator::default()
        .tick(&mut state, pushed(), &world)
        .unwrap();
    state.set_position(Vec3::new(0.4, 0.0, 0.5));
    Simulator::default()
        .tick(&mut state, pushed(), &world)
        .unwrap();
    assert_eq!(state.velocity.x as f32, 0.1);
}

#[test]
fn no_clip_is_never_pushed() {
    let world = walled_floor(&[EAST_BLOCK]);
    let input = MovementInput {
        no_clip: true,
        ..pushed()
    };
    let states = ticks(&world, Vec3::new(0.4, 0.0, 0.5), input, 4);
    assert!(states.iter().all(|state| state.velocity.x == 0.0));
}

/// A closed trapdoor in the cell at the origin, which `one_way` may exempt from pushing.
struct TrapdoorWorld {
    one_way: bool,
}

const TRAPDOOR: u64 = 9;

impl CollisionWorld for TrapdoorWorld {
    fn is_one_way(&self, runtime_id: u64) -> bool {
        self.one_way && runtime_id == TRAPDOOR
    }

    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let colliders = self.collision_boxes_with_provenance(query)?;
        Ok(CollisionQuery::synthetic(
            colliders.value.iter().map(|entry| entry.aabb).collect(),
        ))
    }

    fn collision_boxes_with_provenance(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<Vec<ProvenancedCollider>>, WorldQueryError> {
        let floor = Aabb::new(Vec3::new(-8.0, -1.0, -8.0), Vec3::new(8.0, 0.0, 8.0));
        let trapdoor = Aabb::new(Vec3::new(0.0, 0.8125, 0.0), Vec3::new(1.0, 1.0, 1.0));
        let colliders = [(floor, [0, -1, 0], 1), (trapdoor, [0, 0, 0], TRAPDOOR)];
        Ok(CollisionQuery::synthetic(
            colliders
                .into_iter()
                .filter(|(aabb, ..)| aabb.intersects(query))
                .map(|(aabb, block, runtime_id)| ProvenancedCollider {
                    aabb,
                    block: Some(block),
                    runtime_id: Some(runtime_id),
                    cell_has_scaffolding: Some(false),
                })
                .collect(),
        ))
    }
}

#[test]
fn a_trapdoor_closing_on_the_player_does_not_push_it() {
    for (one_way, pushed_away) in [(true, false), (false, true)] {
        let world = TrapdoorWorld { one_way };
        let mut state = grounded(Vec3::new(5.0, 0.0, 5.0));
        Simulator::default()
            .tick(&mut state, pushed(), &world)
            .unwrap();
        state.set_position(Vec3::new(0.7, 0.0, 0.5));
        for _ in 0..4 {
            Simulator::default()
                .tick(&mut state, pushed(), &world)
                .unwrap();
        }
        assert_eq!(state.position.x != f64::from(0.7_f32), pushed_away);
    }
}
