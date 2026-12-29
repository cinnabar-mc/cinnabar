use super::*;
use crate::{
    BlockPhysicsFacts, BlockPhysicsSample, CollisionQuery, ProvenancedCollider, SurfaceResponse,
};

/// A test world: still water at `water_y..=surface_y`, a floor below, optional ground
/// friction and walls.
struct Pool {
    floor_y: i32,
    surface_y: i32,
    ground_friction: f64,
    wall_x: Option<i32>,
    /// The boat's origin column has not streamed in.
    unloaded_origin: bool,
    /// The impulse of flowing water.
    current: Vec3,
}

impl Pool {
    fn water() -> Self {
        Self {
            floor_y: 58,
            surface_y: 62,
            ground_friction: 0.6,
            wall_x: None,
            unloaded_origin: false,
            current: Vec3::ZERO,
        }
    }

    fn land(friction: f64) -> Self {
        Self {
            floor_y: 62,
            surface_y: 61,
            ground_friction: friction,
            wall_x: None,
            unloaded_origin: false,
            current: Vec3::ZERO,
        }
    }

    fn solid(&self, block: [i32; 3]) -> bool {
        block[1] <= self.floor_y || self.wall_x.is_some_and(|x| block[0] >= x)
    }

    fn water_at(&self, block: [i32; 3]) -> bool {
        !self.solid(block) && block[1] <= self.surface_y
    }
}

impl CollisionWorld for Pool {
    fn ensure_movement_origin(&self, feet: Vec3) -> Result<(), WorldQueryError> {
        if self.unloaded_origin {
            return Err(WorldQueryError::UnloadedChunk(world::ChunkKey {
                dimension: 0,
                x: (feet.x.floor() as i32) >> 4,
                z: (feet.z.floor() as i32) >> 4,
            }));
        }
        Ok(())
    }

    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(
            self.collision_boxes_with_provenance(query)?
                .value
                .into_iter()
                .map(|shape| shape.aabb)
                .collect(),
        ))
    }

    fn collision_boxes_with_provenance(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<Vec<ProvenancedCollider>>, WorldQueryError> {
        let mut shapes = Vec::new();
        for x in query.min.x.floor() as i32..=query.max.x.floor() as i32 {
            for y in query.min.y.floor() as i32..=query.max.y.floor() as i32 {
                for z in query.min.z.floor() as i32..=query.max.z.floor() as i32 {
                    if self.solid([x, y, z]) {
                        let min = Vec3::new(f64::from(x), f64::from(y), f64::from(z));
                        shapes.push(ProvenancedCollider {
                            aabb: Aabb::new(min, min + Vec3::ONE),
                            block: Some([x, y, z]),
                            runtime_id: None,
                            cell_has_scaffolding: None,
                        });
                    }
                }
            }
        }
        Ok(CollisionQuery::synthetic(shapes))
    }

    fn liquid_current(&self, body: Aabb) -> Result<Option<CollisionQuery<Vec3>>, WorldQueryError> {
        let wet =
            self.water_at([body.min.x, body.min.y, body.min.z].map(|axis| axis.floor() as i32));
        Ok(Some(CollisionQuery::synthetic(if wet {
            self.current
        } else {
            Vec3::ZERO
        })))
    }

    fn primary_is_air(
        &self,
        block: [i32; 3],
    ) -> Result<Option<CollisionQuery<bool>>, WorldQueryError> {
        Ok(Some(CollisionQuery::synthetic(
            !self.solid(block) && !self.water_at(block),
        )))
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        let water = self.water_at(block);
        Ok(BlockPhysicsSample {
            layers: Box::new([BlockPhysicsFacts {
                friction: if self.solid(block) {
                    self.ground_friction
                } else {
                    0.6
                },
                horizontal_speed_factor: 1.0,
                vertical_speed_factor: 1.0,
                fluid_height_blocks: if water { 8.0 / 9.0 } else { 0.0 },
                flags: if water {
                    BlockPhysicsFlags::WATER
                } else {
                    BlockPhysicsFlags::default()
                },
                surface_response: SurfaceResponse::None,
            }]),
            identity: CollisionQuery::synthetic(()).identity,
        })
    }
}

/// An oak boat's collision box and origin, as its entity facts give them.
const OAK: BoatBody = BoatBody {
    width: 1.4,
    height: 0.455,
    height_offset: 0.375,
};
const FORWARD: [f32; 2] = [0.0, 1.0];
const CALM: BoatBuoyancy = BoatBuoyancy::Live { wave_draw: 0.5 };

