//! Vanilla's limits on one tick's movement. Derived cases, not captured trajectories.

use sim::{
    Aabb, BlockPhysicsFacts, BlockPhysicsFlags, BlockPhysicsSample, CollisionQuery, CollisionWorld,
    MovementInput, MovementMode, PlayerState, Simulator, SurfaceResponse, TickResult, Vec3,
    WorldQueryError,
};

struct Boxes {
    boxes: Vec<Aabb>,
    surface: SurfaceResponse,
}

impl Boxes {
    fn new(boxes: Vec<Aabb>) -> Self {
        Self {
            boxes,
            surface: SurfaceResponse::None,
        }
    }
}

impl CollisionWorld for Boxes {
    fn collision_boxes_with_provenance(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<Vec<sim::ProvenancedCollider>>, WorldQueryError> {
        let boxes = self.collision_boxes(query)?;
        Ok(CollisionQuery {
            value: boxes
                .value
                .into_iter()
                .map(|aabb| sim::ProvenancedCollider {
                    aabb,
                    block: Some([0, -1, 0]),
                    runtime_id: None,
                    cell_has_scaffolding: None,
                })
                .collect(),
            identity: boxes.identity,
        })
    }

    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let hits = self.boxes.iter().copied();
        Ok(CollisionQuery::synthetic(
            hits.filter(|shape| shape.intersects(query)).collect(),
        ))
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        let floor = block[1] < 0;
        Ok(BlockPhysicsSample {
            layers: Box::new([BlockPhysicsFacts {
                friction: 0.6,
                horizontal_speed_factor: 1.0,
                vertical_speed_factor: 1.0,
                fluid_height_blocks: 0.0,
                flags: if floor {
                    BlockPhysicsFlags::default()
                } else {
                    BlockPhysicsFlags::PASSABLE
                },
                surface_response: if floor {
                    self.surface
                } else {
                    SurfaceResponse::None
                },
            }]),
            identity: CollisionQuery::synthetic(()).identity,
        })
    }
}

fn tick(world: &Boxes, start: Vec3, velocity: Vec3) -> TickResult {
    let mut state = PlayerState::new(start);
    state.velocity = velocity;
    Simulator::default()
        .tick(&mut state, MovementInput::default(), world)
        .unwrap()
}

#[test]
fn long_moves_shorten_to_sixteen_blocks_without_slowing_the_player() {
    let start = Vec3::new(0.5, 100.0, 0.5);
    let output = tick(&Boxes::new(Vec::new()), start, Vec3::new(20.0, -5.0, 13.0));
    let bits = |axis: f64| (axis as f32).to_bits();
    assert_eq!(
        [
            bits(output.movement.x),
            bits(output.movement.y),
            bits(output.movement.z)
        ],
        [0x4152_137e, 0xc052_137e, 0x4108_8cab]
    );
    assert_eq!(output.velocity.x, f64::from(20.0_f32 * 0.91_f32));
    assert_eq!(output.velocity.z, f64::from(13.0_f32 * 0.91_f32));
    assert!(output.velocity.y < -4.9);
    assert_eq!(output.collisions, sim::AxisCollisions::default());
}

#[test]
fn a_move_of_exactly_sixteen_blocks_is_not_shortened() {
    let start = Vec3::new(0.5, 100.0, 0.5);
    let output = tick(&Boxes::new(Vec::new()), start, Vec3::new(0.0, 0.0, 16.0));
    assert_eq!(output.movement.z, 16.0);
}

#[test]
fn one_axis_past_five_hundred_blocks_cancels_the_whole_move() {
    let start = Vec3::new(0.5, 100.0, 0.5);
    let output = tick(&Boxes::new(Vec::new()), start, Vec3::new(500.5, 0.0, 1.0));
    assert_eq!(output.position, start);
    assert_eq!(output.velocity.x, f64::from(500.5_f32 * 0.91_f32));
    assert_eq!(output.velocity.z, f64::from(0.91_f32));

    let output = tick(&Boxes::new(Vec::new()), start, Vec3::new(500.0, 0.0, 0.0));
    assert_eq!(output.movement.x, 16.0);
}

