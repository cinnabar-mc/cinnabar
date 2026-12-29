//! Client prediction of the boat or horse the local player steers.
//!
//! Each tick the rider's input moves the vehicle locally and the rider sits on its seat at the
//! predicted pose. Inputs then report the vehicle's position and rotation. A server correction
//! of a retained tick rewinds the vehicle to it and replays the later inputs, waiting for the
//! next tick to complete when it names the newest one. A correction of any other tick restarts
//! prediction from the corrected state.

use std::collections::VecDeque;

use sim::{CollisionWorld, Vec3, WorldQueryError};

use super::{
    correction_shape::CORRECTION_MATCH_EPSILON_SQUARED,
    physics::visual_correction::VisualCorrection,
};

mod steered;
pub(crate) use steered::RiderControls;
pub use steered::{Placement, SteeredBody};
use steered::{SteerInput, VehicleState};

/// The vehicle the local player steers from its controlling seat.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SteeredVehicle {
    pub runtime_id: u64,
    pub unique_id: i64,
    /// The kind of vehicle, with its body from the actor facts.
    pub body: SteeredBody,
    /// Network position, yaw and per-tick motion the vehicle retains; prediction starts there.
    pub position: [f32; 3],
    pub yaw: f32,
    pub velocity: [f32; 3],
    /// The rider's seat relative to the vehicle's feet, in the vehicle's frame.
    pub seat: [f32; 3],
    /// Server changes to the vehicle: a new pose revision restarts prediction, a new motion
    /// revision replaces its motion.
    pub revision: client_world::VehicleRevision,
    /// Arrival of the server's latest spawn or move of this very vehicle, ridden or not.
    pub placed_at: u64,
}

/// The predicted vehicle reported in one tick's input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PredictedVehicleSample {
    pub unique_id: i64,
    /// Network position.
    pub position: [f32; 3],
    /// Displacement applied next tick.
    pub velocity: [f32; 3],
    /// Pitch and yaw in degrees.
    pub rotation: [f32; 2],
}

impl PredictedVehicleSample {
    /// The vehicle fields of the input that reports this tick.
    #[must_use]
    pub const fn input(&self) -> protocol::PredictedVehicleInput {
        protocol::PredictedVehicleInput {
            unique_id: self.unique_id,
            position: self.position,
            delta: self.velocity,
            rotation: self.rotation,
        }
    }
}

/// A server correction of the predicted vehicle at one input tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VehicleCorrection {
    /// The vehicle the player steered when the correction arrived.
    pub runtime_id: u64,
    /// The vehicle revision when the correction arrived; the corrected session continues
    /// from it, and only server changes after the correction apply on top.
    pub revision: client_world::VehicleRevision,
    pub tick: u64,
    /// Network position.
    pub position: [f32; 3],
    pub velocity: [f32; 3],
    /// Pitch and yaw in degrees.
    pub rotation: [f32; 2],
    pub angular_velocity: Option<f32>,
    pub on_ground: bool,
}

/// Where a corrected vehicle seats its rider.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorrectedSeat {
    /// Seat feet on the vehicle's latest tick.
    pub seat: [f32; 3],
    /// Seat feet one tick before it, which rendering eases from.
    pub previous: [f32; 3],
}

/// Identifies one prediction session: the steered vehicle and the pose revision it started from.
/// A change of owner starts a new session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SessionOwner {
    runtime_id: u64,
    unique_id: i64,
    pose_revision: u64,
}

#[derive(Debug, Clone)]
struct Session {
    owner: SessionOwner,
    seat: [f32; 3],
    state: VehicleState,
    /// The motion revision the session's velocity follows.
    motion_revision: u64,
    /// The latest server placement the session followed, apart from corrections.
    placed_revision: u64,
    /// [`SteeredVehicle::placed_at`] as of the last tick.
    placed_at: u64,
    /// How far the last tick moved the vehicle, which rounding far from the origin keeps apart
    /// from its velocity.
    travel: [f32; 3],
    /// The yaw one tick before `state`, which rendering eases from.
    previous_yaw: f32,
    /// The network position one tick before `state`, which rendering eases from.
    previous_position: [f32; 3],
    /// Corrections at or before this tick belong to an earlier session or are already
    /// applied; `None` until the session's first tick completes.
    stale_through: Option<u64>,
    /// Eases corrections of the drawn position. The heading has no such offset.
    visual_correction: VisualCorrection,
}

