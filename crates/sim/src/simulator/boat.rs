//! Movement of a boat that the local player drives and the client predicts.
//!
//! One tick runs, in order: the push of flowing water, paddle force from the rider's input,
//! momentum from the block the boat sits in or on, steering, an unstepped collision move, the
//! blocks the boat is inside, then buoyancy (wave timer, float test, gravity and the float
//! push). Arithmetic stays in `f32` where the
//! boat's own state is single precision.

use crate::{
    Aabb, ActorMover, BlockPhysicsFlags, CollisionWorld, Vec3, WorldCollisionIdentity,
    WorldQueryError,
};

use super::{
    boat_inside,
    buoyancy::{self, FloatDecision, Wave},
    collision::resolve_boat_motion,
    depenetration::Depenetration,
    met_shapes::{KeptShapes, Move, MoveShapes},
};

/// A boat's collision box and position origin, from its actor facts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoatBody {
    /// Collision box width and depth.
    pub width: f32,
    /// Collision box height.
    pub height: f32,
    /// How far the network position sits above the bottom of the box.
    pub height_offset: f32,
}

impl BoatBody {
    /// Network position of a boat whose box is `bounds`.
    fn position_of(&self, bounds: Aabb) -> [f32; 3] {
        let centre = |min: f64, max: f64| (min as f32 + max as f32) * 0.5;
        [
            centre(bounds.min.x, bounds.max.x),
            bounds.min.y as f32 + self.height_offset,
            centre(bounds.min.z, bounds.max.z),
        ]
    }
}

/// Paddle force for full input.
const PADDLE_FORCE: f32 = 3.0;
/// A new paddle stroke begins this many ticks after the previous one.
const STROKE_TICKS: i64 = 10;
/// Share of a paddle's force left after a tick whose keys do not reach it, and the force at or
/// below which nothing is left.
const COASTING_FORCE: f32 = 0.5;
const COASTING_LIMIT: f32 = 0.01;
/// Force lost between stroke starts.
const STROKE_FORCE_LOSS: f32 = 0.1;
/// Reversing scales the paddle input by this factor.
const REVERSE_POWER: f32 = -0.15;
/// Paddle force to forward speed.
const PADDLE_SPEED: f32 = 0.013_75;
/// Forward speed of one paddle to turning torque.
const PADDLE_TORQUE: f32 = 3.0;
/// Torque to degrees of angular velocity.
const TORQUE_DEGREES: f32 = 10.0;
/// One rounded factor: multiplying by pi and then dividing rounds twice.
const RADIANS_PER_DEGREE: f32 = std::f32::consts::PI / 180.0;
/// Squared horizontal speed below which turning is boosted.
const SLOW_SPEED_SQUARED: f32 = 0.01;
/// Torque boost while nearly stopped.
const SLOW_TURN_BOOST: f32 = 1.6;
/// Momentum while floating or resurfacing in water.
const WATER_MOMENTUM: f32 = 0.9;
/// Momentum in the air.
const AIR_MOMENTUM: f32 = 1.0;
/// The rider loses control after resurfacing for this many ticks.
const OUT_OF_CONTROL_TICKS: u32 = 25;
/// Buoyancy gravity and drag.
const GRAVITY: f32 = 0.04;
const VERTICAL_DRAG: f32 = 0.98;
/// Wave timer.
const WAVE_SPEED_SCALE: f64 = 30.0;
const WAVE_TIMER_STEP: f64 = 0.05_f32 as f64;
const BIG_WAVE_PROBABILITY: f32 = 0.03;
const BIG_WAVE_SPEED: f32 = 10.0;

/// Paddle state: the stroke clock, each paddle's stroke start and current force.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoatPaddles {
    /// Ticks the paddles have been driven.
    pub clock: i64,
    /// Clock value at each paddle's current stroke start; -1 when the paddle rests.
    pub stroke_start: [i64; 2],
    /// Left and right paddle force.
    pub force: [f32; 2],
}

impl Default for BoatPaddles {
    fn default() -> Self {
        Self {
            clock: 0,
            stroke_start: [0; 2],
            force: [0.0; 2],
        }
    }
}

/// The predicted state of one boat.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoatState {
    /// Collision box and position origin.
    pub body: BoatBody,
    /// Network position: centre of the box, `body.height_offset` above its bottom.
    pub position: [f32; 3],
    /// Displacement applied next tick.
    pub velocity: [f32; 3],
    /// Facing in degrees; the boat travels along `(cos yaw, sin yaw)`.
    pub yaw: f32,
    /// Degrees added to `yaw` each tick.
    pub angular_velocity: f32,
    pub on_ground: bool,
    pub paddles: BoatPaddles,
    /// Consecutive ticks spent resurfacing.
    pub out_of_control_ticks: u32,
    /// Phase of the surface wave.
    pub wave_timer: f64,
    pub(super) depenetration: Depenetration,
    /// Multiplier on the next move from the web or powder snow the boat is inside.
    slowdown: Option<[f32; 3]>,
    /// The box the last tick moved. Its rounding carries into the next tick, so it is kept
    /// rather than rebuilt while it still stands at `position`.
    moved_box: Option<Aabb>,
}

