//! The kinds of vehicle a rider steers and one tick of each.

use sim::{
    BoatBody, BoatBuoyancy, BoatRecord, BoatState, CollisionWorld, FloatDecision, HorseAttributes,
    HorseBuoyancy, HorseInput, HorseState, MountBody, Vec3, WorldQueryError,
};

use super::vec3;

/// Share of the way a placed vehicle covers in the first tick, one of the three an ordinary
/// actor eases a move over.
const PLACEMENT_SHARE: f32 = 1.0 / 3.0;
/// Turn in degrees per tick below which a correction's turn is the predicted one.
const TURN_MATCH_EPSILON: f32 = 1.0e-4;

/// What the actor facts give about the steered vehicle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SteeredBody {
    /// Collision box and position origin.
    Boat(BoatBody),
    Horse {
        body: MountBody,
        attributes: HorseAttributes,
        /// The server lets this mount float.
        floats: bool,
        /// Where the server last put the horse, which a new pose revision nudges it toward.
        placed: Placement,
    },
}

/// A network position and yaw.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Placement {
    pub position: [f32; 3],
    pub yaw: f32,
}

impl SteeredBody {
    /// How far the network position sits above the vehicle's feet.
    #[must_use]
    pub const fn height_offset(&self) -> f32 {
        match self {
            Self::Boat(body) => body.height_offset,
            Self::Horse { .. } => 0.0,
        }
    }
}

impl From<BoatBody> for SteeredBody {
    fn from(body: BoatBody) -> Self {
        Self::Boat(body)
    }
}

/// The rider's controls of one tick.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct RiderControls {
    /// Left-positive strafe and forward.
    pub move_vector: [f32; 2],
    /// The forward key rows at full power even where a diagonal shortens the move vector.
    pub forward_down: bool,
    pub yaw: f32,
    pub jump_down: bool,
}

#[cfg(test)]
impl VehicleState {
    pub(super) fn boat(&self) -> BoatState {
        match self {
            Self::Boat(state) => *state,
            Self::Horse(_) => panic!("steers a horse"),
        }
    }
}

#[cfg(test)]
impl RiderControls {
    pub(crate) const fn steering(move_vector: [f32; 2]) -> Self {
        Self {
            move_vector,
            forward_down: false,
            yaw: 0.0,
            jump_down: false,
        }
    }
}

/// What one tick consumed besides the preceding state.
#[derive(Debug, Clone)]
pub(super) enum SteerInput {
    Boat {
        /// `None` in the first tick of a ride.
        paddle_power: Option<[f32; 2]>,
        record: BoatRecord,
    },
    Horse {
        input: HorseInput,
        attributes: HorseAttributes,
        float: Option<FloatDecision>,
    },
}

/// The predicted state of the steered vehicle.
#[derive(Debug, Clone)]
pub(super) enum VehicleState {
    Boat(BoatState),
    Horse(Box<HorseState>),
}

impl VehicleState {
    /// A vehicle at a network position. A boat keeps its motion, a horse starts at rest.
    pub(super) fn start(
        body: SteeredBody,
        position: [f32; 3],
        yaw: f32,
        velocity: [f32; 3],
    ) -> Self {
        match body {
            SteeredBody::Boat(body) => {
                let mut boat = BoatState::at_rest(body, position, yaw);
                boat.velocity = velocity;
                Self::Boat(boat)
            }
            SteeredBody::Horse {
                body, attributes, ..
            } => Self::Horse(Box::new(HorseState::at_rest(
                body,
                vec3(position),
                yaw,
                attributes.speed,
            ))),
        }
    }

    /// Takes over what a boat keeps from its last ride: the paddles and, unless the server
    /// `moved` it since, its motion.
    pub(super) fn resume(&mut self, last: &Self, moved: bool) {
        if let (Self::Boat(state), Self::Boat(last)) = (self, last) {
            state.paddles = last.paddles;
            if moved {
                state.velocity = [0.0; 3];
                state.angular_velocity = 0.0;
            } else {
                state.resume_motion(last);
            }
        }
    }

    /// Whether `body` steers the same kind of vehicle.
    pub(super) const fn is_kind(&self, body: SteeredBody) -> bool {
        matches!(
            (self, body),
            (Self::Boat(_), SteeredBody::Boat(_)) | (Self::Horse(_), SteeredBody::Horse { .. })
        )
    }

    pub(super) fn set_body(&mut self, body: SteeredBody) {
        match (self, body) {
            (Self::Boat(state), SteeredBody::Boat(body)) => state.body = body,
            (Self::Horse(state), SteeredBody::Horse { body, .. }) => state.set_mount_body(body),
            _ => {}
        }
    }

    /// Network position.
    pub(super) fn position(&self) -> [f32; 3] {
        match self {
            Self::Boat(state) => state.position,
            Self::Horse(state) => floats(state.body.position),
        }
    }

    /// Displacement applied next tick.
    pub(super) fn velocity(&self) -> [f32; 3] {
        match self {
            Self::Boat(state) => state.velocity,
            Self::Horse(state) => floats(state.body.velocity),
        }
    }

    pub(super) fn set_velocity(&mut self, velocity: [f32; 3]) {
        match self {
            Self::Boat(state) => state.velocity = velocity,
            Self::Horse(state) => state.body.velocity = vec3(velocity),
        }
    }

    pub(super) const fn yaw(&self) -> f32 {
        match self {
            Self::Boat(state) => state.yaw,
            Self::Horse(state) => state.yaw,
        }
    }

