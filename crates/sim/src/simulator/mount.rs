//! Movement of a horse that its rider steers and the client predicts.
//!
//! The horse turns toward its rider's facing, takes the rider's input at its own speed and then
//! runs the same tick a walking player does, with its own body and step height. Holding jump
//! charges a leap that the release spends.

use crate::{
    CollisionWorld, Vec3, WorldCollisionIdentity, WorldQueryError,
    math::{minecraft_cos, minecraft_sin},
};

use super::{
    HONEY_JUMP_FACTOR, MovementEffects, MovementInput, PlayerState, SimulationError, Simulator,
    buoyancy::{self, FloatDecision, Wave},
};

/// The collision body of a mob driven by its rider.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MountBody {
    /// Collision box width and depth.
    pub width: f32,
    /// Collision box height.
    pub height: f32,
}

/// How a mob its rider drives moves this tick.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MountTravel {
    /// Acceleration off the ground.
    pub air_speed: f32,
    /// The leap that takes off once the mob stands on the ground.
    pub jump: Option<MountJump>,
}

/// A charged leap.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MountJump {
    /// The mob's jump strength attribute.
    pub strength: f32,
    /// Share of the full leap the rider charged, from 0.4 to 1.
    pub scale: f32,
}

/// Height of the ledges a ridden horse climbs without jumping.
pub(super) const MOUNT_STEP_HEIGHT: f64 = 1.0625;
/// Forward speed a full leap adds while the rider steers forward.
const LEAP_PUSH: f32 = 0.4;

impl MountTravel {
    /// Takes off with the charged leap when the mob stands on the ground.
    pub(super) fn jump(self, next: &mut PlayerState, input: &MovementInput, honey: bool) -> bool {
        let Some(jump) = self.jump.filter(|_| next.on_ground) else {
            return false;
        };
        let honey = if honey { HONEY_JUMP_FACTOR } else { 1.0 };
        let boost = input
            .effects
            .jump_boost
            .map_or(0.0, |amplifier| (amplifier as f32 + 1.0) * 0.1);
        next.velocity.y = f64::from(jump.strength * jump.scale * honey + boost * honey);
        if input.forward > 0.0 {
            let yaw = f64::from((input.yaw_degrees as f32).to_radians());
            let push = |axis: f64| axis as f32 * LEAP_PUSH * jump.scale;
            next.velocity.x = f64::from(next.velocity.x as f32 - push(minecraft_sin(yaw)));
            next.velocity.z = f64::from(push(minecraft_cos(yaw)) + next.velocity.z as f32);
        }
        true
    }
}

/// The attributes and effects a horse moves with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HorseAttributes {
    /// `minecraft:movement`.
    pub speed: f32,
    /// `minecraft:horse.jump_strength`.
    pub jump_strength: f32,
    /// `minecraft:underwater_movement`.
    pub underwater_speed: f32,
    /// `minecraft:lava_movement`.
    pub lava_speed: f32,
    pub effects: MovementEffects,
}

/// What the rider does this tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HorseInput {
    /// Left-positive strafe and forward.
    pub move_vector: [f32; 2],
    /// The rider's facing in degrees.
    pub yaw: f32,
    pub jump_down: bool,
}

/// The rider's jump control: how long it has been held and the charge that built up.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct JumpCharge {
    /// Held ticks, or the negative ticks left until a spent charge clears.
    ticks: i32,
    scale: f32,
    was_down: bool,
}

/// Ticks after a release before its charge clears.
const RECHARGE_TICKS: i32 = 10;
/// Held ticks after which the charge falls back toward [`OVERCHARGE_SCALE`].
const FULL_CHARGE_TICKS: i32 = 8;
const OVERCHARGE_SCALE: f32 = 0.8;
/// Released charge, in percent, from which the leap is a full one.
const FULL_LEAP: f32 = 90.0;
const LEAST_LEAP_SCALE: f32 = 0.4;

impl JumpCharge {
    /// Advances the charge and returns the leap scale a release asks for.
    fn advance(&mut self, down: bool) -> Option<f32> {
        if self.ticks < 0 {
            self.ticks += 1;
            if self.ticks == 0 {
                self.scale = 0.0;
            }
        }
        let was_down = std::mem::replace(&mut self.was_down, down);
        if !was_down {
            return None;
        }
        if down {
            let held = self.ticks;
            self.ticks += 1;
            self.scale = if held > FULL_CHARGE_TICKS {
                2.0 / (held - FULL_CHARGE_TICKS) as f32 * 0.1 + OVERCHARGE_SCALE
            } else {
                (held + 1) as f32 * 0.1
            };
            return None;
        }
        self.ticks = -RECHARGE_TICKS;
        let released = (self.scale * 100.0).floor();
        (released >= 0.0).then(|| {
            if released >= FULL_LEAP {
                1.0
            } else {
                released * LEAST_LEAP_SCALE / FULL_LEAP + LEAST_LEAP_SCALE
            }
        })
    }
}

/// The predicted state of one horse.
#[derive(Debug, Clone, PartialEq)]
pub struct HorseState {
    /// The body: its feet position, velocity and contacts.
    pub body: PlayerState,
    /// Facing in degrees.
    pub yaw: f32,
    /// The speed the previous tick moved with, which this tick's air travel uses.
    speed: f32,
    charge: JumpCharge,
    /// The leap waiting for the ground.
    pending_leap: Option<f32>,
    /// Ticks the horse has been steered, which its bobbing in liquid follows.
    float_timer: f64,
}

