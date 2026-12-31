use std::{collections::VecDeque, time::Duration};

use protocol::{PLAYER_NETWORK_OFFSET, PlayerInputMode};
use thiserror::Error;
use {
    sim::{
        CollisionWorld, MovementInput, PlayerState, PredictionHistory, SimulationError, Simulator,
        Vec3, WorldCollisionIdentity,
    },
    simulation_clock::TICKS_PER_SECOND,
};

mod actor_move;
mod advance;
mod aim_pose;
mod climber_authority;
mod controller_frame;
mod correction;
mod dimension_wait;
mod rewind;
mod riding;
mod riptide;
mod server_flags;
mod speed;
mod sprint_retention;
use controller_frame::ControllerFrame;
pub(crate) use rewind::Edit;
mod eye;
mod fixed_ticks;
mod flag_frame;
mod input_requests;
mod lifecycle;
mod motion_ticks;
mod movement_lerp;
mod posture;
mod terrain_wait;
pub(in crate::movement) use posture::ClimberFlags;
mod timeline;
pub(in crate::movement) mod visual_correction;

#[cfg(test)]
mod fall_tests;
#[cfg(test)]
mod liquid_probe_tests;
#[cfg(test)]
mod pick_origin_tests;

pub use eye::player_pose_eye_drop;
pub use motion_ticks::PhysicsMotionSample;
pub use timeline::ServerControlFlags;

use super::locomotion::{ModeIntent, ModeObservation, ModeTracker};
use super::state::{ProcessedMovementState, ReplayJumpArcFold};

const LOCAL_PHYSICS_TICK_SECONDS: f64 = 1.0 / TICKS_PER_SECOND as f64;
/// Retained prediction window until StartGame supplies `RewindHistorySize`.
pub(in crate::movement) const LOCAL_PHYSICS_HISTORY_CAPACITY: usize = 32;
/// Vanilla's ceiling on StartGame `RewindHistorySize`.
const MAX_REWIND_HISTORY_SIZE: u16 = 1000;

/// Vanilla's per-frame tick cap; excess whole ticks are discarded.
pub const MAX_LOCAL_PHYSICS_TICKS_PER_FRAME: usize = simulation_clock::MAX_TICKS_PER_FRAME as usize;

pub trait MovementEffectSource {
    fn snapshot(&self) -> sim::MovementEffects;
    fn commit_successful_tick(&mut self);
}

struct NoMovementEffects;

impl MovementEffectSource for NoMovementEffects {
    fn snapshot(&self) -> sim::MovementEffects {
        sim::MovementEffects::default()
    }

    fn commit_successful_tick(&mut self) {}
}

/// Keeps missing terrain and bounded-query limits retryable without revoking authority.
pub fn is_retryable_collision_block(error: &SimulationError) -> bool {
    matches!(
        error,
        SimulationError::World(
            sim::WorldQueryError::UnloadedChunk(_)
                | sim::WorldQueryError::UnknownRuntimeId { .. }
                | sim::WorldQueryError::QueryExtentExceeded
        )
    )
}

/// Converts app right/forward axes into bedsim's left-positive strafe input.
///
/// Actor sprint requests require forward movement; physical packet buttons
/// remain independent in the accompanying sample context.
#[must_use]
pub fn physics_movement_input(
    right_forward: [f32; 2],
    yaw_degrees: f32,
    active: bool,
    jumping: bool,
    sneaking: bool,
    sprint_request: bool,
    item_use_movement_modifier: Option<f64>,
) -> MovementInput {
    if !active {
        return MovementInput {
            yaw_degrees: f64::from(yaw_degrees),
            ..MovementInput::default()
        };
    }
    let sprinting = sprint_request && right_forward[1] > 0.0;
    MovementInput {
        strafe: -f64::from(right_forward[0]),
        forward: f64::from(right_forward[1]),
        yaw_degrees: f64::from(yaw_degrees),
        jumping,
        jump_pressed: false,
        sprinting,
        sneaking,
        move_vector_is_raw: true,
        using_consumable: false,
        item_use_movement_modifier: item_use_movement_modifier.map(item_use_factor),
        movement_speed: None,
        effects: sim::MovementEffects::default(),
        ..MovementInput::default()
    }
}

/// Vanilla slows the move vector by the square of the used item's modifier in
/// f32, skipping modifiers within float epsilon of one.
fn item_use_factor(modifier: f64) -> f64 {
    let modifier = modifier as f32;
    if (modifier - 1.0).abs() > f32::EPSILON {
        f64::from(modifier * modifier)
    } else {
        1.0
    }
}