impl BoatState {
    /// A resting boat at a network position.
    #[must_use]
    pub fn at_rest(body: BoatBody, position: [f32; 3], yaw: f32) -> Self {
        Self {
            body,
            position,
            velocity: [0.0; 3],
            yaw,
            angular_velocity: 0.0,
            on_ground: false,
            paddles: BoatPaddles::default(),
            out_of_control_ticks: 0,
            wave_timer: 0.0,
            depenetration: Depenetration::NONE,
            slowdown: None,
            moved_box: None,
        }
    }

    /// Restores the next move of a boat that stayed in place between rides.
    pub fn resume_motion(&mut self, last: &Self) {
        self.velocity = last.velocity;
        self.angular_velocity = last.angular_velocity;
        self.slowdown = last.slowdown;
    }

    /// Collision box at the current position.
    #[must_use]
    pub fn collision_box(&self) -> Aabb {
        if let Some(moved) = self.moved_box
            && self.body.position_of(moved) == self.position
        {
            return moved;
        }
        let half = self.body.width * 0.5;
        let [x, _, z] = self.position;
        let bottom = self.feet_y();
        Aabb::new(
            Vec3::new(f64::from(x - half), f64::from(bottom), f64::from(z - half)),
            Vec3::new(
                f64::from(x + half),
                f64::from(bottom + self.body.height),
                f64::from(z + half),
            ),
        )
    }

    /// Height of the bottom of the collision box.
    #[must_use]
    pub fn feet_y(&self) -> f32 {
        self.position[1] - self.body.height_offset
    }

    fn block(&self) -> [i32; 3] {
        self.position.map(|axis| axis.floor() as i32)
    }
}

/// Left and right paddle power for a move vector whose `x` is positive to the left and
/// `y` positive forward. Reversing mirrors steering and paddles weakly backwards.
#[must_use]
pub fn boat_paddle_power(move_vector: [f32; 2]) -> [f32; 2] {
    let mut x = move_vector[0];
    let y = move_vector[1].clamp(-1.0, 1.0);
    let mut magnitude = (x * x + y * y).sqrt();
    if y < 0.0 {
        x = -x;
        magnitude *= REVERSE_POWER;
    }
    let left = if x <= 0.0 {
        1.0
    } else if x <= 1.0 {
        1.0 - x
    } else {
        0.0
    };
    let right = if x > 0.0 { 1.0 } else { x.max(-1.0) + 1.0 };
    [magnitude * left, magnitude * right]
}

/// Where a tick's buoyancy decision comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum BoatBuoyancy {
    /// A live tick: test the liquid and advance the wave with this uniform draw in `[0, 1)`.
    Live { wave_draw: f32 },
    /// A replayed tick reuses what its first run recorded and leaves the wave alone.
    Replay(BoatRecord),
}

/// What a replay of a tick repeats of its first run.
#[derive(Debug, Clone, PartialEq)]
pub struct BoatRecord {
    float: FloatDecision,
    shapes: KeptShapes,
}

/// One completed boat tick.
#[derive(Debug, Clone, PartialEq)]
pub struct BoatTick {
    pub state: BoatState,
    /// The float decision and block shapes this tick met, for replay.
    pub record: BoatRecord,
    pub horizontal_collision: bool,
    pub vertical_collision: bool,
    pub identity: WorldCollisionIdentity,
}

