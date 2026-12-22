//! Third-party servers have rejected endless zero-input ejection as a movement cheat, so a player
//! sealed inside blocks must come to rest.

use sim::{
    Aabb, CollisionQuery, CollisionWorld, MovementInput, PlayerState, Simulator, Vec3,
    WorldQueryError,
};

/// The app-side anchor-probe displacement budget this file pins against
/// (kept in literal sync with the app's provisional constant).
const PROBE_MAX_DISPLACEMENT_BLOCKS: f64 = 1.5;

struct BoxWorld {
    colliders: Vec<Aabb>,
}

impl BoxWorld {
    fn new(colliders: Vec<Aabb>) -> Self {
        Self { colliders }
    }
}

impl CollisionWorld for BoxWorld {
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

#[test]
fn depenetrate_resolves_a_single_overlapping_block() {
    let block = Aabb::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 1.0));
    let cleared = sim::depenetrate_player(
        Vec3::new(0.5, 0.5, 0.5),
        sim::PLAYER_HEIGHT,
        &[block],
        8,
        PROBE_MAX_DISPLACEMENT_BLOCKS,
    )
    .expect("a single-block embedment resolves inside the bounds");
    assert!(!Aabb::player_at(cleared).intersects(block));
    // The minimal axis is vertical here; the fix must not wander sideways.
    assert_eq!(cleared.x, 0.5);
    assert_eq!(cleared.z, 0.5);
}

#[test]
fn depenetrate_refuses_displacement_beyond_the_bound() {
    // Deeply embedded in one huge box: every minimal translation alone
    // exceeds the provisional bound, so the probe must fail closed instead
    // of inventing a large teleport.
    let huge = Aabb::new(Vec3::new(-10.0, -10.0, -10.0), Vec3::new(10.0, 10.0, 10.0));
    assert_eq!(
        sim::depenetrate_player(
            Vec3::ZERO,
            sim::PLAYER_HEIGHT,
            &[huge],
            8,
            PROBE_MAX_DISPLACEMENT_BLOCKS,
        ),
        None,
    );
}

#[test]
fn depenetrate_reports_clear_when_no_collider_overlaps() {
    let elsewhere = Aabb::new(Vec3::new(50.0, 50.0, 50.0), Vec3::new(51.0, 51.0, 51.0));
    assert_eq!(
        sim::depenetrate_player(
            Vec3::ONE,
            sim::PLAYER_HEIGHT,
            &[elsewhere],
            8,
            PROBE_MAX_DISPLACEMENT_BLOCKS,
        ),
        Some(Vec3::ONE),
    );
    assert_eq!(
        sim::depenetrate_player(Vec3::ONE, sim::PLAYER_HEIGHT, &[], 8, 1.5),
        Some(Vec3::ONE)
    );
}