/// Where a tick's float decision comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HorseBuoyancy {
    /// The server says this mount sinks.
    Sinks,
    /// A live tick: test the liquid and advance the wave.
    Live,
    /// A replayed tick reuses the recorded decision and the wave of that tick.
    Replay {
        float: FloatDecision,
        float_timer: f64,
    },
}

/// One completed horse tick.
#[derive(Debug, Clone, PartialEq)]
pub struct HorseTick {
    pub state: HorseState,
    /// The float decision this tick used, for replay.
    pub float: Option<FloatDecision>,
    pub identity: WorldCollisionIdentity,
}

/// Slowest share of the way a horse turns toward its rider in one tick, before [`TURN_RATE`].
const LEAST_TURN: f32 = 0.18;
const TURN_RATE: f32 = 0.7;
/// Backward input moves a horse at this share of its speed.
const BACKWARD_INPUT: f32 = 0.25;
const SIDEWAYS_INPUT: f32 = 0.5;

impl HorseState {
    /// A resting horse with its feet at `position`.
    #[must_use]
    pub fn at_rest(mount: MountBody, position: Vec3, yaw: f32, speed: f32) -> Self {
        let mut body = PlayerState::new(position);
        body.mount = Some(mount);
        Self {
            body,
            yaw,
            speed,
            charge: JumpCharge::default(),
            pending_leap: None,
            float_timer: 0.0,
        }
    }

    /// The wave phase a replay of this tick repeats.
    #[must_use]
    pub const fn float_timer(&self) -> f64 {
        self.float_timer
    }

    /// Makes the coming tick a replay of the one that left `first`.
    pub fn repeat_terrain(&mut self, first: &Self) {
        self.body.repeat_terrain(&first.body);
    }

    /// Replaces the collision body, which a server resize changes.
    pub fn set_mount_body(&mut self, mount: MountBody) {
        self.body.mount = Some(mount);
    }

    /// Turns toward the rider's facing: about a third of a small angle, less of a wide one.
    fn turn_toward(&mut self, rider_yaw: f32) {
        let turn = wrap_degrees(rider_yaw - self.yaw);
        let share = ((45.0 - turn.abs().min(45.0)) / 90.0).max(LEAST_TURN) * TURN_RATE;
        self.yaw = wrap_degrees(turn * share + self.yaw);
    }
}

fn wrap_degrees(degrees: f32) -> f32 {
    let wrapped = (degrees + 180.0) % 360.0;
    (if wrapped < 0.0 {
        wrapped + 360.0
    } else {
        wrapped
    }) - 180.0
}

/// Advances a horse one tick under its rider's input. A swimming horse then follows its
/// buoyancy, which `source` decides.
pub fn tick_horse(
    world: &impl CollisionWorld,
    horse: &HorseState,
    input: &HorseInput,
    attributes: &HorseAttributes,
    source: HorseBuoyancy,
) -> Result<HorseTick, WorldQueryError> {
    let mut next = horse.clone();
    if let Some(scale) = next.charge.advance(input.jump_down) {
        next.pending_leap = Some(scale);
    }
    next.turn_toward(input.yaw);
    let [strafe, forward] = input.move_vector;
    let forward = if forward > 0.0 {
        forward
    } else {
        forward * BACKWARD_INPUT
    };
    let jump = next.pending_leap.map(|scale| MountJump {
        strength: attributes.jump_strength,
        scale,
    });
    let leapt = jump.is_some() && next.body.on_ground;
    let movement = MovementInput {
        strafe: f64::from(strafe * SIDEWAYS_INPUT),
        forward: f64::from(forward),
        yaw_degrees: f64::from(next.yaw),
        movement_speed: Some(f64::from(attributes.speed)),
        underwater_movement_speed: Some(f64::from(attributes.underwater_speed)),
        lava_movement_speed: Some(f64::from(attributes.lava_speed)),
        effects: attributes.effects,
        mount: Some(MountTravel {
            air_speed: next.speed * 0.1,
            jump,
        }),
        ..MovementInput::default()
    };
    let result = Simulator::default()
        .tick(&mut next.body, movement, world)
        .map_err(|error| match error {
            SimulationError::World(error) => error,
            _ => WorldQueryError::InvalidBounds,
        })?;
    next.body.replayed_terrain = None;
    next.speed = attributes.speed;
    if leapt {
        next.pending_leap = None;
    }
    let mut identity = result.world_identity;
    let float = match source {
        HorseBuoyancy::Sinks => None,
        HorseBuoyancy::Live => {
            next.float_timer += 1.0;
            let position = [
                next.body.position.x as f32,
                next.body.position.y as f32,
                next.body.position.z as f32,
            ];
            let tested = buoyancy::float_test(world, position, true)?;
            identity = identity.merge(&tested.identity)?;
            Some(tested.value)
        }
        HorseBuoyancy::Replay { float, float_timer } => {
            next.float_timer = float_timer;
            Some(float)
        }
    };
    if let Some(float) = float {
        next.body.climbs_from_liquid = float.can_float && !float.resurface;
        next.body.velocity.y = f64::from(buoyancy::push(
            next.body.velocity.y as f32,
            next.body.position.y as f32,
            float,
            Wave::Bobbing.height(next.float_timer),
        ));
    }
    Ok(HorseTick {
        state: next,
        float,
        identity,
    })
}

#[cfg(test)]
#[path = "mount_tests.rs"]
mod tests;
