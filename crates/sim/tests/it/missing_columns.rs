//! Collisions while a column near the player has not arrived.

use sim::{
    Aabb, BlockPhysicsFacts, BlockPhysicsFlags, BlockPhysicsSample, CollisionQuery, CollisionWorld,
    MovementInput, PlayerState, Simulator, SurfaceResponse, Vec3, WorldQueryError,
};

/// A slime floor below Y=1 and a wall from X=2, optionally with a missing column close by.
struct Shore {
    missing: bool,
}

impl CollisionWorld for Shore {
    fn is_near_absent_column(&self, _volume: Aabb) -> bool {
        self.missing
    }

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
        let wall = Aabb::new(Vec3::new(2.0, 1.0, -8.0), Vec3::new(3.0, 9.0, 8.0));
        Ok(CollisionQuery::synthetic(
            [floor, wall]
                .into_iter()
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
                surface_response: SurfaceResponse::Slime,
            }]),
            identity: CollisionQuery::synthetic(()).identity,
        })
    }
}

fn moved(missing: bool, position: Vec3, velocity: Vec3) -> PlayerState {
    let mut state = PlayerState::new(position);
    state.velocity = velocity;
    Simulator::default()
        .tick(&mut state, MovementInput::default(), &Shore { missing })
        .unwrap();
    state
}

#[test]
fn a_wall_leaves_the_horizontal_speed_while_a_near_column_is_missing() {
    let beside_the_wall = Vec3::new(1.6, 4.0, 0.0);
    let velocity = Vec3::new(0.5, 0.0, 0.0);
    let stopped = moved(false, beside_the_wall, velocity);
    let kept = moved(true, beside_the_wall, velocity);
    assert_eq!(stopped.position, kept.position);
    assert!(stopped.collisions.x && kept.collisions.x);
    assert_eq!(stopped.velocity.x, 0.0);
    assert!(kept.velocity.x > 0.4, "{:?}", kept.velocity);
}

#[test]
fn slime_does_not_bounce_while_a_near_column_is_missing() {
    let above_the_floor = Vec3::new(0.0, 1.2, 0.0);
    let velocity = Vec3::new(0.0, -0.8, 0.0);
    let bounced = moved(false, above_the_floor, velocity);
    let landed = moved(true, above_the_floor, velocity);
    assert!(bounced.on_ground && landed.on_ground);
    assert!(bounced.velocity.y > 0.5, "{:?}", bounced.velocity);
    assert!(landed.velocity.y <= 0.0, "{:?}", landed.velocity);
}