impl SteeredVehicle {
    /// Where the server last put the vehicle.
    const fn placed(&self) -> Placement {
        match self.body {
            SteeredBody::Horse { placed, .. } => placed,
            SteeredBody::Boat(_) => Placement {
                position: self.position,
                yaw: self.yaw,
            },
        }
    }
}

/// What one tick consumed besides the preceding state.
#[derive(Debug, Clone)]
struct TickInput {
    steer: SteerInput,
    /// Server motion that replaced the vehicle's velocity before the tick.
    motion: Option<[f32; 3]>,
    /// Whether the tick went on from the committed session.
    continued: bool,
    /// The server placement that nudged the vehicle before the tick.
    placed: Option<Placement>,
}

/// A committed tick, kept so a correction can rewind to it.
#[derive(Debug, Clone)]
struct RecordedTick {
    tick: u64,
    input: TickInput,
    state: VehicleState,
}

#[derive(Debug, Clone, Default)]
pub(super) struct VehiclePrediction {
    /// The session as of the last committed tick.
    session: Option<Session>,
    /// The session as the current tick stepped it, installed only when the tick commits, so a
    /// failed tick leaves the committed session as it was.
    pending: Option<(Session, TickInput)>,
    /// The session's latest committed ticks, oldest first.
    history: VecDeque<RecordedTick>,
    /// A correction of the newest committed tick, applied once the next one has completed.
    held: Option<VehicleCorrection>,
    /// Xorshift state for the wave's big-wave draws.
    wave_seed: u32,
    /// The boats left last, oldest first.
    left: VecDeque<LeftBoat>,
}

/// A boat as the last tick of a ride left it, which its next ride goes on from.
#[derive(Debug, Clone)]
struct LeftBoat {
    unique_id: i64,
    /// The server placement the ride had followed.
    placed_at: u64,
    state: VehicleState,
}

/// How many boats are kept between rides.
const LEFT_BOATS: usize = 16;

impl VehiclePrediction {
    /// Moves the steered vehicle for the tick after `completed` and returns the rider's seat feet, or
    /// `None` without one. A new vehicle or server change starts a session from the vehicle's
    /// retained pose and motion. A vehicle whose terrain is unavailable fails the tick, so its
    /// input never silently reports the rider instead.
    pub(super) fn step(
        &mut self,
        completed: u64,
        vehicle: Option<SteeredVehicle>,
        controls: RiderControls,
        world: &impl CollisionWorld,
    ) -> Result<Option<[f32; 3]>, WorldQueryError> {
        self.pending = None;
        let newest = self.history.back().map(|record| record.tick);
        if let Some(held) = self.held.take_if(|held| Some(held.tick) < newest) {
            self.rewind(&held, world);
        }
        let Some(vehicle) = vehicle else {
            self.leave();
            return Ok(None);
        };
        let owner = SessionOwner {
            runtime_id: vehicle.runtime_id,
            unique_id: vehicle.unique_id,
            pose_revision: vehicle.revision.pose,
        };
        let continued = self
            .session
            .as_ref()
            .is_some_and(|session| session.owner == owner && session.state.is_kind(vehicle.body));
        // The server's own moves only nudge the vehicle being steered.
        let placed = self
            .session
            .as_ref()
            .filter(|session| {
                session.state.is_kind(vehicle.body)
                    && (session.owner.runtime_id, session.owner.unique_id)
                        == (owner.runtime_id, owner.unique_id)
                    && session.placed_revision != owner.pose_revision
            })
            .map(|_| vehicle.placed());
        let continued = continued || placed.is_some();
        let mut motion = None;
        if !continued {
            self.keep_left_boat();
        }
        let mut session = match &self.session {
            Some(session) if continued => {
                let mut session = session.clone();
                // New server motion replaces the predicted motion and keeps the pose.
                if session.motion_revision != vehicle.revision.motion {
                    session.motion_revision = vehicle.revision.motion;
                    session.state.set_velocity(vehicle.velocity);
                    motion = Some(vehicle.velocity);
                }
                session
            }
            _ => Session {
                owner,
                seat: vehicle.seat,
                state: VehicleState::start(
                    vehicle.body,
                    vehicle.position,
                    vehicle.yaw,
                    vehicle.velocity,
                ),
                motion_revision: vehicle.revision.motion,
                placed_revision: vehicle.revision.pose,
                placed_at: vehicle.placed_at,
                travel: [0.0; 3],
                previous_yaw: vehicle.yaw,
                previous_position: vehicle.position,
                stale_through: None,
                visual_correction: VisualCorrection::default(),
            },
        };
        if !continued
            && let Some(left) = self
                .left
                .iter()
                .find(|left| left.unique_id == owner.unique_id)
        {
            let moved = left.placed_at != vehicle.placed_at;
            session.state.resume(&left.state, moved);
        }
        session.visual_correction.tick();
        session.seat = vehicle.seat;
        session.state.set_body(vehicle.body);
        if let Some(placed) = placed {
            session.owner = owner;
            session.state.nudge(placed);
        }
        session.placed_revision = owner.pose_revision;
        session.placed_at = vehicle.placed_at;
        let before = session.state.clone();
        let wave_draw = next_draw(&mut self.wave_seed);
        let steer = session.state.steer(
            completed,
            vehicle.body,
            controls,
            !continued,
            wave_draw,
            world,
        )?;
        // A continued session renders from its last tick. A new one renders at its first
        // stepped pose, where its rider is seated, rather than easing across the restart.
        let from = if continued { &before } else { &session.state };
        session.previous_yaw = from.yaw();
        session.previous_position = from.position();
        session.travel = travel(&before, &session.state);
        let seat = seat_feet(&session.state, session.seat);
        self.pending = Some((
            session,
            TickInput {
                steer,
                motion,
                placed,
                continued,
            },
        ));
        Ok(Some(seat))
    }