/// A camera rig that supplies its own aim for a keyboard turn.
pub trait KeyboardCamera {
    /// Computes the turn in Bedrock `[yaw, pitch]` without changing the rig. A server
    /// rotation step, when present, supplies the aim before the keyboard turn.
    fn preview_turn(
        &self,
        look: semantic_input::KeyboardLook,
        eased: Option<[f32; 2]>,
    ) -> Option<[f32; 2]>;

    /// Publishes a previewed aim when its tick completes.
    fn commit_turn(&mut self, aim: [f32; 2]);
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PhysicsSampleContext {
    /// Allow an automatic ground jump on a reachable ledge during this tick.
    pub touch_auto_jump: bool,
    /// Accepted attribute replacement awaiting a completed tick, even if its value is unchanged.
    pub movement_speed_attribute: Option<client_world::MovementSpeedAttribute>,
    /// A captured held-use modifier applied only through its release-facing tick.
    pub release_use_modifier: Option<(u64, f64)>,
    /// Keyboard rotations applied to the current aim separately for each fixed tick.
    pub keyboard_look: semantic_input::KeyboardLook,
    pub pitch: f32,
    pub head_yaw: f32,
    pub camera_orientation: [f32; 3],
    pub input_mode: PlayerInputMode,
    /// Pre-normalization controlling-device movement sample.
    pub raw_move_vector: [f32; 2],
    /// Analog-axis sample of the controlling device.
    pub analogue_move_vector: [f32; 2],
    pub mode_intent: ModeIntent,
    /// The rider's seat for each tick of the frame. Without it every tick reads
    /// [`ModeIntent::ride_seat`].
    pub ride_seats: Option<client_world::RiderSeats>,
    pub input: super::TickInput,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PhysicsMovementSample {
    pub tick: u64,
    pub position: [f32; 3],
    /// This tick's resolved displacement, used by local movement evidence.
    pub movement: [f32; 3],
    /// End-of-tick velocity sent as PlayerAuthInput.PosDelta.
    pub velocity: [f32; 3],
    pub move_vector: [f32; 2],
    /// Pre-normalization device sample used for the digital raw-input fallback.
    pub raw_move_vector: [f32; 2],
    /// Analog-axis sample carried to PlayerAuthInput analog input.
    pub analogue_move_vector: [f32; 2],
    pub pitch: f32,
    pub yaw: f32,
    pub head_yaw: f32,
    pub camera_orientation: [f32; 3],
    pub jumping: bool,
    pub sneaking: bool,
    pub input: super::TickInput,
    pub sprinting: bool,
    pub input_mode: PlayerInputMode,
    pub grounded_before_tick: bool,
    pub grounded_after_tick: bool,
    pub horizontal_collision: bool,
    pub vertical_collision: bool,
    pub jump_repeated: bool,
    /// Processed movement states this tick: what the simulator
    /// acted on, as opposed to which buttons are held. The outbound
    /// `PlayerAuthInput` processed flag families derive from this snapshot.
    pub processed: ProcessedMovementState,
    pub world_identity: WorldCollisionIdentity,
}

impl PhysicsMovementSample {
    /// Vanilla's jumping state: jump is held, whether or not grounded, and flight does not own it.
    #[must_use]
    pub fn jumping_state(&self) -> bool {
        self.jumping && self.processed.mode != sim::MovementMode::Flying
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhysicsCorrectionMode {
    ReplayIfRetained,
    Snap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhysicsCorrectionOutcome {
    Replayed {
        corrected_tick: u64,
        replayed_ticks: usize,
    },
    Snapped {
        tick: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(super) enum PhysicsCorrectionError {
    #[error("correction anchor is not finite")]
    InvalidAnchor,
    #[error("correction tick {tick} is not retained")]
    NotRetained { tick: u64 },
    #[error("correction replay failed")]
    ReplayFailed,
    #[error("correction replay tick {tick} changed immutable collision identity")]
    WorldIdentityMismatch { tick: u64 },
}

#[derive(Debug, Clone)]
pub(super) struct PhysicsCorrectionPlan {
    pub(super) outcome: PhysicsCorrectionOutcome,
    pub(super) corrected_tick: u64,
    pub(super) final_tick: u64,
    pub(super) final_position: [f32; 3],
    pub(super) anchor_input: super::encoding::HeldInput,
    /// The corrected tick's own end state; replayed samples start after it.
    pub(super) corrected_sample: Option<PhysicsMovementSample>,
    pub(super) replayed_samples: Vec<PhysicsMovementSample>,
}

#[derive(Debug, Default)]
pub struct LocalPhysicsFrame {
    pub due_ticks: u64,
    pub completed_ticks: usize,
    pub dropped_ticks: u64,
    pub blocked_tick_index: Option<usize>,
    pub blocked: Option<SimulationError>,
    /// The last tick jumped off its mount. The time after it waits in the clock.
    pub ride_ended: bool,
    pub samples: Vec<PhysicsMovementSample>,
}

/// An admitted launch and the completed facing tick that must precede it.
#[derive(Debug, Clone, Copy)]
pub(in crate::movement) struct RiptideRequest {
    launch: sim::RiptideLaunch,
    pub(in crate::movement) after_tick: u64,
}

/// Completed ticks a correction can rewind to and replay.
#[derive(Debug, Clone)]
struct RetainedTicks {
    history: PredictionHistory,
    last_world_identity: Option<WorldCollisionIdentity>,
    sample_history: VecDeque<PhysicsMovementSample>,
    controller_history: VecDeque<ControllerFrame>,
    history_capacity: usize,
}

/// Render interpolation from the previous completed tick.
#[derive(Debug, Clone)]
struct ViewOffsets {
    previous_position: Vec3,
    /// Upright `[yaw, pitch]` the last tick started from, or the aim a server snap turned to.
    previous_aim: Option<[f32; 2]>,
    eye_offset: eye::LocalEyeOffset,
    visual_correction: visual_correction::VisualCorrection,
}

/// Frame time carried between fixed ticks.
#[derive(Debug, Clone)]
struct FrameClock {
    accumulated_seconds: f64,
    discard_next_elapsed: bool,
    dropped_tick_count: u64,
}

/// Jump edges, synthetic pulses and the open jump arc.
#[derive(Debug, Clone)]
struct JumpState {
    previous_jump_held: bool,
    jump_edge_pending: bool,
    jump_pulse_pending: bool,
    /// Synthetic jump state from the previous completed tick.
    jump_pulse_held: bool,
    jump_pulse_scope: Option<(u64, i32)>,
    /// Open processed-jump-arc fold state carried across ticks. Reset with the
    /// rest of prediction state; rebuilt across correction replays.
    processed_jump_arc_active: bool,
}

/// Accepted server posture, climbing and flag writes with the sync state they produce.
#[derive(Debug, Clone)]
struct PostureState {
    live_climber: Option<ClimberFlags>,
    /// Accepted climber bits no live input has consumed.
    pending_climber: climber_authority::ClimberWrite,
    /// Server sprint/sneak states awaiting adoption by the control latches.
    server_control_flags: Option<ServerControlFlags>,
    /// Accepted server posture newer than the latest completed sample.
    live_posture: ServerControlFlags,
    /// Retained server flag writes and the pending item-use value.
    server_flags: server_flags::ServerFlagAuthority,
    sync_state: posture::SyncState,
    /// Ordered writes belong to the timeline and survive actor-state replacement.
    sync_pending: Vec<posture::ServerWrite>,
}

/// Completed motion awaiting publication and the state it starts from.
#[derive(Debug, Clone)]
struct MotionLog {
    motion_ticks: VecDeque<motion_ticks::CompletedMotionTick>,
    motion_anchor: Option<motion_ticks::CompletedMotionTick>,
}

/// Server writes waiting for the next tick or the next rewind.
#[derive(Debug, Clone)]
struct PendingCorrections {
    actor_position_pending: Option<actor_move::ActorPositionUpdate>,
    writes: rewind::PendingWrites,
}

/// A server move being eased and the height and aim it leaves.
#[derive(Debug, Clone)]
struct MoveEasing {
    /// A Normal-mode `MovePlayer` ease the next completed tick steps.
    movement_lerp: Option<movement_lerp::MovementLerp>,
    /// Exact eased height retained while collision feet stay at that height.
    network_height: Option<movement_lerp::NetworkHeight>,
    /// Completed interpolation aim awaiting publication to the view.
    eased_rotation: Option<[f32; 2]>,
    /// The last eased aim published, which ticks start from until the view turns.
    shown_aim: Option<movement_lerp::ShownAim>,
}

/// Locally predicted fixed-tick player state and render interpolation.
///
/// This resource never owns a network sender or changes [`super::MovementTicker`]
/// authority. It is therefore impossible for a local/free-camera prediction to
/// become a `PlayerAuthInput` merely by advancing this controller.
#[derive(Debug, Clone)]
pub struct LocalPhysicsController {
    simulator: Simulator,
    retained: RetainedTicks,
    state: Option<PlayerState>,
    view: ViewOffsets,
    clock: FrameClock,
    /// A server teleport suppresses travel on the next completed tick that has terrain.
    skip_travel_pending: bool,
    jump: JumpState,
    input_edges: super::input_state::PendingInputEdges,
    knockback_sequence: u64,
    replayed_speed: Option<super::speed_authority::EffectiveMovementSpeed>,
    posture: PostureState,
    motion: MotionLog,
    corrections: PendingCorrections,
    easing: MoveEasing,
    /// One admitted release waiting for a successful movement tick.
    riptide_pending: Option<RiptideRequest>,
    boosts: super::boosts::BoostTimeline,
    /// Locomotion mode selector and the previous tick's sampled environment it reads.
    modes: ModeTracker,
    last_environment: sim::MovementEnvironment,
    dimension_waiting: bool,
    /// What the last ticks that waited for a dimension held, since they leave no frame.
    waited_flags: dimension_wait::WaitedFlags,
    /// What a tick without terrain sends for its controls: those of the last tick that read
    /// them, or neutral ones after a hold or death.
    held_controls: Option<terrain_wait::HeldControls>,
    pub(super) prediction_sync: super::prediction_sync::PredictionSyncCountdown,
    /// The steered boat's prediction.
    vehicle: super::vehicle::VehiclePrediction,
}

impl Default for LocalPhysicsController {
    fn default() -> Self {
        Self {
            simulator: Simulator::default(),
            retained: RetainedTicks {
                history: PredictionHistory::new(LOCAL_PHYSICS_HISTORY_CAPACITY)
                    .expect("local physics history capacity is non-zero"),
                last_world_identity: None,
                sample_history: VecDeque::with_capacity(LOCAL_PHYSICS_HISTORY_CAPACITY),
                controller_history: VecDeque::with_capacity(LOCAL_PHYSICS_HISTORY_CAPACITY),
                history_capacity: LOCAL_PHYSICS_HISTORY_CAPACITY,
            },
            state: None,
            view: ViewOffsets {
                previous_position: Vec3::ZERO,
                previous_aim: None,
                eye_offset: eye::LocalEyeOffset::default(),
                visual_correction: visual_correction::VisualCorrection::default(),
            },
            clock: FrameClock {
                accumulated_seconds: 0.0,
                discard_next_elapsed: false,
                dropped_tick_count: 0,
            },
            skip_travel_pending: false,
            jump: JumpState {
                previous_jump_held: false,
                jump_edge_pending: false,
                jump_pulse_pending: false,
                jump_pulse_held: false,
                jump_pulse_scope: None,
                processed_jump_arc_active: false,
            },
            input_edges: Default::default(),
            knockback_sequence: 0,
            replayed_speed: None,
            posture: PostureState {
                live_climber: None,
                pending_climber: Default::default(),
                server_control_flags: None,
                live_posture: Default::default(),
                server_flags: Default::default(),
                sync_state: Default::default(),
                sync_pending: Vec::new(),
            },
            motion: MotionLog {
                motion_ticks: VecDeque::with_capacity(MAX_LOCAL_PHYSICS_TICKS_PER_FRAME),
                motion_anchor: None,
            },
            corrections: PendingCorrections {
                actor_position_pending: None,
                writes: Default::default(),
            },
            easing: MoveEasing {
                movement_lerp: None,
                network_height: None,
                eased_rotation: None,
                shown_aim: None,
            },
            riptide_pending: None,
            boosts: Default::default(),
            modes: ModeTracker::default(),
            last_environment: sim::MovementEnvironment::default(),
            dimension_waiting: false,
            waited_flags: Default::default(),
            held_controls: None,
            prediction_sync: Default::default(),
            vehicle: Default::default(),
        }
    }
}

impl LocalPhysicsController {
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.state.is_some()
    }

    /// Sizes the retained window from StartGame `RewindHistorySize` as vanilla's
    /// entity initializer does: its low 16 bits, zero as one, capped at 1000.
    /// Takes effect at the next reanchor.
    pub fn set_rewind_history_size(&mut self, size: i32) {
        self.retained.history_capacity =
            usize::from((size as u16).clamp(1, MAX_REWIND_HISTORY_SIZE));
    }

    #[must_use]
    pub const fn history_capacity(&self) -> usize {
        self.retained.history_capacity
    }

    /// Reanchors prediction while discarding the render-frame delta that
    /// elapsed before the new server anchor was installed.
    ///
    /// Runtime network reconciliation runs before physics in a frame. Applying
    /// that frame's entire delta to a newly installed state would incorrectly
    /// simulate startup, transfer, or correction time after the anchor and can
    /// produce a false fixed-tick overflow. Only the immediately following
    /// advance is discarded; subsequent overload remains observable.
    pub fn reanchor_network_position_before_advance(
        &mut self,
        network_position: [f32; 3],
        tick: u64,
        on_ground: bool,
    ) {
        self.reanchor_network_position(network_position, tick, on_ground);
        self.clock.discard_next_elapsed = self.is_active();
    }

    /// Advances only when a finite server motion enters live prediction.
    pub const fn knockback_sequence(&self) -> u64 {
        self.knockback_sequence
    }

    pub fn advance(
        &mut self,
        elapsed: Duration,
        input: MovementInput,
        world: &impl CollisionWorld,
    ) -> LocalPhysicsFrame {
        self.advance_with_context(elapsed, input, PhysicsSampleContext::default(), world)
    }

    pub fn advance_with_context(
        &mut self,
        elapsed: Duration,
        input: MovementInput,
        context: PhysicsSampleContext,
        world: &impl CollisionWorld,
    ) -> LocalPhysicsFrame {
        self.advance_with_context_and_effects(
            elapsed,
            input,
            context,
            world,
            &mut NoMovementEffects,
        )
    }

    #[must_use]
    pub fn render_eye_position(&self) -> Option<[f32; 3]> {
        self.render_eye_position_after(Duration::ZERO)
    }

    /// Keeps the same per-operation rounding as the interaction eye on a full frame.
    #[must_use]
    pub fn render_eye_position_after(&self, dt: Duration) -> Option<[f32; 3]> {
        let mut feet = self.render_feet_position_after(dt)?;
        feet[1] += self.view.eye_offset.height(self.partial_tick_after(dt));
        Some(feet)
    }

    /// The clock's phase within a tick, which other actors follow and keep during a local pause.
    /// Whole ticks held back for a later frame are no part of it.
    pub(super) fn tick_remainder(&self) -> Duration {
        let accrued = self.clock.accumulated_seconds;
        let held = fixed_ticks::whole_ticks(accrued) as f64 * LOCAL_PHYSICS_TICK_SECONDS;
        Duration::from_secs_f64((accrued - held).max(0.0))
    }

    /// How far the frame sits between the last two completed ticks, `0..=1`.
    #[must_use]
    pub fn tick_alpha(&self) -> f32 {
        self.partial_tick_after(Duration::ZERO)
    }

    /// Previews a sub-tick frame without spending the simulation clock's debt.
    #[must_use]
    pub fn partial_tick_after(&self, dt: Duration) -> f32 {
        self.preview_alpha(dt) as f32
    }

    /// Keeps position interpolation in double precision until the camera is split.
    fn preview_alpha(&self, dt: Duration) -> f64 {
        let elapsed = if self.clock.discard_next_elapsed {
            0.0
        } else {
            dt.as_secs_f64()
        };
        ((self.clock.accumulated_seconds + elapsed) / LOCAL_PHYSICS_TICK_SECONDS).clamp(0.0, 1.0)
    }

    /// The interpolated actor origin, independent of the camera's stance offset. A steered
    /// boat's correction offset carries its rider.
    #[must_use]
    pub fn render_feet_position(&self) -> Option<[f32; 3]> {
        self.render_feet_position_after(Duration::ZERO)
    }

    /// Previews the actor origin used by the next interaction sample.
    #[must_use]
    pub fn render_feet_position_after(&self, dt: Duration) -> Option<[f32; 3]> {
        let state = self.state.as_ref()?;
        let alpha = self.preview_alpha(dt);
        let feet = self.view.previous_position
            + (state.position - self.view.previous_position) * alpha
            + self.view.visual_correction.offset(alpha as f32)
            + self.vehicle.visual_offset(alpha as f32);
        Some([feet.x as f32, feet.y as f32, feet.z as f32])
    }

    /// [`Self::render_eye_position`] before 32-bit rounding, for drawing only. Picks, packets and
    /// ticks keep the rounded position, whose steps become visible far from the origin.
    #[must_use]
    pub fn exact_render_eye_position(&self) -> Option<[f64; 3]> {
        self.exact_render_eye_position_after(Duration::ZERO)
    }

    /// Previews the corrected eye while no new fixed tick is due.
    #[must_use]
    pub fn exact_render_eye_position_after(&self, dt: Duration) -> Option<[f64; 3]> {
        let alpha = self.preview_alpha(dt);
        let mut feet = self.exact_feet_at(alpha)?;
        feet[1] += f64::from(self.view.eye_offset.height(alpha as f32));
        Some(feet)
    }

    /// [`Self::render_feet_position`] before 32-bit rounding, for drawing only.
    #[must_use]
    pub fn exact_render_feet_position(&self) -> Option<[f64; 3]> {
        self.exact_feet_at(self.preview_alpha(Duration::ZERO))
    }

    /// Interpolates the actor origin with prediction and vehicle corrections.
    fn exact_feet_at(&self, alpha: f64) -> Option<[f64; 3]> {
        let (from, to) = (self.view.previous_position, self.state.as_ref()?.position);
        let correction = self.view.visual_correction.offset(alpha as f32)
            + self.vehicle.visual_offset(alpha as f32);
        // `sim::Vec3` arithmetic rounds each result to 32 bits, so this works on its components.
        Some([
            from.x + (to.x - from.x) * alpha + correction.x,
            from.y + (to.y - from.y) * alpha + correction.y,
            from.z + (to.z - from.z) * alpha + correction.z,
        ])
    }

    #[must_use]
    pub const fn state(&self) -> Option<&PlayerState> {
        self.state.as_ref()
    }

    /// The width and height of the player's collision box before the server's scale, or a
    /// standing player's.
    #[must_use]
    pub fn body_size(&self) -> [f32; 2] {
        self.collision_size()
            .unwrap_or([sim::PLAYER_WIDTH as f32, sim::PLAYER_HEIGHT as f32])
    }

    /// The player's standing box at its current feet, which getting off a vehicle tests
    /// against the vehicle's box.
    #[must_use]
    pub fn body_box(&self) -> Option<sim::Aabb> {
        let feet = self.state()?.position;
        let [width, height] = self.body_size().map(f64::from);
        let half = width / 2.0;
        Some(sim::Aabb::new(
            sim::Vec3::new(feet.x - half, feet.y, feet.z - half),
            sim::Vec3::new(feet.x + half, feet.y + height, feet.z + half),
        ))
    }

    /// Processed `(sneaking, sprinting)` of the latest completed tick.
    #[must_use]
    pub fn latest_sneak_sprint(&self) -> Option<(bool, bool)> {
        let sample = self.retained.sample_history.back()?;
        Some((sample.processed.sneaking, sample.processed.sprinting))
    }

    #[must_use]
    /// Whether the last completed simulation tick intersected water.
    pub const fn in_water(&self) -> bool {
        self.last_environment.in_water
    }

    pub const fn mode(&self) -> sim::MovementMode {
        self.modes.mode()
    }

    /// Consecutive completed gliding ticks, counting the tick the glide started.
    pub const fn fall_fly_ticks(&self) -> u32 {
        self.modes.fall_fly_ticks()
    }

    /// The retained completed-tick sample for `tick`, for diagnostics.
    pub fn sample_at(&self, tick: u64) -> Option<&PhysicsMovementSample> {
        let samples = &self.retained.sample_history;
        let index = sim::retained_tick_index(samples, tick, |sample| sample.tick)?;
        samples.get(index)
    }

    #[must_use]
    pub fn history_len(&self) -> usize {
        self.retained.history.len().min(self.addressable_ticks())
    }

    #[must_use]
    pub const fn dropped_tick_count(&self) -> u64 {
        self.clock.dropped_tick_count
    }

    #[must_use]
    pub fn network_position(&self) -> Option<[f32; 3]> {
        let state = self.state.as_ref()?;
        Some(movement_lerp::NetworkHeight::position(
            self.easing.network_height,
            state.position,
        ))
    }

    #[must_use]
    pub const fn last_world_identity(&self) -> Option<&WorldCollisionIdentity> {
        self.retained.last_world_identity.as_ref()
    }
}
