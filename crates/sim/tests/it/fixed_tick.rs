use {
    sim::{
        Aabb, CollisionQuery, CollisionWorld, MovementInput, PlayerState, SimulationError,
        Simulator, Vec3, WorldQueryError,
    },
    simulation_clock::TICKS_PER_SECOND,
};

#[derive(Default)]
struct StaticWorld {
    boxes: Vec<Aabb>,
    fail: Option<WorldQueryError>,
}

impl StaticWorld {
    fn floor() -> Self {
        Self {
            boxes: vec![Aabb::new(
                Vec3::new(-16.0, 0.0, -16.0),
                Vec3::new(16.0, 1.0, 16.0),
            )],
            fail: None,
        }
    }
}

impl CollisionWorld for StaticWorld {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        if let Some(error) = &self.fail {
            return Err(error.clone());
        }
        Ok(CollisionQuery::synthetic(
            self.boxes
                .iter()
                .copied()
                .filter(|aabb| aabb.intersects(query))
                .collect(),
        ))
    }
}

fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= f64::from(f32::EPSILON) * expected.abs().max(1.0),
        "{actual} != {expected}"
    );
}

fn grounded_state(position: Vec3) -> PlayerState {
    let mut state = PlayerState::new(position);
    state.on_ground = true;
    state
}

#[test]
fn one_call_is_exactly_one_bedrock_tick_and_ground_gravity_is_post_move() {
    let world = StaticWorld::floor();
    let mut state = grounded_state(Vec3::new(0.0, 1.0, 0.0));

    let result = Simulator::default()
        .tick(&mut state, MovementInput::default(), &world)
        .unwrap();

    assert_eq!(TICKS_PER_SECOND, 20);
    assert_eq!(state.tick, 1);
    assert_eq!(result.movement, Vec3::ZERO);
    assert_eq!(state.position, Vec3::new(0.0, 1.0, 0.0));
    assert_close(state.velocity.y, -0.0784);
    assert!(state.on_ground);
}

#[test]
fn ground_acceleration_rounds_steering_before_retained_drag() {
    let world = StaticWorld::floor();
    let mut state = grounded_state(Vec3::new(0.0, 1.0, 0.0));
    let input = MovementInput {
        forward: 1.0,
        ..MovementInput::default()
    };

    let result = Simulator::default()
        .tick(&mut state, input, &world)
        .unwrap();

    assert_close(result.movement.z, 0.098_000_004_887_580_87);
    assert_close(state.position.z, 0.098_000_004_887_580_87);
    assert_close(state.velocity.z, 0.053_508_002_668_619_16);
    assert_close(state.velocity.y, -0.0784);
}

#[test]
fn sprint_jump_applies_vertical_and_yaw_forward_impulses_before_collision() {
    let world = StaticWorld::floor();
    let mut state = grounded_state(Vec3::new(0.0, 1.0, 0.0));
    let input = MovementInput {
        jumping: true,
        jump_pressed: true,
        sprinting: true,
        ..MovementInput::default()
    };

    let result = Simulator::default()
        .tick(&mut state, input, &world)
        .unwrap();

    assert_close(result.movement.y, 0.42);
    assert_close(result.movement.z, 0.2);
    assert_close(state.position.y, 1.42);
    assert_close(state.velocity.y, 0.3332);
    assert_close(state.velocity.z, 0.1092);
    assert!(!state.on_ground);
    assert_eq!(state.jump_delay, 9);
}

#[test]
fn collision_resolves_y_then_x_then_z_and_reports_each_clipped_axis() {
    let mut world = StaticWorld::floor();
    world.boxes.push(Aabb::new(
        Vec3::new(1.0, 0.0, -16.0),
        Vec3::new(2.0, 3.0, 16.0),
    ));
    let mut state = grounded_state(Vec3::new(0.5, 1.0, 0.0));
    state.velocity = Vec3::new(1.0, -0.2, 0.25);

    let result = Simulator::default()
        .tick(&mut state, MovementInput::default(), &world)
        .unwrap();

    assert_close(result.movement.x, 0.2);
    assert_close(result.movement.y, 0.0);
    assert_close(result.movement.z, 0.25);
    assert!(result.collisions.x);
    assert!(result.collisions.y);
    assert!(!result.collisions.z);
    assert_close(state.velocity.x, 0.0);
}