    /// Installs the stepped session as the state of the completed input tick and retains the
    /// latest `history_capacity` ticks for corrections.
    pub(super) fn commit(
        &mut self,
        tick: u64,
        history_capacity: usize,
    ) -> Option<PredictedVehicleSample> {
        let (mut session, input) = self.pending.take()?;
        if session.stale_through.is_none() {
            // The last session's ticks and waiting correction end with it.
            self.history.clear();
            self.held = None;
        }
        session.stale_through.get_or_insert(tick.saturating_sub(1));
        while self.history.len() >= history_capacity.max(1) {
            self.history.pop_front();
        }
        self.history.push_back(RecordedTick {
            tick,
            input,
            state: session.state.clone(),
        });
        let sample = predicted_sample(session.owner.unique_id, &session.state);
        self.session = Some(session);
        Some(sample)
    }

    /// Renders the vehicle at its committed state until the next tick.
    pub(super) fn finish_interpolation(&mut self) {
        if let Some(session) = &mut self.session {
            session.previous_yaw = session.state.yaw();
            session.previous_position = session.state.position();
            session.visual_correction.finish_interpolation();
        }
    }

    /// Whether this tick stepped a predicted vehicle.
    pub(super) const fn stepped(&self) -> bool {
        self.pending.is_some()
    }

    /// Whether this tick stepped a predicted vehicle on from its committed session, rather than
    /// starting it at a new pose.
    pub(super) fn continued(&self) -> bool {
        matches!(
            (&self.pending, &self.session),
            (Some((_, tick)), Some(_)) if tick.continued
        )
    }

    /// Discards a stepped vehicle whose player tick failed.
    pub(super) fn discard_pending(&mut self) {
        self.pending = None;
    }

    /// Ends the ride. The boat keeps its paddles and motion for the next one.
    pub(super) fn leave(&mut self) {
        self.keep_left_boat();
        let left = std::mem::take(&mut self.left);
        self.reset();
        self.left = left;
    }

    fn keep_left_boat(&mut self) {
        let Some(session) = self
            .session
            .as_ref()
            .filter(|session| session.stale_through.is_some())
            .filter(|session| matches!(session.state, VehicleState::Boat(_)))
        else {
            return;
        };
        let unique_id = session.owner.unique_id;
        self.left.retain(|left| left.unique_id != unique_id);
        if self.left.len() == LEFT_BOATS {
            self.left.pop_front();
        }
        self.left.push_back(LeftBoat {
            unique_id,
            placed_at: session.placed_at,
            state: session.state.clone(),
        });
    }

    /// Forgets the session and the boats left before it.
    pub(super) fn reset(&mut self) {
        self.left.clear();
        self.session = None;
        self.pending = None;
        self.held = None;
        self.history.clear();
    }

    /// The predicted vehicle's yaw `alpha` of the way through the current tick.
    pub(super) fn render_yaw(&self, alpha: f32) -> Option<f32> {
        let session = self
            .session
            .as_ref()
            .filter(|session| session.stale_through.is_some())?;
        let turn = (session.state.yaw() - session.previous_yaw + 180.0).rem_euclid(360.0) - 180.0;
        Some(session.previous_yaw + turn * alpha.clamp(0.0, 1.0))
    }