/// Advances a driven boat by one tick with the paddle power from [`boat_paddle_power`]. `None`
/// is the tick after the rider got in, whose keys do not reach the paddles yet.
pub fn tick_boat(
    world: &impl CollisionWorld,
    previous: &BoatState,
    paddle_power: impl Into<Option<[f32; 2]>>,
    buoyancy: BoatBuoyancy,
) -> Result<BoatTick, WorldQueryError> {
    let [x, _, z] = previous.position;
    world.ensure_movement_origin(Vec3::new(
        f64::from(x),
        f64::from(previous.feet_y()),
        f64::from(z),
    ))?;
    let mut state = *previous;
    let current = world.liquid_current(state.collision_box())?;
    if let Some(current) = &current {
        for (velocity, push) in
            state
                .velocity
                .iter_mut()
                .zip([current.value.x, current.value.y, current.value.z])
        {
            *velocity += push as f32;
        }
    }
    match paddle_power.into() {
        Some(power) => drive_paddles(&mut state.paddles, power),
        None => coast_paddles(&mut state.paddles),
    }

    let start_float = buoyancy::float_test(world, state.position, false)?;
    let mut identity = start_float.identity;
    if let Some(current) = current {
        identity = identity.merge(&current.identity)?;
    }
    let (momentum, airborne) = momentum(world, &mut state, start_float.value, &mut identity)?;
    state.velocity[0] *= momentum;
    state.velocity[2] *= momentum;
    state.angular_velocity *= momentum;
    if state.out_of_control_ticks < OUT_OF_CONTROL_TICKS {
        steer(&mut state, momentum, airborne);
    }

    let start = state.collision_box();
    let mut request = state.velocity;
    if let Some(slowdown) = state.slowdown.take() {
        request = std::array::from_fn(|axis| request[axis] * slowdown[axis]);
        state.velocity = [0.0; 3];
    }
    let request = super::move_limits::shorten(request);
    let [dx, dy, dz] = request.map(f64::from);
    let [x, y, z] = state.position.map(f64::from);
    let request_move = Move {
        mover: ActorMover::Boat,
        origin: Vec3::new(x, y, z),
        start,
        velocity: Vec3::new(dx, dy, dz),
        step_height: 0.0,
    };
    let (met, kept) = match &buoyancy {
        BoatBuoyancy::Live { .. } => {
            let mut kept = KeptShapes::NONE;
            (MoveShapes::first(world, request_move, &mut kept), kept)
        }
        BoatBuoyancy::Replay(record) => (
            MoveShapes::again(world, request_move, &record.shapes),
            record.shapes.clone(),
        ),
    };
    let motion = resolve_boat_motion(
        &met,
        start,
        request_move.velocity,
        state.depenetration.boat_limit(),
    )?;
    state.depenetration = state.depenetration.after_move(motion.overlapped, false);
    identity = identity.merge(&motion.identity)?;
    let moved = [motion.resolved.x, motion.resolved.y, motion.resolved.z].map(|axis| axis as f32);
    let collided = std::array::from_fn::<bool, 3, _>(|axis| {
        (request[axis] - moved[axis]).abs() > f32::EPSILON
    });
    state.moved_box = Some(motion.aabb);
    state.position = state.body.position_of(motion.aabb);
    state.on_ground = if collided[1] {
        request[1] < 0.0
    } else {
        state.on_ground && request[1] == 0.0
    };
    for (velocity, collided) in state.velocity.iter_mut().zip(collided) {
        if collided {
            *velocity = 0.0;
        }
    }

    state.slowdown = boat_inside::after_move(
        world,
        start,
        motion.aabb,
        &mut state.velocity,
        &mut identity,
    )?;

    let float = match buoyancy {
        BoatBuoyancy::Live { wave_draw } => {
            advance_wave(&mut state, wave_draw);
            let tested = buoyancy::float_test(world, state.position, false)?;
            identity = identity.merge(&tested.identity)?;
            tested.value
        }
        BoatBuoyancy::Replay(record) => record.float,
    };
    state.velocity[1] = (state.velocity[1] - GRAVITY) * VERTICAL_DRAG;
    let wave = Wave::Rolling.height(state.wave_timer);
    state.velocity[1] = buoyancy::push(state.velocity[1], state.position[1], float, wave);

    Ok(BoatTick {
        state,
        record: BoatRecord {
            float,
            shapes: kept,
        },
        horizontal_collision: collided[0] || collided[2],
        vertical_collision: collided[1],
        identity,
    })
}

/// Turns paddle power into force. A stroke starts at full force; until the next stroke
/// the force is slightly weaker.
fn drive_paddles(paddles: &mut BoatPaddles, power: [f32; 2]) {
    for (paddle, power) in power.into_iter().enumerate() {
        if power == 0.0 {
            paddles.force[paddle] = power;
        } else if paddles.clock.wrapping_sub(paddles.stroke_start[paddle]) < STROKE_TICKS {
            let weakened = ((PADDLE_FORCE * power).abs() - STROKE_FORCE_LOSS).max(0.0);
            paddles.force[paddle] = weakened.copysign(power);
        } else {
            paddles.force[paddle] = PADDLE_FORCE * power;
            paddles.stroke_start[paddle] = paddles.clock;
        }
    }
    paddles.clock = paddles.clock.wrapping_add(1);
}