fn run(world: &Pool, mut state: BoatState, move_vector: [f32; 2], ticks: usize) -> BoatState {
    for _ in 0..ticks {
        state = tick_boat(world, &state, boat_paddle_power(move_vector), CALM)
            .unwrap()
            .state;
    }
    state
}

fn horizontal_speed(state: &BoatState) -> f32 {
    state.velocity[0].hypot(state.velocity[2])
}

#[test]
fn steering_input_drives_the_paddle_on_the_outside_of_the_turn() {
    assert_eq!(boat_paddle_power([0.0, 1.0]), [1.0, 1.0]);
    // A move vector's x is positive to the left: turning right rows only the left paddle.
    assert_eq!(boat_paddle_power([-1.0, 0.0]), [1.0, 0.0]);
    assert_eq!(boat_paddle_power([1.0, 0.0]), [0.0, 1.0]);
    assert_eq!(boat_paddle_power([0.0, -1.0]), [-0.15, -0.15]);
    assert_eq!(boat_paddle_power([0.0, 0.0]), [0.0, 0.0]);
    // Reversing mirrors the steering.
    let [left, right] = boat_paddle_power([-1.0, -1.0]);
    assert_eq!(left, 0.0);
    assert!((right + 2.0_f32.sqrt() * 0.15).abs() < 1.0e-6);
}

#[test]
fn a_stroke_starts_at_full_force_and_weakens_until_the_next() {
    // A resting paddle after a long time afloat.
    let mut paddles = BoatPaddles {
        clock: 100,
        stroke_start: [-1; 2],
        force: [0.0; 2],
    };
    let mut forces = Vec::new();
    for _ in 0..21 {
        drive_paddles(&mut paddles, [1.0, 0.5]);
        forces.push(paddles.force);
    }
    assert_eq!(forces[0], [3.0, 1.5]);
    for force in &forces[1..10] {
        assert_eq!(*force, [2.9, 1.4]);
    }
    assert_eq!(forces[10], [3.0, 1.5]);
    assert_eq!(forces[20], [3.0, 1.5]);
    drive_paddles(&mut paddles, [-1.0, 0.0]);
    assert_eq!(paddles.force, [-2.9, 0.0]);
}

#[test]
fn rowing_forward_on_still_water_reaches_cruising_speed_along_the_boat_axis() {
    let world = Pool::water();
    let state = run(
        &world,
        BoatState::at_rest(OAK, [0.5, 62.6, 0.5], 0.0),
        FORWARD,
        200,
    );
    // Water momentum applies before and after each push: v = (0.9 v + push) 0.9.
    let speed = horizontal_speed(&state);
    assert!((0.37..0.4).contains(&speed), "cruising speed {speed}");
    assert!(state.position[0] > 50.0);
    assert!((state.position[2] - 0.5).abs() < 1.0e-3);
    assert_eq!(state.yaw, 0.0);

    let state = run(
        &world,
        BoatState::at_rest(OAK, [0.5, 62.6, 0.5], 90.0),
        FORWARD,
        50,
    );
    assert!(state.position[2] > 5.0);
    assert!((state.position[0] - 0.5).abs() < 1.0e-3);
}

/// Flowing water pushes a boat, rowed or not, before the two slowdowns of its tick.
#[test]
fn flowing_water_carries_a_boat() {
    let world = Pool {
        current: Vec3::new(0.014, 0.0, 0.0),
        ..Pool::water()
    };
    let afloat = BoatState::at_rest(OAK, [0.5, 62.6, 0.5], 90.0);
    let first = run(&world, afloat, [0.0; 2], 1);
    let pushed = 0.014 * WATER_MOMENTUM * WATER_MOMENTUM;
    assert_eq!(first.velocity[0], pushed);
    assert!((first.position[0] - 0.5 - pushed).abs() < 1.0e-6);

    let drift = pushed / (1.0 - WATER_MOMENTUM * WATER_MOMENTUM);
    let drifted = run(&world, afloat, [0.0; 2], 100);
    assert!((drifted.velocity[0] - drift).abs() < 1.0e-5);
    let rowed = run(&world, afloat, FORWARD, 100);
    let still = run(&Pool::water(), afloat, FORWARD, 100);
    assert!((rowed.velocity[0] - still.velocity[0] - drift).abs() < 1.0e-5);
    assert_eq!(rowed.velocity[2], still.velocity[2]);

    let ashore = Pool {
        current: world.current,
        ..Pool::land(0.6)
    };
    let beached = BoatState::at_rest(OAK, [0.5, 63.375, 0.5], 90.0);
    assert_eq!(run(&ashore, beached, [0.0; 2], 5).velocity[0], 0.0);
}

