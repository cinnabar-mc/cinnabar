use sim::{
    Aabb, BlockPhysicsFacts, BlockPhysicsFlags, BlockPhysicsSample, CollisionQuery, CollisionWorld,
    MovementInput, MovementMode, PlayerState, Simulator, SurfaceResponse, Vec3, VerticalPhysics,
    WorldQueryError,
};

struct Room {
    boxes: Vec<Aabb>,
    surface: SurfaceResponse,
}

impl CollisionWorld for Room {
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
                    block: Some([0, 0, 0]),
                    runtime_id: None,
                    cell_has_scaffolding: None,
                })
                .collect(),
            identity: boxes.identity,
        })
    }

    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(
            self.boxes
                .iter()
                .copied()
                .filter(|shape| shape.intersects(query))
                .collect(),
        ))
    }

    fn block_physics(&self, _block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        Ok(BlockPhysicsSample {
            layers: Box::new([BlockPhysicsFacts {
                friction: 0.6,
                horizontal_speed_factor: 1.0,
                vertical_speed_factor: 1.0,
                fluid_height_blocks: 0.0,
                flags: BlockPhysicsFlags::default(),
                surface_response: self.surface,
            }]),
            identity: CollisionQuery::synthetic(()).identity,
        })
    }
}

fn floor() -> Aabb {
    Aabb::new(Vec3::new(-8.0, 0.0, -8.0), Vec3::new(8.0, 1.0, 8.0))
}

fn velocity_after(
    boxes: Vec<Aabb>,
    surface: SurfaceResponse,
    start: (Vec3, Vec3, bool),
    input: MovementInput,
) -> Vec3 {
    let (position, velocity, on_ground) = start;
    let mut state = PlayerState::new(position);
    state.velocity = velocity;
    state.on_ground = on_ground;
    Simulator::default()
        .tick(&mut state, input, &Room { boxes, surface })
        .unwrap();
    state.velocity
}

fn drag(physics: VerticalPhysics, on_ground: bool, mode: MovementMode) -> f32 {
    let velocity = velocity_after(
        vec![floor()],
        SurfaceResponse::None,
        (
            Vec3::new(0.0, if on_ground { 1.0 } else { 3.0 }, 0.0),
            Vec3::new(0.5, 0.0, 0.0),
            on_ground,
        ),
        MovementInput {
            mode,
            forward: 1.0,
            fly_speed: Some(0.0),
            movement_speed: Some(0.0),
            vertical_physics: physics,
            yaw_degrees: 0.0,
            ..MovementInput::default()
        },
    );
    velocity.x as f32
}

#[test]
fn modifiers_scale_the_horizontal_drag_of_each_travel() {
    let modified = VerticalPhysics {
        friction_modifier: Some(0.5),
        air_drag_modifier: Some(2.0),
        ..VerticalPhysics::default()
    };
    let air = 1.0 - (1.0 - 0.91_f32) * 2.0;
    let ground = 1.0 - (1.0 - 0.6_f32) * 0.5;
    assert_eq!(
        drag(modified, true, MovementMode::Walking),
        0.5 * (ground * air)
    );
    assert_eq!(drag(modified, false, MovementMode::Walking), 0.5 * air);
    assert_eq!(drag(modified, false, MovementMode::Flying), 0.5 * air);
    for (friction, retained) in [(-1.0, 0.91_f32), (100.0, 0.0)] {
        let clamped = VerticalPhysics {
            friction_modifier: Some(friction),
            ..VerticalPhysics::default()
        };
        assert_eq!(drag(clamped, true, MovementMode::Walking), 0.5 * retained);
    }
}

#[test]
fn legacy_friction_multiplies_the_retained_speed() {
    let legacy = VerticalPhysics {
        legacy_friction: true,
        friction_modifier: Some(0.5),
        air_drag_modifier: Some(2.0),
        ..VerticalPhysics::default()
    };
    assert_eq!(
        drag(legacy, true, MovementMode::Walking),
        0.5 * (0.6_f32 * 0.5 * 0.91)
    );
    assert_eq!(
        drag(legacy, false, MovementMode::Walking),
        0.5 * (0.5_f32 * 0.91)
    );
}

fn bouncy(bounciness: f64) -> MovementInput {
    MovementInput {
        vertical_physics: VerticalPhysics {
            bounciness: Some(bounciness),
            has_gravity: false,
            ..VerticalPhysics::default()
        },
        ..MovementInput::default()
    }
}