    pub(super) const fn on_ground(&self) -> bool {
        match self {
            Self::Boat(state) => state.on_ground,
            Self::Horse(state) => state.body.on_ground,
        }
    }

    /// Whether the vehicle turns at `rate`, which only a boat's correction names.
    pub(super) fn turns_with(&self, rate: Option<f32>) -> bool {
        match (self, rate) {
            (Self::Boat(state), Some(rate)) => {
                (state.angular_velocity - rate).abs() < TURN_MATCH_EPSILON
            }
            _ => true,
        }
    }

    /// How far the network position sits above the vehicle's feet.
    pub(super) const fn height_offset(&self) -> f32 {
        match self {
            Self::Boat(state) => state.body.height_offset,
            Self::Horse(_) => 0.0,
        }
    }

    /// Moves a vehicle the server placed somewhere else a third of the way there, at rest. The
    /// correction that follows the placement brings it the rest.
    pub(super) fn nudge(&mut self, placed: Placement) {
        let from = self.position();
        let position = std::array::from_fn(|axis| {
            from[axis] + (placed.position[axis] - from[axis]) * PLACEMENT_SHARE
        });
        match self {
            Self::Boat(state) => state.position = position,
            Self::Horse(state) => state.body.set_position(vec3(position)),
        }
        self.set_velocity([0.0; 3]);
        let own = match self {
            Self::Boat(state) => &mut state.yaw,
            Self::Horse(state) => &mut state.yaw,
        };
        let wrap = |degrees: f32| (degrees + 180.0).rem_euclid(360.0) - 180.0;
        *own = wrap(*own + wrap(wrap(placed.yaw) - *own) * PLACEMENT_SHARE);
    }

    /// Takes the pose and motion a server correction names.
    pub(super) fn correct(&mut self, correction: &super::VehicleCorrection) {
        match self {
            Self::Boat(state) => {
                state.position = correction.position;
                state.yaw = correction.rotation[1];
                if let Some(angular_velocity) = correction.angular_velocity {
                    state.angular_velocity = angular_velocity;
                }
                state.on_ground = correction.on_ground;
            }
            Self::Horse(state) => {
                state.body.set_position(vec3(correction.position));
                state.yaw = correction.rotation[1];
                state.body.on_ground = correction.on_ground;
            }
        }
        self.set_velocity(correction.velocity);
    }

    /// Runs the live tick after `completed`. `wave_draw` rolls the wave a floating boat meets.
    /// The keys do not reach a boat's paddles in the `first` tick of a ride.
    pub(super) fn steer(
        &mut self,
        completed: u64,
        body: SteeredBody,
        controls: RiderControls,
        first: bool,
        wave_draw: f32,
        world: &impl CollisionWorld,
    ) -> Result<SteerInput, WorldQueryError> {
        match self {
            Self::Boat(state) => {
                let [strafe, forward] = controls.move_vector;
                let forward = if controls.forward_down { 1.0 } else { forward };
                let paddle_power = (!first).then(|| sim::boat_paddle_power([strafe, forward]));
                let tick =
                    sim::tick_boat(world, state, paddle_power, BoatBuoyancy::Live { wave_draw })?;
                *state = tick.state;
                Ok(SteerInput::Boat {
                    paddle_power,
                    record: tick.record,
                })
            }
            Self::Horse(state) => {
                let SteeredBody::Horse {
                    attributes, floats, ..
                } = body
                else {
                    unreachable!("a session steers one kind of vehicle")
                };
                let input = HorseInput {
                    move_vector: controls.move_vector,
                    yaw: controls.yaw,
                    jump_down: controls.jump_down,
                };
                let source = if floats {
                    HorseBuoyancy::Live
                } else {
                    HorseBuoyancy::Sinks
                };
                // Pistons stand where the rider's tick has them.
                state.body.tick = completed;
                let tick = sim::tick_horse(world, state, &input, &attributes, source)?;
                **state = tick.state;
                Ok(SteerInput::Horse {
                    input,
                    attributes,
                    float: tick.float,
                })
            }
        }
    }

    /// Runs a recorded tick again. `recorded` is what the tick left the first time: the
    /// vehicle keeps its float decision and wave, which do not depend on the correction.
    pub(super) fn replay(
        &mut self,
        input: &SteerInput,
        recorded: &Self,
        world: &impl CollisionWorld,
    ) -> Result<(), WorldQueryError> {
        match (self, input, recorded) {
            (
                Self::Boat(state),
                SteerInput::Boat {
                    paddle_power,
                    record,
                },
                Self::Boat(recorded),
            ) => {
                state.wave_timer = recorded.wave_timer;
                let record = BoatBuoyancy::Replay(record.clone());
                *state = sim::tick_boat(world, state, *paddle_power, record)?.state;
            }
            (
                Self::Horse(state),
                SteerInput::Horse {
                    input,
                    attributes,
                    float,
                },
                Self::Horse(recorded),
            ) => {
                let source = float.map_or(HorseBuoyancy::Sinks, |float| HorseBuoyancy::Replay {
                    float,
                    float_timer: recorded.float_timer(),
                });
                state.repeat_terrain(recorded);
                **state = sim::tick_horse(world, state, input, attributes, source)?.state;
            }
            _ => {}
        }
        Ok(())
    }
}

fn floats(axes: Vec3) -> [f32; 3] {
    [axes.x as f32, axes.y as f32, axes.z as f32]
}