/// Without the keys, half of a stroke's force is left after each tick and a paddle pulled
/// backwards stops, while the clock goes on.
#[test]
fn paddles_coast_without_the_keys() {
    let mut paddles = BoatPaddles {
        clock: 7,
        stroke_start: [3; 2],
        force: [2.9, -0.35],
    };
    coast_paddles(&mut paddles);
    assert_eq!(paddles.force, [1.45, 0.0]);
    assert_eq!((paddles.stroke_start, paddles.clock), ([-1; 2], 8));
}

#[test]
fn a_floating_boat_settles_in_the_surface_block() {
    let world = Pool::water();
    let mut state = BoatState::at_rest(OAK, [0.5, 62.0, 0.5], 0.0);
    let mut float = FloatDecision::default();
    for _ in 0..400 {
        let tick = tick_boat(&world, &state, [0.0; 2], CALM).unwrap();
        state = tick.state;
        float = tick.record.float;
    }
    assert!(float.can_float);
    assert!((62.0..63.0).contains(&state.position[1]), "{state:?}");
    assert!(state.velocity[1].abs() < 0.02);
}

#[test]
fn a_submerged_boat_resurfaces() {
    let world = Pool::water();
    let state = run(
        &world,
        BoatState::at_rest(OAK, [0.5, 60.5, 0.5], 0.0),
        [0.0; 2],
        60,
    );
    assert!(state.position[1] > 62.0, "{state:?}");
}

#[test]
fn turning_right_rotates_the_boat_clockwise() {
    let world = Pool::water();
    let state = run(
        &world,
        BoatState::at_rest(OAK, [0.5, 62.6, 0.5], 0.0),
        [-1.0, 0.0],
        40,
    );
    assert!(state.yaw > 30.0, "{state:?}");
    let state = run(
        &world,
        BoatState::at_rest(OAK, [0.5, 62.6, 0.5], 0.0),
        [1.0, 0.0],
        40,
    );
    assert!(state.yaw < -30.0, "{state:?}");
}

#[test]
fn a_dropped_boat_falls_and_lands() {
    let world = Pool::land(0.6);
    let start = BoatState::at_rest(OAK, [0.5, 66.375, 0.5], 0.0);
    let first = tick_boat(&world, &start, [0.0; 2], CALM).unwrap().state;
    assert!((first.velocity[1] + 0.0392).abs() < 1.0e-6);
    assert!(!first.on_ground);
    let landed = run(&world, first, [0.0; 2], 60);
    assert!(landed.on_ground);
    assert!((landed.position[1] - (63.0 + OAK.height_offset)).abs() < 1.0e-4);
}

#[test]
fn ground_friction_sets_the_momentum_on_land() {
    let slide = |friction| {
        let world = Pool::land(friction);
        let mut state = run(
            &world,
            BoatState::at_rest(OAK, [0.5, 63.375, 0.5], 0.0),
            [0.0; 2],
            2,
        );
        state.velocity = [0.5, state.velocity[1], 0.0];
        run(&world, state, [0.0; 2], 5).position[0]
    };
    // Ice keeps the boat sliding far further than dirt.
    assert!(slide(0.98) > slide(0.6) + 1.0);
}

#[test]
fn a_wall_stops_the_boat_and_clears_its_speed_on_that_axis() {
    let world = Pool {
        wall_x: Some(4),
        ..Pool::water()
    };
    let mut state = BoatState::at_rest(OAK, [0.5, 62.6, 0.5], 0.0);
    let mut collided = false;
    for _ in 0..60 {
        let tick = tick_boat(&world, &state, boat_paddle_power(FORWARD), CALM).unwrap();
        collided |= tick.horizontal_collision;
        state = tick.state;
    }
    assert!(collided);
    assert!(state.position[0] <= 4.0 - OAK.width * 0.5 + 1.0e-4);
}

#[test]
fn a_replayed_tick_keeps_the_recorded_float_and_wave() {
    let world = Pool::water();
    let state = run(
        &world,
        BoatState::at_rest(OAK, [0.5, 62.6, 0.5], 0.0),
        FORWARD,
        20,
    );
    let live = tick_boat(
        &world,
        &state,
        boat_paddle_power(FORWARD),
        BoatBuoyancy::Live { wave_draw: 0.01 },
    )
    .unwrap();
    assert!(live.state.wave_timer > state.wave_timer);
    let replayed = tick_boat(
        &world,
        &state,
        boat_paddle_power(FORWARD),
        BoatBuoyancy::Replay(live.record.clone()),
    )
    .unwrap();
    assert_eq!(replayed.record.float, live.record.float);
    assert_eq!(replayed.state.wave_timer, state.wave_timer);
    assert_eq!(replayed.state.position, live.state.position);
}

