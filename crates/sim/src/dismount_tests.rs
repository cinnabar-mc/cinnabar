use std::collections::HashMap;

use super::Dismount;
use crate::{
    Aabb, CollisionQuery, CollisionWorld, PLAYER_HEIGHT, PLAYER_WIDTH, ProvenancedCollider, Vec3,
    WorldQueryError,
};

/// Ground top in every test: the grass layer fills the cells at `GROUND - 1`.
const GROUND: i32 = -60;
/// Top block of water too deep for the ground to be a floor within reach. Water has no shape,
/// so only the boat's height tells it from air.
const SURFACE: i32 = GROUND + 4;
/// How far a boat's origin sits above the bottom of its hull, and how high the hull is.
const BOAT_ORIGIN: f64 = 0.375;
const BOAT_HEIGHT: f64 = 0.455;
/// How far a boat seats its rider's feet below the bottom of its hull.
const SEAT_DEPTH: f64 = 0.225;

/// Blocks by cell, each with shapes in block-local coordinates, plus actor boxes that no cell
/// owns.
#[derive(Default)]
struct World {
    blocks: HashMap<[i32; 3], (Vec<Aabb>, bool)>,
    actors: Vec<Aabb>,
}

impl World {
    /// A flat grass floor around the origin.
    fn ground() -> Self {
        let mut world = Self::default();
        for x in -4..=4 {
            for z in -4..=4 {
                world.solid([x, GROUND - 1, z]);
            }
        }
        world
    }

    fn solid(&mut self, cell: [i32; 3]) {
        self.shaped(cell, Aabb::new(Vec3::ZERO, Vec3::ONE));
    }

    fn shaped(&mut self, cell: [i32; 3], shape: Aabb) {
        self.blocks.insert(cell, (vec![shape], false));
    }

    fn scaffolding(&mut self, cell: [i32; 3]) {
        self.blocks
            .insert(cell, (vec![Aabb::new(Vec3::ZERO, Vec3::ONE)], true));
    }
}

impl CollisionWorld for World {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(
            self.collision_boxes_with_provenance(query)?
                .value
                .into_iter()
                .map(|collider| collider.aabb)
                .collect(),
        ))
    }

    fn collision_boxes_with_provenance(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<Vec<ProvenancedCollider>>, WorldQueryError> {
        let mut colliders = Vec::new();
        for (cell, (shapes, scaffolding)) in &self.blocks {
            let origin = Vec3::new(f64::from(cell[0]), f64::from(cell[1]), f64::from(cell[2]));
            for shape in shapes {
                let aabb = Aabb::new(shape.min + origin, shape.max + origin);
                if aabb.intersects(query) {
                    colliders.push(ProvenancedCollider {
                        aabb,
                        block: Some(*cell),
                        runtime_id: None,
                        cell_has_scaffolding: Some(*scaffolding),
                    });
                }
            }
        }
        for aabb in &self.actors {
            if aabb.intersects(query) {
                colliders.push(ProvenancedCollider {
                    aabb: *aabb,
                    block: None,
                    runtime_id: None,
                    cell_has_scaffolding: None,
                });
            }
        }
        Ok(CollisionQuery::synthetic(colliders))
    }
}

/// A still boat in the column at the origin, the bottom of its hull at `hull`.
fn boat_at(hull: f64) -> Dismount {
    Dismount {
        vehicle: Vec3::new(0.5, hull + BOAT_ORIGIN, 0.5),
        vehicle_motion: Vec3::ZERO,
        seat: Vec3::new(0.5, hull - SEAT_DEPTH, 0.5),
        rider_width: PLAYER_WIDTH,
        rider_height: PLAYER_HEIGHT,
    }
}

/// A boat resting on the ground, its rider's seat sunk below the ground top.
fn still_boat() -> Dismount {
    boat_at(f64::from(GROUND))
}

/// A boat floating in the water block at `surface`, its origin just under the water's top.
fn floating_boat(surface: i32) -> Dismount {
    boat_at(f64::from(surface) + 0.88 - BOAT_ORIGIN)
}

/// The rider's feet lifted half its height off its seat.
fn lifted_off(boat: &Dismount) -> [f32; 3] {
    [
        boat.seat.x as f32,
        (boat.seat.y + PLAYER_HEIGHT * 0.5 + 0.001) as f32,
        boat.seat.z as f32,
    ]
}

