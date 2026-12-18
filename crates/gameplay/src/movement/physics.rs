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
mod prediction_corrections;
mod riding;
mod riptide;
mod server_flags;
mod speed;
mod sprint_retention;
use controller_frame::ControllerFrame;
mod eye;
mod fixed_ticks;
mod flag_frame;
mod input_requests;
mod lifecycle;
mod motion_ticks;
mod movement_lerp;
mod posture;
pub(in crate::movement) use posture::ClimberFlags;
mod timeline;
mod visual_correction;

#[cfg(test)]
mod fall_tests;
#[cfg(test)]
mod liquid_probe_tests;
#[cfg(test)]
mod pick_origin_tests;

pub use motion_ticks::PhysicsMotionSample;
pub use timeline::ServerControlFlags;

use super::anchor_probe::AnchorProbeState;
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

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PhysicsSampleContext {
    /// Accepted attribute replacement awaiting a completed tick, even if its value is unchanged.
    pub movement_speed_attribute: Option<client_world::MovementSpeedAttribute>,
    /// A captured held-use modifier applied only through its release-facing tick.
    pub release_use_modifier: Option<(u64, f64)>,
    pub pitch: f32,
    pub head_yaw: f32,
    pub camera_orientation: [f32; 3],
    pub input_mode: PlayerInputMode,
    /// Pre-normalization controlling-device movement sample.
    pub raw_move_vector: [f32; 2],
    /// Analog-axis sample of the controlling device.
    pub analogue_move_vector: [f32; 2],
    pub mode_intent: ModeIntent,
    pub input: super::TickInput,
    /// Current permissions gate new input; committed controls revoke retained requests.
    pub input_locks: protocol::ClientInputLocks,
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
    /// Processed movement states this tick (VPA-011): what the simulator
    /// acted on, as opposed to which buttons are held. The outbound
    /// `PlayerAuthInput` processed flag families derive from this snapshot.
    pub processed: ProcessedMovementState,
    pub world_identity: WorldCollisionIdentity,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct PhysicsCorrectionConfirmation {
    pub position: [f32; 3],
    pub world_identity: WorldCollisionIdentity,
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
    pub samples: Vec<PhysicsMovementSample>,
}

/// An admitted launch and the completed facing tick that must precede it.
#[derive(Debug, Clone, Copy)]
pub(in crate::movement) struct RiptideRequest {
    launch: sim::RiptideLaunch,
    pub(in crate::movement) after_tick: u64,
}

/// Locally predicted fixed-tick player state and render interpolation.
///
/// This resource never owns a network sender or changes [`super::MovementTicker`]
/// authority. It is therefore impossible for a local/free-camera prediction to
/// become a `PlayerAuthInput` merely by advancing this controller.
#[derive(Debug, Clone)]
pub struct LocalPhysicsController {
    simulator: Simulator,
    history: PredictionHistory,
    state: Option<PlayerState>,
    previous_position: Vec3,
    eye_offset: eye::LocalEyeOffset,
    visual_correction: visual_correction::VisualCorrection,
    accumulated_seconds: f64,
    discard_next_elapsed: bool,
    /// A snapped server teleport suppresses travel on the next completed tick.
    skip_travel_pending: bool,
    previous_jump_held: bool,
    jump_edge_pending: bool,
    input_edges: super::input_state::PendingInputEdges,
    jump_pulse_pending: bool,
    /// Synthetic jump state from the previous completed tick.
    jump_pulse_held: bool,
    jump_pulse_scope: Option<(u64, i32)>,
    knockback_sequence: u64,
    /// Open processed-jump-arc fold state carried across ticks. Reset with the
    /// rest of prediction state; rebuilt across correction replays.
    processed_jump_arc_active: bool,
    dropped_tick_count: u64,
    last_world_identity: Option<WorldCollisionIdentity>,
    sample_history: VecDeque<PhysicsMovementSample>,
    controller_history: VecDeque<ControllerFrame>,
    replayed_speed: Option<super::speed_authority::EffectiveMovementSpeed>,
    /// Earliest timeline edit not yet incorporated by a successful replay.
    rewind_pending: Option<u64>,
    live_climber: Option<ClimberFlags>,
    pending_climber: climber_authority::PendingClimberWrites,
    motion_ticks: VecDeque<motion_ticks::CompletedMotionTick>,
    motion_anchor: Option<motion_ticks::CompletedMotionTick>,
    /// Server velocity replacements, retained while a replay can still reach them.
    server_motions: VecDeque<sim::MotionOverlay>,
    actor_position_pending: Option<actor_move::ActorPositionUpdate>,
    /// A server ground flag the next completed tick starts with, adopted after any pending
    /// actor position.
    server_ground_pending: Option<bool>,
    /// A Normal-mode `MovePlayer` ease the next completed tick steps.
    movement_lerp: Option<movement_lerp::MovementLerp>,
    /// Exact eased height retained while collision feet stay at that height.
    network_height: Option<movement_lerp::NetworkHeight>,
    /// Completed interpolation aim awaiting publication to the view.
    eased_rotation: Option<[f32; 2]>,
    deferred_corrections: prediction_corrections::DeferredPredictionCorrections,
    history_capacity: usize,
    /// Server sprint/sneak states awaiting adoption by the control latches.
    server_control_flags: Option<ServerControlFlags>,
    /// Accepted server posture newer than the latest completed sample.
    live_posture: ServerControlFlags,
    /// Retained server flag writes and the pending item-use value.
    server_flags: server_flags::ServerFlagAuthority,
    sync_state: posture::SyncState,
    /// Ordered writes belong to the timeline and survive actor-state replacement.
    sync_pending: Vec<posture::ServerWrite>,
    /// One admitted release waiting for a successful movement tick.
    riptide_pending: Option<RiptideRequest>,
    boosts: super::boosts::BoostTimeline,
    /// Bounded spawn-anchor depenetration state (provisional recovery
    /// policy): the pending probe, per-epoch failure budget, and any frozen
    /// embedded-anchor hold.
    anchor_state: super::anchor_probe::AnchorProbeState,
    /// Locomotion mode selector and the previous tick's sampled environment it reads.
    modes: ModeTracker,
    last_environment: sim::MovementEnvironment,
    dimension_waiting: bool,
    pub(super) prediction_sync: super::prediction_sync::PredictionSyncCountdown,
    /// The steered boat's prediction.
    vehicle: super::vehicle::VehiclePrediction,
}

impl Default for LocalPhysicsController {
    fn default() -> Self {
        Self {
            simulator: Simulator::default(),
            history: PredictionHistory::new(LOCAL_PHYSICS_HISTORY_CAPACITY)
                .expect("local physics history capacity is non-zero"),
            state: None,
            previous_position: Vec3::ZERO,
            eye_offset: eye::LocalEyeOffset::default(),
            visual_correction: visual_correction::VisualCorrection::default(),
            accumulated_seconds: 0.0,
            discard_next_elapsed: false,
            skip_travel_pending: false,
            previous_jump_held: false,
            jump_edge_pending: false,
            input_edges: Default::default(),
            jump_pulse_pending: false,
            jump_pulse_held: false,
            jump_pulse_scope: None,
            knockback_sequence: 0,
            processed_jump_arc_active: false,
            dropped_tick_count: 0,
            last_world_identity: None,
            sample_history: VecDeque::with_capacity(LOCAL_PHYSICS_HISTORY_CAPACITY),
            controller_history: VecDeque::with_capacity(LOCAL_PHYSICS_HISTORY_CAPACITY),
            replayed_speed: None,
            rewind_pending: None,
            live_climber: None,
            pending_climber: Default::default(),
            motion_ticks: VecDeque::with_capacity(MAX_LOCAL_PHYSICS_TICKS_PER_FRAME),
            motion_anchor: None,
            server_motions: VecDeque::new(),
            actor_position_pending: None,
            server_ground_pending: None,
            movement_lerp: None,
            network_height: None,
            eased_rotation: None,
            deferred_corrections: Default::default(),
            history_capacity: LOCAL_PHYSICS_HISTORY_CAPACITY,
            server_control_flags: None,
            live_posture: Default::default(),
            server_flags: Default::default(),
            sync_state: Default::default(),
            sync_pending: Vec::new(),
            riptide_pending: None,
            boosts: Default::default(),
            anchor_state: super::anchor_probe::AnchorProbeState::new(),
            modes: ModeTracker::default(),
            last_environment: sim::MovementEnvironment::default(),
            dimension_waiting: false,
            prediction_sync: Default::default(),
            vehicle: Default::default(),
        }
    }
}

impl LocalPhysicsController {
    /// Returns the prediction state retained for one authoritative tick.
    pub(super) fn retained_state(&self, tick: u64) -> Option<&PlayerState> {
        self.history.state_at(tick)
    }

    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.state.is_some()
    }

    /// Sizes the retained window from StartGame `RewindHistorySize` as vanilla's
    /// entity initializer does: its low 16 bits, zero as one, capped at 1000.
    /// Takes effect at the next reanchor.
    pub fn set_rewind_history_size(&mut self, size: i32) {
        self.history_capacity = usize::from((size as u16).clamp(1, MAX_REWIND_HISTORY_SIZE));
    }

    #[must_use]
    pub const fn history_capacity(&self) -> usize {
        self.history_capacity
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
        self.discard_next_elapsed = self.is_active();
    }

    /// Advances only when a finite, simulable server motion enters live prediction.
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
        let mut feet = self.render_feet_position()?;
        feet[1] += self.eye_offset.height(self.tick_alpha());
        Some(feet)
    }

    /// Preserves the clock phase when other actors continue during a local pause.
    pub(super) fn tick_remainder(&self) -> Duration {
        Duration::from_secs_f64(self.accumulated_seconds)
    }

    /// How far the frame sits between the last two completed ticks, `0..=1`.
    #[must_use]
    pub fn tick_alpha(&self) -> f32 {
        (self.accumulated_seconds / LOCAL_PHYSICS_TICK_SECONDS).clamp(0.0, 1.0) as f32
    }

    /// The interpolated actor origin, independent of the camera's stance offset.
    #[must_use]
    pub fn render_feet_position(&self) -> Option<[f32; 3]> {
        let state = self.state.as_ref()?;
        let alpha = (self.accumulated_seconds / LOCAL_PHYSICS_TICK_SECONDS).clamp(0.0, 1.0);
        let seat_shift = self.vehicle.seat_shift(alpha as f32);
        let feet = self.previous_position
            + (state.position - self.previous_position) * alpha
            + self.visual_correction.offset(alpha as f32)
            + Vec3::new(
                f64::from(seat_shift[0]),
                f64::from(seat_shift[1]),
                f64::from(seat_shift[2]),
            );
        Some([feet.x as f32, feet.y as f32, feet.z as f32])
    }

    #[must_use]
    pub const fn state(&self) -> Option<&PlayerState> {
        self.state.as_ref()
    }

    /// The player's width and height: the size the server last gave it, or a standing
    /// player's.
    #[must_use]
    pub fn body_size(&self) -> [f32; 2] {
        self.prediction_sync_size()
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
        let sample = self.sample_history.back()?;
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
        self.sample_history
            .iter()
            .find(|sample| sample.tick == tick)
    }

    #[must_use]
    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    #[must_use]
    pub const fn dropped_tick_count(&self) -> u64 {
        self.dropped_tick_count
    }

    #[must_use]
    pub fn network_position(&self) -> Option<[f32; 3]> {
        let state = self.state.as_ref()?;
        Some(movement_lerp::NetworkHeight::position(
            self.network_height,
            state.position,
        ))
    }

    #[must_use]
    pub const fn last_world_identity(&self) -> Option<&WorldCollisionIdentity> {
        self.last_world_identity.as_ref()
    }
}