#[test]
fn grounded_horizontal_collision_steps_only_when_the_point_six_path_is_farther() {
    let mut world = StaticWorld::floor();
    world.boxes.push(Aabb::new(
        Vec3::new(-1.0, 1.0, 1.0),
        Vec3::new(1.0, 1.5, 2.0),
    ));
    let mut state = grounded_state(Vec3::new(0.0, 1.0, 0.5));
    state.velocity = Vec3::new(0.0, 0.0, 0.4);

    let result = Simulator::default()
        .tick(&mut state, MovementInput::default(), &world)
        .unwrap();

    assert_close(result.movement.y, 0.5);
    assert_close(result.movement.z, 0.4);
    assert_close(state.position.y, 1.5);
    assert_close(state.position.z, 0.9);
}

/// Builds a level floor and individually stacked cubes with no supporting ledge.
fn column_world() -> StaticWorld {
    let mut world = StaticWorld {
        boxes: vec![Aabb::new(
            Vec3::new(8.0, -61.0, -20.0),
            Vec3::new(14.0, -60.0, -10.0),
        )],
        fail: None,
    };
    for y in -60..-50 {
        world.boxes.push(Aabb::new(
            Vec3::new(11.0, f64::from(y), -16.0),
            Vec3::new(12.0, f64::from(y + 1), -15.0),
        ));
    }
    world
}

#[test]
fn jumping_against_a_column_returns_to_its_floor_across_block_seams() {
    let simulator = Simulator::default();
    for swap_axes in [false, true] {
        let transform = |v: Vec3| {
            if swap_axes {
                Vec3::new(v.z, v.y, v.x)
            } else {
                v
            }
        };
        let mut world = column_world();
        for bounds in &mut world.boxes {
            *bounds = Aabb::new(transform(bounds.min), transform(bounds.max));
        }
        let forward = MovementInput {
            forward: 1.0,
            yaw_degrees: if swap_axes { -90.0 } else { 0.0 },
            ..MovementInput::default()
        };
        for approach_ticks in [3, 20] {
            let mut state = grounded_state(transform(Vec3::new(11.5, -60.0, -17.5)));
            for _ in 0..approach_ticks {
                simulator.tick(&mut state, forward, &world).unwrap();
            }
            assert_eq!(state.position.y, -60.0);
            simulator
                .tick(
                    &mut state,
                    MovementInput {
                        jumping: true,
                        jump_pressed: true,
                        ..forward
                    },
                    &world,
                )
                .unwrap();
            let mut rose_above_seam = false;
            let mut replay = state.clone();
            for tick in 0..40 {
                simulator.tick(&mut state, forward, &world).unwrap();
                if tick == 10 {
                    replay = serde_json::from_slice(&serde_json::to_vec(&replay).unwrap()).unwrap();
                }
                simulator.tick(&mut replay, forward, &world).unwrap();
                assert_eq!(
                    replay, state,
                    "saved movement must retain collision contact"
                );
                rose_above_seam |= state.position.y > -59.0;
            }
            assert!(rose_above_seam, "the jump must cross a column block seam");
            assert_eq!(
                state.position.y, -60.0,
                "a column face cannot support the player"
            );
            assert!(state.on_ground);
        }
    }
}

#[test]
fn changing_pose_at_a_column_face_keeps_jumps_clear() {
    let world = column_world();
    let simulator = Simulator::default();
    let mut state = grounded_state(Vec3::new(11.5, -60.0, -17.5));
    let forward = MovementInput {
        forward: 1.0,
        ..MovementInput::default()
    };
    for _ in 0..20 {
        simulator.tick(&mut state, forward, &world).unwrap();
    }
    simulator
        .tick(
            &mut state,
            MovementInput {
                sneaking: true,
                ..forward
            },
            &world,
        )
        .unwrap();
    simulator.tick(&mut state, forward, &world).unwrap();
    simulator
        .tick(
            &mut state,
            MovementInput {
                jumping: true,
                jump_pressed: true,
                ..forward
            },
            &world,
        )
        .unwrap();
    assert!(state.position.y > -60.0);
    assert!(!state.on_ground);
}

#[test]
fn a_position_correction_discards_the_previous_column_contact() {
    let world = column_world();
    let simulator = Simulator::default();
    let mut state = grounded_state(Vec3::new(11.5, -60.0, -17.5));
    for _ in 0..20 {
        simulator
            .tick(
                &mut state,
                MovementInput {
                    forward: 1.0,
                    ..MovementInput::default()
                },
                &world,
            )
            .unwrap();
    }
    state.position = Vec3::new(9.5, -60.0, -18.5);
    state.velocity = Vec3::ZERO;
    simulator
        .tick(&mut state, MovementInput::default(), &world)
        .unwrap();
    assert_eq!(state.position, Vec3::new(9.5, -60.0, -18.5));
}

