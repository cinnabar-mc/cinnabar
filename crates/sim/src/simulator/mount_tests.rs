//! Expected values come from recordings of the 1.26.70 client riding a tamed, saddled horse.

use super::*;
use crate::{
    Aabb, BlockPhysicsFacts, BlockPhysicsFlags, BlockPhysicsSample, CollisionQuery, SurfaceResponse,
};

/// A floor of one block up to y = 0, with a ledge of `ledge` blocks from z = 2 on.
struct Floor {
    ledge: f64,
    friction: f64,
    surface: SurfaceResponse,
}

const STONE: Floor = Floor {
    ledge: 0.0,
    friction: 0.6,
    surface: SurfaceResponse::None,
};

impl CollisionWorld for Floor {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let solid = |min, max| Aabb::new(min, max);
        let mut boxes = vec![solid(
            Vec3::new(-64.0, -1.0, -64.0),
            Vec3::new(64.0, 0.0, 64.0),
        )];
        if self.ledge > 0.0 {
            boxes.push(solid(
                Vec3::new(-64.0, 0.0, 2.0),
                Vec3::new(64.0, self.ledge, 64.0),
            ));
        }
        boxes.retain(|shape| shape.intersects(query));
        Ok(CollisionQuery::synthetic(boxes))
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        let solid = block[1] < 0;
        let facts = BlockPhysicsFacts {
            friction: if solid { self.friction } else { 0.6 },
            horizontal_speed_factor: 1.0,
            vertical_speed_factor: 1.0,
            fluid_height_blocks: 0.0,
            flags: if solid {
                BlockPhysicsFlags::default()
            } else {
                BlockPhysicsFlags::PASSABLE
            },
            surface_response: if solid {
                self.surface
            } else {
                SurfaceResponse::None
            },
        };
        Ok(BlockPhysicsSample {
            layers: Box::new([facts]),
            identity: CollisionQuery::synthetic(()).identity,
        })
    }
}

const ADULT: MountBody = MountBody {
    width: 1.4,
    height: 1.6,
};

fn attributes(speed: f32) -> HorseAttributes {
    HorseAttributes {
        speed,
        jump_strength: 0.992_83,
        underwater_speed: 0.02,
        lava_speed: 0.02,
        effects: MovementEffects::default(),
    }
}

fn standing(speed: f32) -> HorseState {
    let mut horse = HorseState::at_rest(ADULT, Vec3::new(0.5, 0.0, 0.5), 0.0, speed);
    horse.body.velocity.y = f64::from(-0.0784_f32);
    horse.body.on_ground = true;
    horse
}

fn steer(move_vector: [f32; 2]) -> HorseInput {
    HorseInput {
        move_vector,
        yaw: 0.0,
        jump_down: false,
    }
}

fn run(world: &Floor, horse: &HorseState, input: &HorseInput, speed: f32) -> HorseState {
    tick_horse(world, horse, input, &attributes(speed), HorseBuoyancy::Live)
        .unwrap()
        .state
}

#[test]
fn a_horse_takes_its_riders_input_at_its_own_speed() {
    for (input, moved) in [
        ([0.0, 1.0], [0.0, 0.175]),
        ([0.0, -1.0], [0.0, -0.043_75]),
        ([1.0, 0.0], [0.0875, 0.0]),
    ] {
        let next = run(&STONE, &standing(0.175), &steer(input), 0.175);
        for (axis, expected) in [
            (next.body.position.x - 0.5, moved[0]),
            (next.body.position.z - 0.5, moved[1]),
        ] {
            assert!((axis - expected).abs() < 1.0e-6, "{input:?}: {axis}");
        }
    }
}

#[test]
fn a_horse_turns_toward_its_rider_by_a_share_of_the_angle() {
    for (yaw, turned) in [
        (4.0, 1.275_555_6),
        (30.0, 3.78),
        (-90.0, -11.34),
        (180.0, -22.68),
    ] {
        let input = HorseInput {
            yaw,
            ..steer([0.0; 2])
        };
        let next = run(&STONE, &standing(0.2), &input, 0.2);
        assert!((next.yaw - turned).abs() < 1.0e-4, "{yaw}: {}", next.yaw);
    }
}

/// Holds jump for `held` ticks and returns the vertical speed the release takes off with.
fn leap(held: usize, world: &Floor) -> f64 {
    let mut horse = standing(0.2);
    let hold = HorseInput {
        jump_down: true,
        ..steer([0.0; 2])
    };
    for _ in 0..held {
        horse = run(world, &horse, &hold, 0.2);
        assert!(horse.body.on_ground, "the leap waits for the release");
    }
    let released = run(world, &horse, &steer([0.0; 2]), 0.2);
    released.body.position.y - horse.body.position.y
}

#[test]
fn holding_jump_charges_a_leap_the_release_spends() {
    let strength = 0.992_83;
    for (held, scale) in [
        (1, 0.4),
        (2, 0.4 + 10.0 * 0.4 / 90.0),
        (4, 0.4 + 30.0 * 0.4 / 90.0),
        (10, 1.0),
        (11, 1.0),
        (30, 0.4 + 81.0 * 0.4 / 90.0),
    ] {
        let rise = leap(held, &STONE);
        assert!((rise - strength * scale).abs() < 1.0e-4, "{held}: {rise}");
    }
    let honey = Floor {
        surface: SurfaceResponse::Honey,
        ..STONE
    };
    let weak = leap(10, &honey);
    assert!((weak - strength * 0.6).abs() < 1.0e-4, "{weak}");
}

#[test]
fn a_leap_pushes_forward_and_steers_at_a_tenth_of_the_speed() {
    let mut horse = standing(0.2);
    let forward = steer([0.0, 1.0]);
    for _ in 0..10 {
        horse = run(
            &STONE,
            &horse,
            &HorseInput {
                jump_down: true,
                ..forward
            },
            0.2,
        );
    }
    let ground = horse.body.velocity.z;
    let from = horse.body.position.z;
    horse = run(&STONE, &horse, &forward, 0.2);
    assert!((horse.body.position.z - from - (ground + 0.2 + 0.4)).abs() < 1.0e-5);
    let (from, gliding) = (horse.body.position.z, horse.body.velocity.z);
    horse = run(&STONE, &horse, &forward, 0.2);
    assert!((horse.body.position.z - from - (gliding + 0.02)).abs() < 1.0e-5);
}

#[test]
fn a_ridden_horse_climbs_a_block_but_not_a_wall_or_from_honey() {
    let climbs = |ledge: f64, surface| {
        let world = Floor {
            ledge,
            surface,
            ..STONE
        };
        let mut horse = standing(0.3);
        for _ in 0..12 {
            horse = run(&world, &horse, &steer([0.0, 1.0]), 0.3);
        }
        horse.body.position.y == ledge
    };
    assert!(climbs(1.0, SurfaceResponse::None));
    assert!(!climbs(1.25, SurfaceResponse::None));
    assert!(climbs(0.5, SurfaceResponse::Honey));
    assert!(!climbs(1.0, SurfaceResponse::Honey));
}

#[test]
fn slime_and_honey_do_not_slow_a_horse() {
    let distance = |surface| {
        let world = Floor { surface, ..STONE };
        let mut horse = standing(0.2);
        for _ in 0..8 {
            horse = run(&world, &horse, &steer([0.0, 1.0]), 0.2);
        }
        horse.body.position.z
    };
    let stone = distance(SurfaceResponse::None);
    assert_eq!(distance(SurfaceResponse::Slime), stone);
    assert_eq!(distance(SurfaceResponse::Honey), stone);
}