#[test]
fn flight_shares_the_move_limits() {
    let mut state = PlayerState::new(Vec3::new(0.5, 100.0, 0.5));
    state.velocity.x = 30.0;
    let input = MovementInput {
        mode: MovementMode::Flying,
        ..Default::default()
    };
    let output = Simulator::default()
        .tick(&mut state, input, &Boxes::new(Vec::new()))
        .unwrap();
    assert_eq!(output.movement.x, 16.0);
    assert!(output.velocity.x > 16.0);
}

#[test]
fn slime_returns_the_full_speed_of_a_shortened_fall() {
    let floor = Aabb::new(Vec3::new(-8.0, -1.0, -8.0), Vec3::new(8.0, 0.0, 8.0));
    let world = Boxes {
        boxes: vec![floor],
        surface: SurfaceResponse::Slime,
    };
    let output = tick(&world, Vec3::new(0.5, 3.0, 0.5), Vec3::new(0.0, -20.0, 0.0));
    assert_eq!(output.movement.y, -3.0);
    assert!(output.velocity.y > 19.0);
}

#[test]
fn boxes_without_thickness_do_not_collide() {
    let sheet = Aabb::new(Vec3::new(-8.0, 64.0, -8.0), Vec3::new(8.0, 64.0, 8.0));
    let start = Vec3::new(0.5, 64.05, 0.5);
    let output = tick(&Boxes::new(vec![sheet]), start, Vec3::new(0.0, -0.2, 0.0));
    assert!(output.position.y < 64.0);
    assert!(!output.on_ground);

    let pane = Aabb::new(Vec3::new(1.0, 60.0, -8.0), Vec3::new(1.0, 70.0, 8.0));
    let output = tick(&Boxes::new(vec![pane]), start, Vec3::new(1.0, 0.0, 0.0));
    assert!(!output.collisions.x);
}

#[test]
fn only_a_held_sneak_control_guards_an_edge() {
    let floor = Aabb::new(Vec3::new(-8.0, 63.0, -8.0), Vec3::new(1.0, 64.0, 8.0));
    let world = Boxes::new(vec![floor]);
    for (mode, sneaking, sneak_control, guarded) in [
        (MovementMode::Walking, true, Some(true), true),
        (MovementMode::Walking, true, Some(false), false),
        (MovementMode::Walking, false, Some(true), true),
        (MovementMode::Crawling, false, Some(true), true),
        (MovementMode::Flying, false, Some(true), true),
        (MovementMode::Flying, false, Some(false), false),
    ] {
        let mut state = PlayerState::new(Vec3::new(0.9, 64.0, 0.5));
        state.on_ground = true;
        state.velocity.x = 0.6;
        let input = MovementInput {
            mode,
            sneaking,
            sneak_control,
            ..MovementInput::default()
        };
        let output = Simulator::default()
            .tick(&mut state, input, &world)
            .unwrap();
        assert_eq!(
            output.position.x < 1.3,
            guarded,
            "{mode:?}, sneaking {sneaking}, control {sneak_control:?}: {:?}",
            output.position
        );
    }
}

/// A request that is not a number stays put like one past the limit instead of failing the tick.
#[test]
fn requests_that_are_not_numbers_do_not_move() {
    let start = Vec3::new(0.5, 100.0, 0.5);
    let sprint = MovementInput {
        forward: 1.0,
        sprinting: true,
        movement_speed: Some(f64::MAX),
        yaw_degrees: 45.0,
        ..MovementInput::default()
    };
    let glide = MovementInput {
        mode: MovementMode::Gliding,
        yaw_degrees: 45.0,
        ..MovementInput::default()
    };
    let world = Boxes::new(Vec::new());
    for (input, on_ground, velocity) in [
        (sprint, true, Vec3::ZERO),
        (glide, false, Vec3::new(1e30, -1e30, -1e30)),
        (glide, false, Vec3::new(f64::from(f32::MAX), -0.5, 0.0)),
    ] {
        let mut state = PlayerState::new(start);
        state.on_ground = on_ground;
        state.velocity = velocity;
        for tick in 0..3 {
            let output = Simulator::default().tick(&mut state, input, &world);
            let output = output.unwrap_or_else(|error| panic!("{:?}: {error}", input.mode));
            assert!(output.velocity.is_finite(), "{:?}", output.velocity);
            assert!(output.position.is_finite(), "{:?}", output.position);
            if tick == 0 {
                assert_eq!(output.movement, Vec3::ZERO, "{:?}", input.mode);
            }
        }
    }
}