#[test]
fn world_query_failure_is_transactional_and_does_not_advance_tick() {
    let world = StaticWorld {
        boxes: Vec::new(),
        fail: Some(WorldQueryError::UnloadedChunk(world::ChunkKey::new(
            0, 2, 3,
        ))),
    };
    let mut state = grounded_state(Vec3::new(32.0, 1.0, 48.0));
    let before = state.clone();

    assert_eq!(
        Simulator::default().tick(&mut state, MovementInput::default(), &world),
        Err(SimulationError::World(WorldQueryError::UnloadedChunk(
            world::ChunkKey::new(0, 2, 3)
        )))
    );
    assert_eq!(state, before);
}

fn assert_state_bits_eq(actual: &PlayerState, expected: &PlayerState) {
    assert_eq!(actual.tick, expected.tick);
    for (actual, expected) in [
        (actual.position, expected.position),
        (actual.velocity, expected.velocity),
        (actual.movement, expected.movement),
    ] {
        assert_eq!(actual.x.to_bits(), expected.x.to_bits());
        assert_eq!(actual.y.to_bits(), expected.y.to_bits());
        assert_eq!(actual.z.to_bits(), expected.z.to_bits());
    }
    assert_eq!(actual.on_ground, expected.on_ground);
    assert_eq!(actual.jump_delay, expected.jump_delay);
}

struct PanicWorld;

impl CollisionWorld for PanicWorld {
    fn collision_boxes(&self, _query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        panic!("invalid simulation data must be rejected before a world query")
    }
}

#[test]
fn non_finite_state_and_input_are_rejected_transactionally_before_world_access() {
    let simulator = Simulator::default();
    let initial = PlayerState::new(Vec3::new(0.0, 1.0, 0.0));

    let mut invalid_states = [initial.clone(), initial.clone(), initial.clone()];
    invalid_states[0].position.x = f64::NAN;
    invalid_states[1].velocity.y = f64::INFINITY;
    invalid_states[2].movement.z = f64::NEG_INFINITY;
    for mut state in invalid_states {
        let before = state.clone();
        assert!(matches!(
            simulator.tick(&mut state, MovementInput::default(), &PanicWorld),
            Err(SimulationError::NonFiniteState { .. })
        ));
        assert_state_bits_eq(&state, &before);
    }

    for input in [
        MovementInput {
            strafe: f64::NAN,
            ..MovementInput::default()
        },
        MovementInput {
            forward: f64::INFINITY,
            ..MovementInput::default()
        },
        MovementInput {
            yaw_degrees: f64::NEG_INFINITY,
            ..MovementInput::default()
        },
    ] {
        let mut state = initial.clone();
        let before = state.clone();
        assert!(matches!(
            simulator.tick(&mut state, input, &PanicWorld),
            Err(SimulationError::NonFiniteInput { .. })
        ));
        assert_eq!(state, before);
    }

    for movement_speed in [f64::NAN, f64::INFINITY, -0.01] {
        let mut state = initial.clone();
        let before = state.clone();
        assert_eq!(
            simulator.tick(
                &mut state,
                MovementInput {
                    movement_speed: Some(movement_speed),
                    ..MovementInput::default()
                },
                &PanicWorld,
            ),
            Err(SimulationError::InvalidMovementSpeed)
        );
        assert_eq!(state, before);
    }
}

#[test]
fn out_of_range_position_is_rejected_transactionally_before_world_access() {
    let edge = f64::from(i32::MAX);
    for position in [
        Vec3::new(edge, 0.0, 0.0),
        Vec3::new(-edge, 0.0, 0.0),
        Vec3::new(0.0, edge, 0.0),
        Vec3::new(0.0, -edge, 0.0),
        Vec3::new(0.0, 0.0, edge),
        Vec3::new(0.0, 0.0, -edge),
    ] {
        let mut state = PlayerState::new(position);
        let before = state.clone();

        assert_eq!(
            Simulator::default().tick(&mut state, MovementInput::default(), &PanicWorld),
            Err(SimulationError::World(
                WorldQueryError::CoordinateOutOfRange
            ))
        );
        assert_eq!(state, before);
    }
}

#[test]
fn finite_out_of_range_position_is_rejected_before_aabb_arithmetic() {
    let mut state = PlayerState::new(Vec3::new(f64::MAX, 1.0, 0.0));
    let before = state.clone();

    assert_eq!(
        Simulator::default().tick(&mut state, MovementInput::default(), &PanicWorld),
        Err(SimulationError::World(
            WorldQueryError::CoordinateOutOfRange
        ))
    );
    assert_eq!(state, before);
}