/// Lets what is left of the last strokes fade. A paddle pulled backwards stops at once.
fn coast_paddles(paddles: &mut BoatPaddles) {
    paddles.stroke_start = [-1; 2];
    for force in &mut paddles.force {
        *force = if *force <= COASTING_LIMIT {
            0.0
        } else {
            *force * COASTING_FORCE
        };
    }
    paddles.clock = paddles.clock.wrapping_add(1);
}

/// Momentum and whether the paddles find no surface, from the block at the boat's position.
fn momentum(
    world: &impl CollisionWorld,
    state: &mut BoatState,
    float: FloatDecision,
    identity: &mut WorldCollisionIdentity,
) -> Result<(f32, bool), WorldQueryError> {
    if float.can_float {
        state.out_of_control_ticks = 0;
        return Ok((WATER_MOMENTUM, false));
    }
    if float.resurface {
        state.out_of_control_ticks = state.out_of_control_ticks.saturating_add(1);
        return Ok((WATER_MOMENTUM, false));
    }
    let block = state.block();
    let below = [block[0], block[1] - 1, block[2]];
    let sample = world.block_physics(block)?;
    *identity = identity.merge(&sample.identity)?;
    if sample.primary().flags.contains(BlockPhysicsFlags::WATER) {
        return Ok((WATER_MOMENTUM, false));
    }
    let air = match world.primary_is_air(block)? {
        Some(query) => {
            *identity = identity.merge(&query.identity)?;
            query.value
        }
        None => false,
    };
    if air {
        let below_sample = world.block_physics(below)?;
        *identity = identity.merge(&below_sample.identity)?;
        let below_facts = below_sample.primary();
        if state.on_ground {
            return Ok((below_facts.friction as f32, false));
        }
        if below_facts.flags.contains(BlockPhysicsFlags::WATER) {
            return Ok((WATER_MOMENTUM, false));
        }
        return Ok((AIR_MOMENTUM, true));
    }
    if !state.on_ground {
        return Ok((AIR_MOMENTUM, true));
    }
    // A block with its own collision shape supplies the friction; otherwise the one below.
    let origin = Vec3::new(
        f64::from(block[0]),
        f64::from(block[1]),
        f64::from(block[2]),
    );
    let shapes = world.collision_boxes_with_provenance(Aabb::new(origin, origin + Vec3::ONE))?;
    *identity = identity.merge(&shapes.identity)?;
    let solid = shapes
        .value
        .iter()
        .any(|shape| shape.block == Some(block) && !shape.aabb.is_zero_volume());
    let friction = if solid {
        sample.primary().friction
    } else {
        let below_sample = world.block_physics(below)?;
        *identity = identity.merge(&below_sample.identity)?;
        below_sample.primary().friction
    };
    Ok((friction as f32, false))
}

/// Paddle forces push the boat forward and turn it.
fn steer(state: &mut BoatState, momentum: f32, airborne: bool) {
    let [left, right] = state.paddles.force.map(|force| force * PADDLE_SPEED);
    let mut forward = 0.0_f32;
    let mut torque = 0.0_f32;
    if !airborne {
        forward = left + right;
        torque = PADDLE_TORQUE * left - PADDLE_TORQUE * right;
    }
    for (paddle, push) in [left, right].into_iter().enumerate() {
        if push == 0.0 {
            state.paddles.stroke_start[paddle] = -1;
        }
    }
    let [velocity_x, _, velocity_z] = state.velocity;
    if velocity_z * velocity_z + velocity_x * velocity_x < SLOW_SPEED_SQUARED && torque != 0.0 {
        forward *= momentum;
        torque *= SLOW_TURN_BOOST;
    }
    state.angular_velocity = (torque * TORQUE_DEGREES + state.angular_velocity) * momentum;
    state.yaw += state.angular_velocity;
    let (sin, cos) = ((90.0 - state.yaw) * RADIANS_PER_DEGREE).sin_cos();
    state.velocity[0] = (forward * sin + state.velocity[0]) * momentum;
    state.velocity[2] = (forward * cos + state.velocity[2]) * momentum;
}

/// Advances the wave phase faster the quicker the boat moves, with occasional big waves.
fn advance_wave(state: &mut BoatState, draw: f32) {
    let [velocity_x, _, velocity_z] = state.velocity;
    let speed = (velocity_z * velocity_z + velocity_x * velocity_x).sqrt();
    let mut step = f64::from(speed) * WAVE_SPEED_SCALE + 1.0;
    if draw <= BIG_WAVE_PROBABILITY {
        step *= f64::from(BIG_WAVE_SPEED);
    }
    state.wave_timer += f64::from((step * WAVE_TIMER_STEP) as f32);
}

#[cfg(test)]
#[path = "boat_tests.rs"]
mod tests;