fn assert_feet(actual: Vec3, expected: [f32; 3]) {
    let actual = [actual.x as f32, actual.y as f32, actual.z as f32];
    for axis in 0..3 {
        assert!(
            (actual[axis] - expected[axis]).abs() < 1.0e-4,
            "{actual:?} != {expected:?}"
        );
    }
}

fn wall(world: &mut World, x: i32, z: i32) {
    world.solid([x, GROUND, z]);
    world.solid([x, GROUND + 1, z]);
}

#[test]
fn a_rider_leaving_a_boat_on_land_stands_on_the_ground_beside_it() {
    let exit = still_boat().exit_feet(&World::ground()).unwrap();
    // A still vehicle tries north first, and the rider stands on the ground top.
    assert_feet(exit, [0.5, GROUND as f32 + 0.001, -0.5]);
}

#[test]
fn a_blocked_side_moves_the_rider_to_the_next_free_side() {
    let mut world = World::ground();
    wall(&mut world, 0, -1);
    assert_feet(
        still_boat().exit_feet(&world).unwrap(),
        [0.5, GROUND as f32 + 0.001, 1.5],
    );
}

#[test]
fn sides_are_tried_across_the_heading_then_diagonally_then_behind_and_ahead() {
    let mut world = World::ground();
    let mut exits = Vec::new();
    for _ in 0..8 {
        let exit = still_boat().exit_feet(&world).unwrap();
        let offset = [(exit.x - 0.5).round() as i32, (exit.z - 0.5).round() as i32];
        exits.push(offset);
        wall(&mut world, offset[0], offset[1]);
    }
    // A still vehicle heads west: sides north and south, then the diagonals, behind (east)
    // and ahead (west).
    assert_eq!(
        exits,
        [
            [0, -1],
            [0, 1],
            [1, -1],
            [1, 1],
            [-1, -1],
            [-1, 1],
            [1, 0],
            [-1, 0]
        ]
    );
}

#[test]
fn a_moving_vehicle_puts_its_rider_across_its_heading() {
    let mut boat = still_boat();
    boat.vehicle_motion = Vec3::new(0.3, 0.0, 0.1);
    // Heading east, the first side is south.
    assert_feet(
        boat.exit_feet(&World::ground()).unwrap(),
        [0.5, GROUND as f32 + 0.001, 1.5],
    );
    boat.vehicle_motion = Vec3::new(0.1, 0.0, -0.3);
    // Heading north, the first side is east.
    assert_feet(
        boat.exit_feet(&World::ground()).unwrap(),
        [1.5, GROUND as f32 + 0.001, 0.5],
    );
}

#[test]
fn walled_in_at_its_level_the_rider_climbs_onto_the_walls() {
    let mut world = World::ground();
    for x in -1..=1 {
        for z in -1..=1 {
            if [x, z] != [0, 0] {
                world.solid([x, GROUND, z]);
            }
        }
    }
    assert_feet(
        still_boat().exit_feet(&world).unwrap(),
        [0.5, GROUND as f32 + 1.001, -0.5],
    );
}

#[test]
fn a_low_block_beside_the_vehicle_is_the_floor() {
    let mut world = World::ground();
    world.shaped(
        [0, GROUND, -1],
        Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0)),
    );
    assert_feet(
        still_boat().exit_feet(&world).unwrap(),
        [0.5, GROUND as f32 + 0.501, -0.5],
    );
}

/// On open water no floor is in reach: the rider rises clear of the hull instead of sinking
/// through the boat from a seat below it.
#[test]
fn a_rider_leaving_a_boat_on_open_water_rises_onto_it() {
    let boat = floating_boat(SURFACE);
    let exit = boat.exit_feet(&World::ground()).unwrap();
    assert_feet(exit, lifted_off(&boat));
    let hull_top = boat.vehicle.y - BOAT_ORIGIN + BOAT_HEIGHT;
    assert!(exit.y > hull_top, "{exit:?} is inside the hull");
}

/// A submerged boat out of reach of the bed lifts its rider as one on the surface does.
#[test]
fn a_rider_leaving_a_submerged_boat_rises_off_its_seat() {
    let boat = boat_at(f64::from(SURFACE - 1) + 0.1);
    assert_feet(boat.exit_feet(&World::ground()).unwrap(), lifted_off(&boat));
}

