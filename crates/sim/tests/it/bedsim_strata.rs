//! Movement strata whose contract is fixed by the pinned `bedsim v0.1.3`
//! reference simulator rather than by a Cinnabar-local inference.
//!
//! Every expectation below cites the exact reference behaviour it ports so a
//! reviewer can re-derive it without rerunning the generator.

use sim::{
    Aabb, AxisCollisions, BlockPhysicsFacts, BlockPhysicsFlags, BlockPhysicsSample, CollisionQuery,
    CollisionWorld, MovementInput, PlayerState, Simulator, SurfaceResponse, Vec3, WorldQueryError,
};

#[derive(Clone, Copy)]
struct StrataWorld {
    facts: BlockPhysicsFacts,
    floor: bool,
}

impl CollisionWorld for StrataWorld {
    /// Assigns the homogeneous floor's known material to each fixture collider.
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
        let floor = Aabb::new(Vec3::new(-8.0, 0.0, -8.0), Vec3::new(8.0, 1.0, 8.0));
        Ok(CollisionQuery::synthetic(
            (self.floor && floor.intersects(query))
                .then_some(floor)
                .into_iter()
                .collect(),
        ))
    }

    fn block_physics(&self, _block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        Ok(BlockPhysicsSample {
            layers: Box::new([self.facts]),
            identity: CollisionQuery::synthetic(()).identity,
        })
    }
}

fn world(flags: BlockPhysicsFlags, response: SurfaceResponse, floor: bool) -> StrataWorld {
    StrataWorld {
        facts: BlockPhysicsFacts {
            friction: 0.6,
            horizontal_speed_factor: 1.0,
            vertical_speed_factor: 1.0,
            fluid_height_blocks: 0.0,
            flags,
            surface_response: response,
        },
        floor,
    }
}

/// `bedsim v0.1.3` climbs on the previous tick's horizontal collision. Vanilla instead leaves the
/// climb speed in the velocity after the colliding move, so the retained axes add nothing and a
/// fall keeps its descent limit.
#[test]
fn a_retained_horizontal_collision_does_not_climb_a_ladder_by_itself() {
    let ladder = world(BlockPhysicsFlags::CLIMBABLE, SurfaceResponse::None, false);
    for (x, z) in [(false, false), (true, false), (false, true)] {
        let mut state = PlayerState::new(Vec3::new(0.5, 1.0, 0.5));
        state.velocity.y = -1.0;
        state.collisions = AxisCollisions { x, y: false, z };
        let tick = Simulator::default()
            .tick(&mut state, MovementInput::default(), &ladder)
            .unwrap();
        assert!(tick.environment.on_climbable);
        assert_eq!(tick.movement.y as f32, -0.2_f32);
    }
}

/// A tick's resolved axis collisions survive into the next tick.
#[test]
fn resolved_axis_collisions_are_retained_for_the_next_tick() {
    let solid = world(BlockPhysicsFlags::default(), SurfaceResponse::None, true);
    let mut state = PlayerState::new(Vec3::new(0.0, 1.6, 0.0));
    state.velocity.y = -1.0;
    let tick = Simulator::default()
        .tick(&mut state, MovementInput::default(), &solid)
        .unwrap();
    assert!(tick.collisions.y);
    assert_eq!(state.collisions, tick.collisions);
}

/// The same reference function refuses to damp while sneaking
/// (`!state.Sneaking` at entry and `!state.PressingSneak` inside).
///
/// Comparing against an otherwise identical ordinary surface isolates the slime
/// stratum exactly: sneak edge clipping applies to both, so any difference at
/// all would be the walk damping leaking through.
#[test]
fn sneaking_on_slime_does_not_damp_horizontal_velocity() {
    let sneak = MovementInput {
        sneaking: true,
        ..MovementInput::default()
    };
    let mut slime_state = PlayerState::new(Vec3::new(0.0, 1.0, 0.0));
    slime_state.on_ground = true;
    slime_state.velocity = Vec3::new(0.3, 0.0, 0.3);
    let slime = Simulator::default()
        .tick(
            &mut slime_state,
            sneak,
            &world(BlockPhysicsFlags::default(), SurfaceResponse::Slime, true),
        )
        .unwrap();

    let mut plain_state = PlayerState::new(Vec3::new(0.0, 1.0, 0.0));
    plain_state.on_ground = true;
    plain_state.velocity = Vec3::new(0.3, 0.0, 0.3);
    let plain = Simulator::default()
        .tick(
            &mut plain_state,
            sneak,
            &world(BlockPhysicsFlags::default(), SurfaceResponse::None, true),
        )
        .unwrap();

    assert_eq!(slime.movement, plain.movement);
    assert_eq!(slime_state.velocity, plain_state.velocity);
}

/// `bedsim v0.1.3` `landOnBlock` returns a zeroed vertical velocity whenever
/// `state.PressingSneak` is set, for *every* surface. The bed arm previously
/// ignored sneaking and bounced the player anyway.
#[test]
fn sneaking_suppresses_the_bed_bounce() {
    let bed = world(BlockPhysicsFlags::default(), SurfaceResponse::Bed, true);
    let mut state = PlayerState::new(Vec3::new(0.0, 1.2, 0.0));
    state.velocity.y = -0.7;
    let tick = Simulator::default()
        .tick(
            &mut state,
            MovementInput {
                sneaking: true,
                ..MovementInput::default()
            },
            &bed,
        )
        .unwrap();
    assert!(tick.collisions.y);
    let expected = (0.0 - 0.08) * 0.98;
    assert!(
        (state.velocity.y - expected).abs() <= f64::from(f32::EPSILON),
        "sneaking must suppress the bed bounce exactly: expected {expected}, got {}",
        state.velocity.y
    );
}

/// `bedsim v0.1.3` `landOnBlock` snaps a slime rebound smaller than `1e-4`
/// straight to zero so a grazing landing cannot leave residual jitter.
#[test]
fn a_negligible_slime_rebound_snaps_to_zero() {
    let slime = world(BlockPhysicsFlags::default(), SurfaceResponse::Slime, true);
    // The descent must be large enough to register a resolved Y collision
    // (>= 1e-5) yet small enough that the mirrored rebound stays under 1e-4.
    let mut state = PlayerState::new(Vec3::new(0.0, 1.0, 0.0));
    state.velocity.y = -5.0e-5;
    let tick = Simulator::default()
        .tick(&mut state, MovementInput::default(), &slime)
        .unwrap();
    assert!(tick.collisions.y);
    assert_eq!(
        tick.velocity.y,
        f64::from(-0.08_f32 * 0.98_f32),
        "a sub-1e-4 rebound must be zeroed before gravity, got {}",
        tick.velocity.y
    );
}