    /// The correction offset the vehicle draws with, which also carries its rider; zero without a
    /// vehicle.
    pub(super) fn visual_offset(&self, alpha: f32) -> Vec3 {
        self.session.as_ref().map_or(Vec3::ZERO, |session| {
            session.visual_correction.offset(alpha)
        })
    }

    /// How far the predicted vehicle's last tick moved it; zero without a vehicle.
    pub(super) fn travel(&self) -> [f32; 3] {
        self.session
            .as_ref()
            .map_or([0.0; 3], |session| session.travel)
    }

    /// The predicted vehicle's latest pose for the actor store, and where it renders `alpha` of
    /// the way through the current tick, on the rider's clock.
    pub(super) fn feed(&self, alpha: f32) -> Option<client_world::LocalVehicleFeed> {
        let session = self
            .session
            .as_ref()
            .filter(|session| session.stale_through.is_some())?;
        let feet = |position: [f32; 3]| {
            [
                position[0],
                position[1] - session.state.height_offset(),
                position[2],
            ]
        };
        let alpha = alpha.clamp(0.0, 1.0);
        let offset = session.visual_correction.offset(alpha);
        let shown = std::array::from_fn(|axis| {
            let from = session.previous_position[axis];
            from + (session.state.position()[axis] - from) * alpha + offset[axis] as f32
        });
        Some(client_world::LocalVehicleFeed {
            runtime_id: session.owner.runtime_id,
            revision: client_world::VehicleRevision {
                pose: session.owner.pose_revision,
                motion: session.motion_revision,
            },
            position: feet(session.state.position()),
            yaw: session.state.yaw(),
            velocity: session.state.velocity(),
            render_position: feet(shown),
            render_yaw: self.render_yaw(alpha)?,
        })
    }

    /// Corrects the vehicle at the correction's tick, replays the retained ticks after it and
    /// returns the rider's seat feet on the result.
    ///
    /// A correction of the newest tick moves nothing until the next one has completed
    /// uncorrected, as in vanilla. An unretained tick, or terrain missing from the replay,
    /// continues from the corrected state instead. The drawn position eases onto the result and
    /// the heading takes it at once. A correction of another vehicle, from before this session
    /// or its revision, no newer than one already applied, or with non-finite state is ignored.
    pub(super) fn correct(
        &mut self,
        correction: &VehicleCorrection,
        world: &impl CollisionWorld,
    ) -> Option<CorrectedSeat> {
        let agrees = self.predicted(correction);
        let session = self.session.as_mut()?;
        let finite = correction
            .position
            .iter()
            .chain(&correction.velocity)
            .chain(&correction.rotation)
            .chain(correction.angular_velocity.as_ref())
            .all(|value| value.is_finite());
        if !finite
            || correction.runtime_id != session.owner.runtime_id
            || correction.revision.pose < session.owner.pose_revision
            || correction.tick <= session.stale_through?
            || self.held.is_some_and(|held| correction.tick < held.tick)
            || agrees
        {
            return None;
        }
        // The correction is newer than any server change it arrived after; changes after it
        // still apply.
        session.owner.pose_revision = correction.revision.pose;
        session.motion_revision = correction.revision.motion;
        let newest = self.history.back().map(|record| record.tick);
        if newest == Some(correction.tick) {
            self.held = Some(*correction);
            return None;
        }
        self.held = None;
        self.rewind(correction, world)
    }

    /// Whether the tick a correction names already ended as it says, which leaves nothing to
    /// correct.
    fn predicted(&self, correction: &VehicleCorrection) -> bool {
        let near = |ours: &[f32], theirs: &[f32]| {
            let squared = ours
                .iter()
                .zip(theirs)
                .map(|(ours, theirs)| (ours - theirs) * (ours - theirs))
                .sum::<f32>();
            squared < CORRECTION_MATCH_EPSILON_SQUARED
        };
        self.history
            .iter()
            .find(|record| record.tick == correction.tick)
            .is_some_and(|record| {
                let state = &record.state;
                state.on_ground() == correction.on_ground
                    && near(&state.position(), &correction.position)
                    && near(&state.velocity(), &correction.velocity)
                    && near(&[0.0, state.yaw()], &correction.rotation)
                    && state.turns_with(correction.angular_velocity)
            })
    }