/// A wall that appeared since a tick first ran does not stop its replay, but one it could not
/// have met does.
#[test]
fn a_replayed_tick_meets_the_shapes_its_first_run_met() {
    let open = Pool::water();
    let state = BoatState {
        velocity: [0.3, 0.0, 0.0],
        ..BoatState::at_rest(OAK, [0.5, 62.6, 0.5], 0.0)
    };
    let live = tick_boat(&open, &state, [0.0; 2], CALM).unwrap();
    let walled = |x| Pool {
        wall_x: Some(x),
        ..Pool::water()
    };
    let replay = |from: f32, wall| {
        let state = BoatState {
            position: [0.5 + from, 62.6, 0.5],
            ..state
        };
        let record = BoatBuoyancy::Replay(live.record.clone());
        tick_boat(&walled(wall), &state, [0.0; 2], record).unwrap()
    };
    let same = replay(0.0, 1);
    assert_eq!(same.state.position, live.state.position);
    assert!(!same.horizontal_collision);
    assert!(replay(1.0, 2).horizontal_collision);
    assert!(replay(4.0, 5).horizontal_collision);
}

#[test]
fn an_unloaded_origin_pauses_the_boat_instead_of_moving_it() {
    let world = Pool {
        unloaded_origin: true,
        ..Pool::water()
    };
    let state = BoatState::at_rest(OAK, [0.5, 62.6, 0.5], 0.0);
    assert!(matches!(
        tick_boat(&world, &state, boat_paddle_power(FORWARD), CALM),
        Err(WorldQueryError::UnloadedChunk(_))
    ));
}

/// Two walls closer together than a boat is wide.
struct Pocket {
    actor_ejection_limit: [f32; 3],
}

impl CollisionWorld for Pocket {
    fn actor_ejection_limit(&self, _mover: crate::ActorMover, _body: Aabb) -> [f32; 3] {
        self.actor_ejection_limit
    }

    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let wall =
            |min: f64, max: f64| Aabb::new(Vec3::new(min, 0.0, -8.0), Vec3::new(max, 128.0, 8.0));
        Ok(CollisionQuery::synthetic(
            [wall(-8.0, 0.0), wall(1.36, 8.0)]
                .into_iter()
                .filter(|shape| shape.intersects(query))
                .collect(),
        ))
    }
}

#[test]
fn a_boat_stuck_between_walls_is_ejected_for_two_ticks_unless_a_solid_actor_is_near() {
    for (limit, keeps_moving) in [(0.0, false), (0.1, true)] {
        let world = Pocket {
            actor_ejection_limit: [limit; 3],
        };
        let mut state = BoatState::at_rest(OAK, [0.68, 64.0, 0.0], 90.0);
        let moves: Vec<bool> = (0..6)
            .map(|_| {
                let from = state.position[0];
                state = tick_boat(&world, &state, [0.0; 2], CALM).unwrap().state;
                state.position[0] != from
            })
            .collect();
        assert_eq!(moves[..2], [true; 2]);
        assert_eq!(moves[2..], [keeps_moving; 4], "limit {limit}");
    }
}

/// Rounding the box again from its centre each tick drifts from the server by one float step.
#[test]
fn a_boat_keeps_the_rounding_of_the_box_it_moves() {
    let world = Pool::land(0.6);
    let mut state = BoatState::at_rest(OAK, [0.1, 63.375, 2.3], 0.0);
    let mut left = state.collision_box().min.x as f32;
    for _ in 0..40 {
        state = run(&world, state, [0.0, 1.0], 1);
        left += state.velocity[0];
        assert_eq!(state.collision_box().min.x as f32, left);
    }
    assert!(state.position[0] > 1.0);
}

/// Vanilla's inputs for a boat dropped into a pool and then rowed. Its wave quickens with speed,
/// so the bobbing shows any rounding of the wave clock.
#[test]
fn a_rowed_boat_bobs_as_vanilla_reported() {
    let world = Pool {
        floor_y: 199,
        surface_y: 203,
        ..Pool::water()
    };
    let mut state = BoatState::at_rest(OAK, [0.5, 203.985_78, 3.5], 0.0);
    state.velocity[1] = -0.003_592_530_7;
    state.wave_timer = f64::from(0.05_f32);
    state = run(&world, state, [0.0; 2], 17);
    state = run(&world, state, FORWARD, 6);
    assert_eq!(state.position, [1.620_304_8, 203.934_3, 3.5]);
    assert_eq!(state.velocity[..2], [0.271_934_63, 0.002_264_654]);
}
