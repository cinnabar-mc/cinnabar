//! What the blocks a steered boat is inside do to its motion.

use std::collections::BTreeMap;

use sim::{
    Aabb, BlockPhysicsFacts, BlockPhysicsFlags, BlockPhysicsSample, BoatBody, BoatBuoyancy,
    BoatState, CollisionQuery, CollisionWorld, SurfaceResponse, WorldQueryError, tick_boat,
};

const OAK: BoatBody = BoatBody {
    width: 1.4,
    height: 0.455,
    height_offset: 0.375,
};
const START: [f32; 3] = [8.5, 10.4, 8.5];
const VELOCITY: [f32; 3] = [0.1, -0.2, 0.05];
/// A cell the boat is inside, away from the one that decides its momentum and buoyancy.
const SIDE: [i32; 3] = [7, 10, 8];
const OTHER_SIDE: [i32; 3] = [9, 10, 8];

/// Blocks without collision in open air.
#[derive(Default)]
struct Blocks(BTreeMap<[i32; 3], BlockPhysicsFacts>);

impl CollisionWorld for Blocks {
    fn collision_boxes(&self, _: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(Vec::new()))
    }

    fn primary_is_air(
        &self,
        block: [i32; 3],
    ) -> Result<Option<CollisionQuery<bool>>, WorldQueryError> {
        Ok(Some(CollisionQuery::synthetic(
            !self.0.contains_key(&block),
        )))
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        let air = facts(BlockPhysicsFlags::PASSABLE, SurfaceResponse::None, 1.0);
        Ok(BlockPhysicsSample {
            layers: Box::new([self.0.get(&block).copied().unwrap_or(air)]),
            identity: CollisionQuery::synthetic(()).identity,
        })
    }
}

/// Physics stops at the eastern chunk boundary and has no palette material lookup.
struct PhysicsOnly<'a>(&'a Blocks);

impl CollisionWorld for PhysicsOnly<'_> {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        self.0.collision_boxes(query)
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        if block[0] >= 16 {
            return Err(WorldQueryError::UnloadedChunk(world::ChunkKey::new(
                0, 1, 0,
            )));
        }
        self.0.block_physics(block)
    }
}

fn facts(
    flags: BlockPhysicsFlags,
    surface_response: SurfaceResponse,
    speed_factor: f64,
) -> BlockPhysicsFacts {
    BlockPhysicsFacts {
        friction: 0.6,
        horizontal_speed_factor: speed_factor,
        vertical_speed_factor: speed_factor,
        fluid_height_blocks: 0.0,
        flags,
        surface_response,
    }
}

fn surface(surface_response: SurfaceResponse) -> BlockPhysicsFacts {
    facts(BlockPhysicsFlags::default(), surface_response, 1.0)
}

fn step(world: &impl CollisionWorld, state: &BoatState) -> BoatState {
    let live = BoatBuoyancy::Live { wave_draw: 1.0 };
    tick_boat(world, state, [0.0; 2], live).unwrap().state
}

/// The velocity after one airborne tick that starts with [`VELOCITY`].
fn velocity_inside<const N: usize>(blocks: [([i32; 3], BlockPhysicsFacts); N]) -> [f32; 3] {
    let mut boat = BoatState::at_rest(OAK, START, 0.0);
    boat.velocity = VELOCITY;
    step(&Blocks(blocks.into()), &boat).velocity
}

/// [`VELOCITY`] changed by the blocks, then by gravity.
fn fallen([x, y, z]: [f32; 3]) -> [f32; 3] {
    [x, (y - 0.04) * 0.98, z]
}

#[test]
fn honey_slows_a_boat_once_per_cell() {
    let honey = surface(SurfaceResponse::Honey);
    let [x, y, z] = VELOCITY;
    assert_eq!(velocity_inside([]), fallen(VELOCITY));
    assert_eq!(
        velocity_inside([(SIDE, honey)]),
        fallen([x * 0.4, -0.12, z * 0.4])
    );
    assert_eq!(
        velocity_inside([(SIDE, honey), (OTHER_SIDE, honey)]),
        fallen([x * 0.4 * 0.4, y.max(-0.12), z * 0.4 * 0.4])
    );
}