#[test]
fn bounciness_reflects_every_collided_axis_unless_sneaking() {
    let wall = Aabb::new(Vec3::new(0.5, -8.0, -8.0), Vec3::new(2.0, 8.0, 8.0));
    let ceiling = Aabb::new(Vec3::new(-8.0, 5.0, -8.0), Vec3::new(8.0, 6.0, 8.0));
    let start = (Vec3::new(0.1, 3.1, 0.0), Vec3::new(0.4, 0.5, 0.0), false);
    let hit = |input| velocity_after(vec![wall, ceiling], SurfaceResponse::None, start, input);
    let bounced = hit(bouncy(0.5));
    assert_eq!(bounced.x as f32, -0.4_f32 * 0.5 * 0.91);
    assert_eq!(bounced.y as f32, -0.25);
    let sneaking = hit(MovementInput {
        sneaking: true,
        ..bouncy(0.5)
    });
    assert_eq!([sneaking.x, sneaking.y], [0.0, 0.0]);
}

/// The rest of the tick's gravity pulls the way the body moved before it hit, so a ceiling's
/// share points up.
#[test]
fn a_ceiling_bounce_keeps_the_gravity_left_after_the_impact() {
    let ceiling = Aabb::new(Vec3::new(-8.0, 5.0, -8.0), Vec3::new(8.0, 6.0, 8.0));
    let start = (Vec3::new(0.0, 3.1, 0.0), Vec3::new(0.0, 0.42, 0.0), false);
    let bounce = |sneaking| {
        let input = MovementInput {
            sneaking,
            vertical_physics: VerticalPhysics {
                bounciness: Some(0.5),
                ..VerticalPhysics::default()
            },
            ..MovementInput::default()
        };
        velocity_after(vec![ceiling], SurfaceResponse::None, start, input).y as f32
    };
    let (speed, gravity) = (0.42_f32, 0.08_f32);
    let travel = 5.0_f32 - (3.1_f32 + 1.8_f32);
    let impact_speed = ((gravity + gravity) * travel + speed * speed).sqrt();
    let impact_time = ((speed - impact_speed) / gravity).abs();
    let expected = (speed * -0.5 + gravity * (1.0 - impact_time)) * 0.98;
    assert_eq!(bounce(false), expected);
    assert_eq!(bounce(true), -0.08_f32 * 0.98, "sneaking stops the bounce");
}

#[test]
fn the_higher_of_block_and_actor_rebound_wins() {
    let land = |surface, speed, bounciness| {
        velocity_after(
            vec![floor()],
            surface,
            (Vec3::new(0.0, 1.05, 0.0), Vec3::new(0.0, speed, 0.0), false),
            bouncy(bounciness),
        )
        .y as f32
    };
    assert_eq!(land(SurfaceResponse::None, -0.5, 0.5), 0.25);
    assert_eq!(land(SurfaceResponse::None, -0.07, 0.5), 0.0);
    assert_eq!(land(SurfaceResponse::Bed, -0.5, 0.5), 0.375);
    assert_eq!(land(SurfaceResponse::Bed, -0.5, 1.0), 0.5);
    assert_eq!(land(SurfaceResponse::Slime, -0.5, 0.5), 0.5);
    assert_eq!(land(SurfaceResponse::Honey, -0.5, 0.5), 0.0);
}

#[test]
fn extreme_legacy_friction_keeps_the_velocity_finite() {
    let mut state = PlayerState::new(Vec3::new(0.0, 3.0, 0.0));
    state.velocity = Vec3::new(10.0, 0.0, -10.0);
    let input = MovementInput {
        vertical_physics: VerticalPhysics {
            legacy_friction: true,
            friction_modifier: Some(f64::from(f32::MAX)),
            has_gravity: false,
            ..VerticalPhysics::default()
        },
        ..MovementInput::default()
    };
    let world = Room {
        boxes: Vec::new(),
        surface: SurfaceResponse::None,
    };
    for _ in 0..3 {
        let result = Simulator::default()
            .tick(&mut state, input, &world)
            .unwrap();
        for velocity in [state.velocity, result.velocity] {
            assert!(velocity.is_finite(), "{velocity:?}");
        }
    }
}