/// Water makes no floor of its own, so a bed a block below the boat's level takes the rider,
/// whether the boat floats above it or has sunk next to it.
#[test]
fn a_bed_within_reach_under_water_takes_the_rider() {
    let sunk = boat_at(f64::from(GROUND) + 1.0);
    for boat in [floating_boat(GROUND + 1), sunk, still_boat()] {
        assert_feet(
            boat.exit_feet(&World::ground()).unwrap(),
            [0.5, GROUND as f32 + 0.001, -0.5],
        );
    }
}

/// A shore block level with the water takes the rider onto its top.
#[test]
fn a_shore_beside_a_floating_boat_takes_its_rider() {
    let mut world = World::ground();
    world.solid([0, SURFACE, 1]);
    assert_feet(
        floating_boat(SURFACE).exit_feet(&world).unwrap(),
        [0.5, SURFACE as f32 + 1.001, 1.5],
    );
}

/// A wall too high to climb beside a floating boat offers no floor, so the rider still rises
/// onto the boat, but it does not hide the shore on the other side.
#[test]
fn a_wall_beside_a_floating_boat_takes_no_rider() {
    let mut world = World::ground();
    for x in -1..=1 {
        for y in GROUND..=SURFACE + 1 {
            world.solid([x, y, -1]);
        }
    }
    let boat = floating_boat(SURFACE);
    assert_feet(boat.exit_feet(&world).unwrap(), lifted_off(&boat));
    world.solid([0, SURFACE, 1]);
    assert_feet(
        boat.exit_feet(&world).unwrap(),
        [0.5, SURFACE as f32 + 1.001, 1.5],
    );
}

/// A boat drifting slower than 0.0099 blocks a tick has no heading and tries its north side
/// first; a faster one tries the sides across its heading.
#[test]
fn a_slowly_drifting_vehicle_counts_as_still() {
    let mut boat = still_boat();
    boat.vehicle_motion = Vec3::new(0.009, 0.0, 0.0);
    assert_feet(
        boat.exit_feet(&World::ground()).unwrap(),
        [0.5, GROUND as f32 + 0.001, -0.5],
    );
    boat.vehicle_motion = Vec3::new(0.011, 0.0, 0.0);
    assert_feet(
        boat.exit_feet(&World::ground()).unwrap(),
        [0.5, GROUND as f32 + 0.001, 1.5],
    );
}

#[test]
fn actors_and_scaffolding_neither_block_nor_floor_a_position() {
    let mut world = World::ground();
    world.actors.push(Aabb::new(
        Vec3::new(0.0, f64::from(GROUND), -1.0),
        Vec3::new(1.0, f64::from(GROUND + 2), 0.0),
    ));
    world.scaffolding([0, GROUND, -1]);
    assert_feet(
        still_boat().exit_feet(&world).unwrap(),
        [0.5, GROUND as f32 + 0.001, -0.5],
    );
    // A floor of scaffolding alone holds no rider.
    world.blocks.remove(&[0, GROUND, -1]);
    world.blocks.remove(&[0, GROUND - 1, -1]);
    world.scaffolding([0, GROUND - 1, -1]);
    assert_feet(
        still_boat().exit_feet(&world).unwrap(),
        [0.5, GROUND as f32 + 0.001, 1.5],
    );
}

#[test]
fn a_taller_rider_skips_a_side_too_low_for_it() {
    let mut world = World::ground();
    world.solid([0, GROUND + 2, -1]);
    assert_feet(
        still_boat().exit_feet(&world).unwrap(),
        [0.5, GROUND as f32 + 0.001, -0.5],
    );
    let mut tall = still_boat();
    tall.rider_height = 2.4;
    assert_feet(
        tall.exit_feet(&world).unwrap(),
        [0.5, GROUND as f32 + 0.001, 1.5],
    );
}

/// A world that cannot answer for the blocks around the vehicle yet places no one.
#[test]
fn blocks_still_streaming_in_place_no_one() {
    struct Streaming;
    impl CollisionWorld for Streaming {
        fn collision_boxes(&self, _: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
            Err(WorldQueryError::QueryExtentExceeded)
        }
    }
    assert_eq!(still_boat().exit_feet(&Streaming), None);
}