#[test]
fn honey_at_the_chunk_edge_does_not_probe_water_outside_the_hull() {
    let blocks = Blocks([([14, 10, 8], surface(SurfaceResponse::Honey))].into());
    let mut boat = BoatState::at_rest(OAK, [15.3, START[1], START[2]], 0.0);
    assert_eq!(boat.collision_box().max.x, 16.0);
    boat.velocity = [-0.1, -0.2, 0.0];
    let next = step(&PhysicsOnly(&blocks), &boat);
    assert_eq!(next.velocity, fallen([-0.1 * 0.4, -0.12, 0.0]));
}

#[test]
fn lily_pads_halve_the_speed_of_a_boat_after_honey() {
    let [x, y, z] = VELOCITY;
    let lily_pad = surface(SurfaceResponse::LilyPad);
    assert_eq!(
        velocity_inside([(SIDE, lily_pad)]),
        fallen([x * 0.5, y * 0.5, z * 0.5])
    );
    assert_eq!(
        velocity_inside([
            (SIDE, lily_pad),
            (OTHER_SIDE, surface(SurfaceResponse::Honey))
        ]),
        fallen([x * 0.4 * 0.5, -0.12 * 0.5, z * 0.4 * 0.5])
    );
}

#[test]
fn bubble_columns_push_a_boat_only_below_their_top() {
    let column = |response: SurfaceResponse| facts(BlockPhysicsFlags::WATER, response, 1.0);
    let above = [SIDE[0], SIDE[1] + 1, SIDE[2]];
    let [x, y, z] = VELOCITY;
    for (response, pushed) in [
        (SurfaceResponse::BubbleUp, y + 0.06),
        (SurfaceResponse::BubbleDown, y - 0.03),
    ] {
        let block = column(response);
        assert_eq!(velocity_inside([(SIDE, block)]), fallen(VELOCITY));
        assert_eq!(
            velocity_inside([(SIDE, block), (above, block)]),
            fallen([x, pushed, z])
        );
    }
}

#[test]
fn bubbles_require_water_and_a_non_air_block_above_even_without_material_ids() {
    let column = facts(BlockPhysicsFlags::WATER, SurfaceResponse::BubbleUp, 1.0);
    let above = [SIDE[0], SIDE[1] + 1, SIDE[2]];
    let mut boat = BoatState::at_rest(OAK, START, 0.0);
    boat.velocity = VELOCITY;
    let velocity = |blocks: &Blocks| step(&PhysicsOnly(blocks), &boat).velocity;
    let mut blocks = Blocks([(SIDE, column)].into());
    assert_eq!(velocity(&blocks), fallen(VELOCITY));
    blocks.0.insert(above, column);
    let [x, y, z] = VELOCITY;
    assert_eq!(velocity(&blocks), fallen([x, y + 0.06, z]));
    blocks.0.insert(SIDE, surface(SurfaceResponse::BubbleUp));
    assert_eq!(velocity(&blocks), fallen(VELOCITY));
}

#[test]
fn cobwebs_and_powder_snow_slow_the_next_move_of_a_boat_and_berry_bushes_do_not() {
    let web = facts(BlockPhysicsFlags::COBWEB, SurfaceResponse::None, 1.0);
    let snow = facts(BlockPhysicsFlags::POWDER_SNOW, SurfaceResponse::None, 0.9);
    let bush = facts(BlockPhysicsFlags::PASSABLE, SurfaceResponse::None, 0.8);
    let mut boat = BoatState::at_rest(OAK, START, 0.0);
    boat.velocity = VELOCITY;
    let open = step(&Blocks::default(), &boat);
    let after_open = step(&Blocks::default(), &open);
    for (block, multiplier) in [
        (web, Some([0.25_f32, 0.05, 0.25])),
        (snow, Some([0.9; 3])),
        (bush, None),
    ] {
        let world = Blocks([(SIDE, block)].into());
        let entered = step(&world, &boat);
        assert_eq!(entered.velocity, open.velocity);
        assert_eq!(entered.position, open.position);
        let next = step(&world, &entered);
        let Some(multiplier) = multiplier else {
            assert_eq!(next.position, after_open.position);
            continue;
        };
        for axis in 0..3 {
            let moved = next.position[axis] - entered.position[axis];
            let expected = entered.velocity[axis] * multiplier[axis];
            assert!(
                (moved - expected).abs() < 2e-6,
                "{axis}: {moved} {expected}"
            );
        }
        assert_eq!(next.velocity, fallen([0.0; 3]));
    }
}