    /// Applies an accepted correction and replays the retained ticks after it.
    fn rewind(
        &mut self,
        correction: &VehicleCorrection,
        world: &impl CollisionWorld,
    ) -> Option<CorrectedSeat> {
        let session = self.session.as_mut()?;
        session.stale_through = Some(correction.tick);
        let [drawn, drawn_previous] =
            [session.state.position(), session.previous_position].map(vec3);
        self.pending = None;
        while self
            .history
            .front()
            .is_some_and(|record| record.tick < correction.tick)
        {
            self.history.pop_front();
        }
        let retained = self
            .history
            .front_mut()
            .filter(|record| record.tick == correction.tick);
        let corrected = if let Some(record) = retained {
            record.state.correct(correction);
            record.state.clone()
        } else {
            self.history.clear();
            session.state.correct(correction);
            session.state.clone()
        };
        let [previous, latest] = if replay(&mut self.history, world).is_ok() {
            let mut latest = self.history.iter().rev().map(|record| &record.state);
            let last = latest.next().unwrap_or(&corrected).clone();
            [latest.next().unwrap_or(&last).clone(), last]
        } else {
            self.history.clear();
            [corrected.clone(), corrected]
        };
        // Without a later tick to replay, the last tick's travel stands.
        if self.history.len() > 1 {
            session.travel = travel(&previous, &latest);
        }
        session.previous_yaw = previous.yaw();
        session.previous_position = previous.position();
        session.visual_correction.correct(
            drawn - vec3(latest.position()),
            drawn_previous - vec3(previous.position()),
            vec3(latest.velocity()),
        );
        let seats = CorrectedSeat {
            seat: seat_feet(&latest, session.seat),
            previous: seat_feet(&previous, session.seat),
        };
        session.state = latest;
        Some(seats)
    }
}

/// Steps every tick after the first again from the state the first now holds.
fn replay(
    history: &mut VecDeque<RecordedTick>,
    world: &impl CollisionWorld,
) -> Result<(), WorldQueryError> {
    let mut records = history.iter_mut();
    let Some(mut state) = records.next().map(|record| record.state.clone()) else {
        return Ok(());
    };
    for record in records {
        if let Some(motion) = record.input.motion {
            state.set_velocity(motion);
        }
        if let Some(placed) = record.input.placed {
            state.nudge(placed);
        }
        state.replay(&record.input.steer, &record.state, world)?;
        record.state = state.clone();
    }
    Ok(())
}

#[cfg(test)]
impl VehiclePrediction {
    /// Predicts `vehicle` from a session whose ticks through `completed` already ran.
    pub(crate) fn completed_session(vehicle: SteeredVehicle, completed: u64) -> Self {
        Self {
            session: Some(Session {
                owner: SessionOwner {
                    runtime_id: vehicle.runtime_id,
                    unique_id: vehicle.unique_id,
                    pose_revision: vehicle.revision.pose,
                },
                seat: vehicle.seat,
                state: VehicleState::start(vehicle.body, vehicle.position, vehicle.yaw, [0.0; 3]),
                motion_revision: vehicle.revision.motion,
                placed_revision: vehicle.revision.pose,
                placed_at: vehicle.placed_at,
                travel: [0.0; 3],
                previous_yaw: vehicle.yaw,
                previous_position: vehicle.position,
                stale_through: Some(completed),
                visual_correction: VisualCorrection::default(),
            }),
            ..Self::default()
        }
    }
}

fn predicted_sample(unique_id: i64, state: &VehicleState) -> PredictedVehicleSample {
    PredictedVehicleSample {
        unique_id,
        position: state.position(),
        velocity: state.velocity(),
        rotation: [0.0, state.yaw()],
    }
}

/// How far a tick from `before` to `after` moved the vehicle.
fn travel(before: &VehicleState, after: &VehicleState) -> [f32; 3] {
    let [from, to] = [before.position(), after.position()];
    std::array::from_fn(|axis| to[axis] - from[axis])
}

/// Feet of a rider whose seat sits at `seat` in the vehicle's frame.
fn seat_feet(state: &VehicleState, seat: [f32; 3]) -> [f32; 3] {
    let offset = client_world::seat_world_offset(seat, state.yaw());
    let [x, y, z] = state.position();
    let feet = y - state.height_offset();
    [x + offset[0], feet + offset[1], z + offset[2]]
}

fn vec3([x, y, z]: [f32; 3]) -> Vec3 {
    Vec3::new(f64::from(x), f64::from(y), f64::from(z))
}

/// A uniform draw in `[0, 1)` for the wave's big-wave chance.
fn next_draw(seed: &mut u32) -> f32 {
    let mut value = if *seed == 0 { 0x9e37_79b9 } else { *seed };
    value ^= value << 13;
    value ^= value >> 17;
    value ^= value << 5;
    *seed = value;
    (value >> 8) as f32 / (1_u32 << 24) as f32
}

#[cfg(test)]
#[path = "vehicle_tests.rs"]
mod tests;
