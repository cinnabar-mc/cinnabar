use simulation_clock::PhysicsTick;
use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};
use std::{collections::VecDeque, time::Duration};

#[cfg(test)]
use protocol::PlayerInputMode;
use protocol::{PhysicsSendIdentity, PlayerAuthInputSnapshot, PlayerInputFlags};

mod authority;
mod boosts;
pub mod bootstrap;
mod collision_registries;
pub mod control_modes;
mod control_trace;
pub mod coordination;
mod correction_plan;
mod correction_shape;
mod diagnostics;
pub mod diagnostics_config;
mod effects;
mod emote;
mod encoding;
mod input_state;
mod interaction_rotation;

pub use input_state::TickInput;
mod evidence;
pub mod local_facts;
mod locomotion;
mod mining_inventory;
mod outbox;
mod physics;
mod prediction_sync;
mod requested_breaks;
mod respawn;
pub mod session_blocks;
mod speed_authority;
mod state;
mod teleport_ack;
pub mod trace;
pub mod vehicle;
pub use authority::{PhysicsAuthorityFault, PhysicsAuthorityFaultRecord, PhysicsAuthorityGate};
pub use collision_registries::{PhysicsCollisionRegistries, PhysicsCollisionRegistryError};
pub use control_trace::{trace_local_attributes, trace_server_control};
pub use coordination::physics_authority_fault_for_frame;
pub use correction_shape::CorrectionShape;
#[cfg(test)]
pub(crate) use correction_shape::reconcile_prediction_correction;
pub use correction_shape::{
    PhysicsAnchor, reconcile_candidate_physics_correction, reconcile_physics_anchor,
};
pub use correction_shape::{
    reconcile_committed_correction, reconcile_move_player_reset, reconcile_move_player_teleport,
    reconcile_timeline_rewind, reconcile_vehicle_correction, record_prediction_correction,
    settle_server_writes,
};
pub use diagnostics::{
    CorrectionContext, CorrectionContextLine, CorrectionContextLog, CorrectionKind,
    CorrectionPacket, note_correction, note_motion,
};
pub use effects::{
    BoostSpan, LocalMovementEffectTimeline, MeleeEffects, MiningEffects, MovementBoost,
};
use encoding::{HeldInput, input_flags};
use evidence::PhysicsTickSampleEvidence;
pub use evidence::{PhysicsTickEvidence, PhysicsTickEvidenceContext};
pub use locomotion::{ModeIntent, RideKind};
pub use mining_inventory::MiningRevocations;
pub use outbox::MovementSendError;
pub use outbox::OUTBOX_CAPACITY;
#[cfg(any(test, feature = "test-support"))]
pub use outbox::flush_player_auth_inputs;
pub use outbox::{
    InteractionSample, MovementOutboxReconciliation, UnsentSampleView,
    flush_player_auth_inputs_guarded,
};
pub(crate) use physics::Edit;
pub use physics::{
    KeyboardCamera, LocalPhysicsController, LocalPhysicsFrame, MAX_LOCAL_PHYSICS_TICKS_PER_FRAME,
    MovementEffectSource, PhysicsCorrectionMode, PhysicsCorrectionOutcome, PhysicsMotionSample,
    PhysicsMovementSample, PhysicsSampleContext, physics_movement_input, player_pose_eye_drop,
};
pub use prediction_sync::{send_movement_prediction_sync, send_movement_prediction_sync_for_actor};
use sim::WorldCollisionIdentity;
pub use speed_authority::LocalMovementSpeedAuthority;
pub(crate) use speed_authority::MovementSpeedUpdate;
pub use state::{PoseFlags, ProcessedMovementState};
pub use teleport_ack::ServerTeleportKind;
use tokio::sync::watch;
pub use trace::note_click_drop;
#[cfg(any(test, feature = "test-support"))]
pub use trace::trace_line_if;
pub use trace::{pending_trace_line, write_trace_line};

/// Origin of a movement sample and the authority allowed to transmit it.
///
/// The pre-session default is deliberately non-authoritative. StartGame
/// selects production physics only after the collision registry and server
/// anchor are available.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MovementSource {
    #[default]
    FreeCamera,
    Physics,
}

#[derive(Debug, Clone, PartialEq)]
struct QueuedPhysicsSample {
    /// Elapsed application time of the frame that sampled this tick.
    sampled_at: Option<Duration>,
    session_generation: u64,
    snapshot: PlayerAuthInputSnapshot,
    waited_for_terrain: bool,
    displacement: [f32; 3],
    world_identity: WorldCollisionIdentity,
    evidence: PhysicsTickSampleEvidence,
    /// Effects in force before this tick, retained even if interaction admission waits a frame.
    mining_effects: Option<MiningEffects>,
    mining: Option<crate::mining::QueuedMiningInteraction>,
}

#[derive(Debug, Clone, PartialEq)]
struct SentPhysicsSample {
    session_generation: u64,
    tick: u64,
    position: [f32; 3],
    world_identity: WorldCollisionIdentity,
}

#[derive(Debug, Clone, PartialEq)]
struct PendingPhysicsSend {
    identity: PhysicsSendIdentity,
    sample: QueuedPhysicsSample,
    evidence: PhysicsTickEvidence,
    retry_after_cancellation: bool,
}

/// Completed samples from admission through socket handoff and sent history.
#[derive(Debug, Clone)]
struct SampleQueues {
    outbox: VecDeque<QueuedPhysicsSample>,
    pending_sends: VecDeque<PendingPhysicsSend>,
    sent_history: VecDeque<SentPhysicsSample>,
    tick_evidence: VecDeque<PhysicsTickEvidence>,
}

/// Dropped-tick and sent-packet totals for the session.
#[derive(Debug, Clone)]
struct PacketCounts {
    dropped_tick_count: u64,
    sent_free_camera_packet_count: u64,
    sent_physics_packet_count: u64,
}

/// Authority generations and the publishers that announce them.
#[derive(Debug, Clone)]
struct AuthorityEpochs {
    reanchor_epoch: PositionAuthorityGeneration,
    /// Advances only when queued interactions are revoked; replayed corrections keep it.
    interaction_epoch: PositionAuthorityGeneration,
    epoch_publisher: watch::Sender<PositionAuthorityGeneration>,
    mining_epoch_publisher: watch::Sender<u64>,
}

/// Teleport acknowledgements owed to the server and their diagnostics.
#[derive(Debug, Clone)]
struct TeleportAcks {
    teleport_ack_enabled: bool,
    pending_teleport_acks: VecDeque<teleport_ack::TeleportAckPending>,
    teleport_acks_expired: u64,
    replayed_corrections_observed: u64,
    unmarked_move_players_observed: u64,
}

/// A held item release and the riptide launch it admitted.
#[derive(Debug, Clone)]
struct ReleaseFence {
    held_release: Option<outbox::HeldRelease>,
    /// A sent release keeps its launch until the following movement reaches the socket.
    admitted_riptide: Option<physics::RiptideRequest>,
    written_riptide_tick: Option<u64>,
}

/// Input the next snapshots report besides the completed sample.
#[derive(Debug, Clone)]
struct StagedInput {
    next_tick_flags: PlayerInputFlags,
    next_tick_rotation: Option<(f32, f32)>,
    next_tick_click_aim: Option<[f32; 2]>,
    emote_ticks: u32,
    /// The touch control mode's interaction model, reported while input is touch.
    touch_interaction_model: protocol::PlayerInteractionModel,
}

/// Bounded retry FIFO for completed, fixed-tick physics samples.
///
/// There is intentionally no render-frame interpolation/enqueue path here:
/// only a completed simulator tick carrying immutable collision identity may
/// become a `PlayerAuthInput` candidate.
///
/// Production construction requires the network-owned authority epoch
/// publisher, so a publisher-less ticker cannot silently skip invalidation.
///
/// ```compile_fail
/// let _ticker = gameplay::movement::MovementTicker::default();
/// ```
#[derive(Debug, Clone)]
pub struct MovementTicker {
    session_active: bool,
    source: MovementSource,
    session_generation: u64,
    next_tick: u64,
    previous_position: [f32; 3],
    previous_input: HeldInput,
    queues: SampleQueues,
    counts: PacketCounts,
    outbox_reconciliation: MovementOutboxReconciliation,
    remote_closed: bool,
    pending_fault: Option<PhysicsAuthorityFaultRecord>,
    next_admission_id: u64,
    epochs: AuthorityEpochs,
    terminal_drain: bool,
    pending_control_fence: bool,
    teleport: TeleportAcks,
    revoked_mining: MiningRevocations,
    release: ReleaseFence,
    staged: StagedInput,
    /// Recent tick-end states, the single source of build actions' pre-tick state.
    tick_ends: outbox::TickEnds,
}

#[cfg(test)]
impl Default for MovementTicker {
    fn default() -> Self {
        let (epoch_publisher, _epoch_receiver) =
            watch::channel(PositionAuthorityGeneration::default());
        Self::with_epoch_publisher(epoch_publisher)
    }
}

impl MovementTicker {
    pub fn with_epoch_publisher(
        epoch_publisher: watch::Sender<PositionAuthorityGeneration>,
    ) -> Self {
        let (mining_epoch_publisher, _mining_epoch_receiver) = watch::channel(0);
        Self {
            session_active: false,
            source: MovementSource::default(),
            session_generation: 0,
            next_tick: 0,
            previous_position: [0.0; 3],
            previous_input: HeldInput::default(),
            queues: SampleQueues {
                outbox: VecDeque::with_capacity(OUTBOX_CAPACITY),
                pending_sends: VecDeque::with_capacity(OUTBOX_CAPACITY),
                sent_history: VecDeque::with_capacity(OUTBOX_CAPACITY),
                tick_evidence: VecDeque::with_capacity(OUTBOX_CAPACITY),
            },
            counts: PacketCounts {
                dropped_tick_count: 0,
                sent_free_camera_packet_count: 0,
                sent_physics_packet_count: 0,
            },
            outbox_reconciliation: MovementOutboxReconciliation::NotAuthoritative,
            remote_closed: false,
            pending_fault: None,
            next_admission_id: 0,
            epochs: AuthorityEpochs {
                reanchor_epoch: PositionAuthorityGeneration::default(),
                interaction_epoch: PositionAuthorityGeneration::default(),
                epoch_publisher,
                mining_epoch_publisher,
            },
            terminal_drain: false,
            pending_control_fence: false,
            teleport: TeleportAcks {
                teleport_ack_enabled: teleport_ack::enabled_from_env(),
                pending_teleport_acks: VecDeque::new(),
                teleport_acks_expired: 0,
                replayed_corrections_observed: 0,
                unmarked_move_players_observed: 0,
            },
            revoked_mining: MiningRevocations::default(),
            release: ReleaseFence {
                held_release: None,
                admitted_riptide: None,
                written_riptide_tick: None,
            },
            staged: StagedInput {
                next_tick_flags: PlayerInputFlags::NONE,
                next_tick_rotation: None,
                next_tick_click_aim: None,
                emote_ticks: 0,
                touch_interaction_model: protocol::PlayerInteractionModel::default(),
            },
            tick_ends: outbox::TickEnds::default(),
        }
    }

    pub fn reset(
        &mut self,

        session_generation: u64,
        initial_server_tick: u64,
        initial_position: [f32; 3],
    ) {
        self.position_authority_changed();
        self.release.held_release = None;
        self.release.admitted_riptide = None;
        self.release.written_riptide_tick = None;
        self.session_active = true;
        self.session_generation = session_generation;
        self.next_tick = initial_server_tick.saturating_add(1);
        self.previous_position = initial_position;
        self.previous_input = HeldInput::default();
        self.queues.outbox.clear();
        self.queues.pending_sends.clear();
        self.revoked_mining = MiningRevocations::default();
        self.queues.sent_history.clear();
        self.queues.tick_evidence.clear();
        self.counts.dropped_tick_count = 0;
        self.counts.sent_free_camera_packet_count = 0;
        self.counts.sent_physics_packet_count = 0;
        self.outbox_reconciliation = MovementOutboxReconciliation::NotAuthoritative;
        self.remote_closed = false;
        self.pending_fault = None;
        self.next_admission_id = 0;
        self.terminal_drain = false;
        self.pending_control_fence = false;
        self.clear_pending_teleport_ack();
        self.stop_emote();
        self.anchor_tick_end(initial_position);
    }

    pub fn deactivate(&mut self) {
        self.position_authority_changed();
        self.release.held_release = None;
        self.release.admitted_riptide = None;
        self.release.written_riptide_tick = None;
        self.session_active = false;
        self.queues.outbox.clear();
        self.queues.pending_sends.clear();
        self.queues.sent_history.clear();
        self.outbox_reconciliation = MovementOutboxReconciliation::NotAuthoritative;
        self.previous_input = HeldInput::default();
        self.terminal_drain = false;
        self.pending_control_fence = false;
        self.clear_pending_teleport_ack();
        self.stop_emote();
        self.tick_ends.clear();
    }

    /// Latches a remote-initiated close of an active, authorized physics
    /// session: [`Self::outbox_reconciliation`] then reports
    /// [`MovementOutboxReconciliation::RemoteClosed`] through teardown and the
    /// deactivated flush path until the next session reset.
    ///
    /// Local shutdowns, send-side failures, pre-session tickers, authority
    /// faults (which already demote the source), and FreeCamera sessions never
    /// latch this classification.
    pub fn note_remote_session_close(&mut self) {
        if self.session_active
            && matches!(self.source, MovementSource::Physics)
            && self.pending_fault.is_none()
        {
            self.remote_closed = true;
        }
    }

    /// Selects the source allowed to drive outbound movement.
    ///
    /// Changing authority always discards queued/history state so samples from
    /// the prior source cannot cross the boundary. Production StartGame
    /// explicitly selects [`MovementSource::Physics`]; `--freecam` and
    /// auto-fly acceptance explicitly retain [`MovementSource::FreeCamera`].
    pub fn set_source(&mut self, source: MovementSource) {
        if self.source == source {
            return;
        }
        self.position_authority_changed();
        self.source = source;
        self.previous_input = HeldInput::default();
        self.queues.outbox.clear();
        self.queues.sent_history.clear();
        self.outbox_reconciliation = match source {
            MovementSource::Physics => MovementOutboxReconciliation::Drained,
            MovementSource::FreeCamera => MovementOutboxReconciliation::NotAuthoritative,
        };
        if matches!(source, MovementSource::FreeCamera) {
            self.clear_pending_teleport_ack();
        }
        self.terminal_drain = false;
        self.pending_control_fence = false;
        self.anchor_tick_end(self.previous_position);
    }

    pub fn snap_non_authoritative_anchor(&mut self, tick: u64, position: [f32; 3]) {
        if !self.session_active {
            return;
        }
        self.position_authority_changed();
        self.next_tick = tick.saturating_add(1);
        self.previous_position = position;
        self.previous_input = HeldInput::default();
        self.queues.outbox.clear();
        self.queues.sent_history.clear();
        self.anchor_tick_end(position);
    }

    /// Queues a fixture sample when no application sampling clock is available.
    #[cfg(any(test, feature = "test-support"))]
    pub fn enqueue_completed_physics(
        &mut self,
        completed: PhysicsMovementSample,
    ) -> Result<(), PhysicsAuthorityFault> {
        self.enqueue_completed_physics_at(completed, None, None, None)
    }

    /// Retains the frame's sampling time and the aim it reports with the completed tick through
    /// transport retries.
    fn enqueue_completed_physics_at(
        &mut self,
        completed: PhysicsMovementSample,
        sampled_at: Option<Duration>,
        interaction_aim: Option<[f32; 3]>,
        mining_effects: Option<MiningEffects>,
    ) -> Result<(), PhysicsAuthorityFault> {
        if !self.accepting_physics_admissions() {
            return Err(PhysicsAuthorityFault::Unauthorized);
        }
        if completed.tick != self.next_tick {
            let fault = PhysicsAuthorityFault::TickMismatch {
                expected: self.next_tick,
                actual: completed.tick,
            };
            self.fail_physics_authority(&fault);
            return Err(fault);
        }
        if self.pending_count() == OUTBOX_CAPACITY {
            let fault = PhysicsAuthorityFault::OutboxOverflow;
            self.fail_physics_authority(&fault);
            return Err(fault);
        }
        if !completed.position.into_iter().all(f32::is_finite)
            || !completed.movement.into_iter().all(f32::is_finite)
            || !completed.velocity.into_iter().all(f32::is_finite)
            || !completed.move_vector.into_iter().all(f32::is_finite)
            || !completed.raw_move_vector.into_iter().all(f32::is_finite)
            || !completed
                .analogue_move_vector
                .into_iter()
                .all(f32::is_finite)
            || !completed.camera_orientation.into_iter().all(f32::is_finite)
            || ![completed.pitch, completed.yaw, completed.head_yaw]
                .into_iter()
                .chain(completed.live_facing())
                .chain(completed.live_camera_orientation())
                .chain(completed.live_analogue_move_vector())
                .all(f32::is_finite)
        {
            let fault = PhysicsAuthorityFault::InvalidCompletedSample;
            self.fail_physics_authority(&fault);
            return Err(fault);
        }
        self.observe_admitted_tick_for_teleport_ack();
        let snapshot = self.snapshot(&completed, interaction_aim);
        let jump_started = snapshot.flags.bits() & PlayerInputFlags::START_JUMPING.bits() != 0
            || completed.jump_repeated;
        let evidence = PhysicsTickSampleEvidence {
            session_generation: self.session_generation,
            tick: snapshot.tick,
            network_position: snapshot.position,
            input_mode: snapshot.input_mode,
            movement: snapshot.move_vector,
            jump_held: snapshot.flags.bits() & PlayerInputFlags::JUMP_DOWN.bits() != 0,
            grounded_before_tick: completed.grounded_before_tick,
            grounded_after_tick: completed.grounded_after_tick,
            jump_started,
            jump_repeated: completed.jump_repeated,
            jump_released: snapshot.flags.bits() & PlayerInputFlags::JUMP_RELEASED_RAW.bits() != 0,
        };
        self.queues.outbox.push_back(QueuedPhysicsSample {
            sampled_at,
            session_generation: self.session_generation,
            snapshot,
            waited_for_terrain: completed.input.terrain_wait.is_some(),
            displacement: completed.movement,
            world_identity: completed.world_identity,
            evidence,
            mining_effects,
            mining: None,
        });
        Ok(())
    }

    fn fail_physics_authority(&mut self, fault: &PhysicsAuthorityFault) {
        if self.pending_fault.is_none() {
            tracing::warn!(
                ?fault,
                session_generation = self.session_generation,
                next_tick = self.next_tick,
                pending_count = self.pending_count(),
                "local physics authority failed closed"
            );
            self.pending_fault = Some(PhysicsAuthorityFaultRecord {
                session_generation: self.session_generation,
                fault: fault.clone(),
                next_tick: self.next_tick,
                pending_count: self.pending_count(),
            });
        }
        self.position_authority_changed();
        self.source = MovementSource::FreeCamera;
        self.tick_ends.clear();
        self.queues.outbox.clear();
        self.queues.sent_history.clear();
        self.outbox_reconciliation = MovementOutboxReconciliation::NotAuthoritative;
        self.previous_input = HeldInput::default();
        self.clear_pending_teleport_ack();
    }

    fn snapshot(
        &mut self,
        sample: &PhysicsMovementSample,
        interaction_aim: Option<[f32; 3]>,
    ) -> PlayerAuthInputSnapshot {
        let current_input = HeldInput::from(sample);
        // Samples carry right-positive x; the wire vectors are left-positive.
        let wire = |vector: [f32; 2]| [if vector[0] == 0.0 { 0.0 } else { -vector[0] }, vector[1]];
        let move_vector = encoding::wire_move_vector(sample.move_vector);
        let analogue_move_vector = wire(sample.analogue_move_vector);
        let live_analogue = wire(sample.live_analogue_move_vector());
        let raw_move_vector = if live_analogue == [0.0; 2] {
            wire(semantic_input::clamp_movement_vector(
                sample.raw_move_vector,
            ))
        } else {
            live_analogue
        };
        let (pitch, yaw) = self
            .staged
            .next_tick_rotation
            .take()
            .unwrap_or((sample.pitch, sample.yaw));
        let interact_rotation = self
            .staged
            .next_tick_click_aim
            .take()
            .or_else(|| interaction_aim.and_then(interaction_rotation::from_direction))
            .unwrap_or_else(|| interaction_rotation::from_facing(sample.live_facing()));
        let interaction_model = self.staged.touch_interaction_model;
        let snapshot = PlayerAuthInputSnapshot {
            tick: self.next_tick,
            position: sample.position,
            // Vanilla sends the end-of-tick velocity as the position delta.
            delta: sample.velocity,
            move_vector,
            analogue_move_vector,
            raw_move_vector,
            pitch,
            yaw,
            head_yaw: sample.head_yaw,
            camera_orientation: sample.camera_orientation,
            interact_rotation,
            flags: input_flags(sample, self.previous_input)
                | Self::block_breaking_delay_flag(interaction_model)
                | self.take_next_tick_flags()
                | self.advance_emote_input(),
            input_mode: sample.input_mode,
            interaction_model,
            vehicle: sample.processed.vehicle.map(|vehicle| vehicle.input()),
        };
        self.next_tick = self.next_tick.saturating_add(1);
        self.previous_position = sample.position;
        self.previous_input = current_input;
        self.tick_ends.record(UnsentSampleView::from_parts(
            snapshot.tick,
            snapshot.position,
            snapshot.delta,
            sample.movement,
            snapshot.flags,
        ));
        snapshot
    }

    pub const fn physics_is_authorized(&self) -> bool {
        self.session_active && matches!(self.source, MovementSource::Physics)
    }

    pub fn enforce_local_physics_authority(&self, local_physics: &mut LocalPhysicsController) {
        if !self.physics_is_authorized() {
            local_physics.deactivate();
        }
    }

    #[must_use]
    fn pop_pending(&mut self) -> Option<QueuedPhysicsSample> {
        self.queues.outbox.pop_front()
    }

    fn next_send_identity(&self, sample: &QueuedPhysicsSample) -> PhysicsSendIdentity {
        PhysicsSendIdentity {
            session_generation: SessionGeneration::new(sample.session_generation),
            tick: PhysicsTick::new(sample.snapshot.tick),
            admission_id: self.next_admission_id,
            reanchor_epoch: self.epochs.reanchor_epoch,
        }
    }

    fn note_command_admitted(
        &mut self,
        identity: PhysicsSendIdentity,
        sample: QueuedPhysicsSample,
        context: PhysicsTickEvidenceContext,
    ) {
        debug_assert!(self.queues.pending_sends.len() < OUTBOX_CAPACITY);
        self.next_admission_id = self.next_admission_id.saturating_add(1);
        let staged = sample.evidence;
        let evidence = PhysicsTickEvidence {
            session_generation: staged.session_generation,
            tick: staged.tick,
            network_position: staged.network_position,
            input_mode: staged.input_mode,
            movement: staged.movement,
            jump_held: staged.jump_held,
            grounded_before_tick: staged.grounded_before_tick,
            grounded_after_tick: staged.grounded_after_tick,
            jump_started: staged.jump_started,
            jump_repeated: staged.jump_repeated,
            jump_released: staged.jump_released,
            context,
        };
        self.queues.pending_sends.push_back(PendingPhysicsSend {
            identity,
            sample,
            evidence,
            retry_after_cancellation: false,
        });
    }

    fn restore_admitted(
        &mut self,
        identity: PhysicsSendIdentity,
    ) -> Result<QueuedPhysicsSample, PhysicsAuthorityFault> {
        let pending = self
            .queues
            .pending_sends
            .pop_back()
            .filter(|pending| pending.identity == identity)
            .ok_or(PhysicsAuthorityFault::PendingTickMismatch {
                expected: identity.tick.get(),
                actual: self
                    .queues
                    .pending_sends
                    .back()
                    .map_or(0, |pending| pending.identity.tick.get()),
            })?;
        self.next_admission_id = self.next_admission_id.saturating_sub(1);
        Ok(pending.sample)
    }

    pub fn resolve_cancelled_physics_send(
        &mut self,
        identity: PhysicsSendIdentity,
        definitely_unsent: bool,
    ) -> bool {
        if self
            .queues
            .pending_sends
            .front()
            .is_none_or(|pending| pending.identity != identity)
        {
            return false;
        }
        if !definitely_unsent {
            self.queues.pending_sends.pop_front();
            self.fail_physics_authority(&PhysicsAuthorityFault::IndeterminatePhysicsSend {
                tick: identity.tick.get(),
            });
            return true;
        }
        let pending = self
            .queues
            .pending_sends
            .pop_front()
            .expect("matching pending socket cancellation was checked");
        // A definitely-unsent replay remains required work even when terminal
        // drain has closed transmission. Restoring it keeps the existing
        // terminal deadline fail-closed instead of manufacturing `Drained`.
        if pending.retry_after_cancellation
            && self.physics_is_authorized()
            && pending.sample.session_generation == self.session_generation
            && self.retry_replayed_sample(pending.sample).is_err()
        {
            self.fail_physics_authority(&PhysicsAuthorityFault::OutboxOverflow);
            return true;
        }
        self.refresh_outbox_reconciliation();
        true
    }

    /// Reanchors movement without allowing queued pre-anchor commands or input
    /// edges to cross the new authoritative position.
    pub fn reanchor_surface_spawn(&mut self, tick: u64, position: [f32; 3]) {
        self.position_authority_changed();
        self.next_tick = self.next_tick.max(tick.saturating_add(1));
        self.previous_position = position;
        self.previous_input = HeldInput::default();
        self.queues.outbox.clear();
        self.queues.sent_history.clear();
        self.anchor_tick_end(position);
        self.refresh_outbox_reconciliation();
    }

    pub fn begin_terminal_drain(&mut self) {
        if self.physics_is_authorized() {
            self.terminal_drain = true;
            self.refresh_outbox_reconciliation();
        }
    }

    pub fn accepting_physics_admissions(&self) -> bool {
        self.physics_is_authorized()
            && !self.terminal_drain
            && !self.has_unresolved_position_authority_change()
    }
    /// Pauses new simulation while previously completed inputs can still drain.
    pub fn set_control_fence_pending(&mut self, pending: bool) {
        self.pending_control_fence = pending;
    }

    pub fn can_advance_physics_frame(&self) -> bool {
        !self.pending_control_fence
            && self.accepting_physics_admissions()
            && self.pending_count()
                <= OUTBOX_CAPACITY.saturating_sub(MAX_LOCAL_PHYSICS_TICKS_PER_FRAME)
    }

    fn has_unresolved_position_authority_change(&self) -> bool {
        self.queues
            .pending_sends
            .iter()
            .any(|pending| pending.identity.reanchor_epoch != self.epochs.reanchor_epoch)
    }

    fn refresh_outbox_reconciliation(&mut self) {
        if !self.physics_is_authorized() {
            self.outbox_reconciliation = MovementOutboxReconciliation::NotAuthoritative;
        } else if !self.queues.outbox.is_empty() {
            self.outbox_reconciliation = MovementOutboxReconciliation::BudgetDeferred;
        } else if !self.queues.pending_sends.is_empty() {
            self.outbox_reconciliation = MovementOutboxReconciliation::SocketPending;
        } else {
            self.outbox_reconciliation = MovementOutboxReconciliation::Drained;
        }
    }

    fn retry_front(&mut self, sample: QueuedPhysicsSample) -> Result<(), Box<QueuedPhysicsSample>> {
        if !self.physics_is_authorized() || self.queues.outbox.len() == OUTBOX_CAPACITY {
            return Err(Box::new(sample));
        }
        self.queues.outbox.push_front(sample);
        Ok(())
    }

    fn retry_replayed_sample(
        &mut self,
        sample: QueuedPhysicsSample,
    ) -> Result<(), Box<QueuedPhysicsSample>> {
        if !self.physics_is_authorized() || self.pending_count() == OUTBOX_CAPACITY {
            return Err(Box::new(sample));
        }
        let insertion = self
            .queues
            .outbox
            .iter()
            .position(|queued| queued.snapshot.tick > sample.snapshot.tick)
            .unwrap_or(self.queues.outbox.len());
        self.queues.outbox.insert(insertion, sample);
        Ok(())
    }

    #[must_use]
    #[cfg(test)]
    #[allow(dead_code)]
    fn peek_pending(&self) -> Option<&QueuedPhysicsSample> {
        self.queues.outbox.front()
    }

    #[must_use]
    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_snapshots(&self) -> Vec<PlayerAuthInputSnapshot> {
        self.queues
            .outbox
            .iter()
            .map(|sample| sample.snapshot)
            .collect()
    }

    #[must_use]
    #[cfg(test)]
    fn pending_samples(&self) -> Vec<QueuedPhysicsSample> {
        self.queues.outbox.iter().cloned().collect()
    }

    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.queues
            .outbox
            .len()
            .saturating_add(self.queues.pending_sends.len())
    }

    /// Whether completed inputs still await admission to the network FIFO.
    pub fn has_unsent_inputs(&self) -> bool {
        !self.queues.outbox.is_empty()
    }

    #[must_use]
    pub fn take_tick_evidence(&mut self) -> Vec<PhysicsTickEvidence> {
        self.queues.tick_evidence.drain(..).collect()
    }

    /// Releases admitted tick evidence without allocating a copy for a discarded batch.
    pub fn discard_tick_evidence(&mut self) {
        self.queues.tick_evidence.clear();
    }

    #[must_use]
    pub const fn session_generation(&self) -> u64 {
        self.session_generation
    }

    #[must_use]
    pub const fn source(&self) -> MovementSource {
        self.source
    }

    #[must_use]
    pub const fn dropped_tick_count(&self) -> u64 {
        self.counts.dropped_tick_count
    }

    #[must_use]
    pub const fn sent_free_camera_packet_count(&self) -> u64 {
        self.counts.sent_free_camera_packet_count
    }

    #[must_use]
    pub const fn sent_physics_packet_count(&self) -> u64 {
        self.counts.sent_physics_packet_count
    }

    #[must_use]
    pub const fn outbox_reconciliation(&self) -> MovementOutboxReconciliation {
        if self.remote_closed {
            MovementOutboxReconciliation::RemoteClosed
        } else {
            self.outbox_reconciliation
        }
    }

    pub fn note_full_restore(&mut self) {
        debug_assert_eq!(
            self.outbox_reconciliation,
            MovementOutboxReconciliation::TransportRestored
        );
        self.outbox_reconciliation = MovementOutboxReconciliation::FullRestored;
    }

    /// The next movement tick to be simulated and queued.
    #[must_use]
    pub const fn next_tick(&self) -> u64 {
        self.next_tick
    }

    /// Last admitted movement tick, shared by held-use timing and its rendered animation.
    pub const fn completed_tick(&self) -> u64 {
        self.next_tick.saturating_sub(1)
    }

    #[must_use]
    pub fn take_authority_fault(&mut self) -> Option<PhysicsAuthorityFaultRecord> {
        self.pending_fault.take()
    }

    #[must_use]
    pub fn pending_authority_fault(&self) -> Option<&PhysicsAuthorityFaultRecord> {
        self.pending_fault.as_ref()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub const fn reanchor_epoch(&self) -> PositionAuthorityGeneration {
        self.epochs.reanchor_epoch
    }

    pub fn record_physics_fault(&mut self, fault: PhysicsAuthorityFault) {
        self.fail_physics_authority(&fault);
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod contextual_placement_tests;
#[cfg(test)]
mod correction_tests;
#[cfg(test)]
mod effects_tests;
#[cfg(test)]
mod embedded_placement_tests;
#[cfg(test)]
mod integration_tests;
#[cfg(test)]
mod interaction_replay_tests;
#[cfg(test)]
mod locomotion_tests;
#[cfg(test)]
mod settle_tests;
#[cfg(test)]
mod state_tests;
#[cfg(test)]
mod teleport_ack_tests;

#[cfg(test)]
mod zeqa_tests;

#[cfg(any(test, feature = "test-support"))]
pub use teleport_ack::TELEPORT_ACK_ADMITTED_TICK_BUDGET;

mod frame;
use frame::camera_yaw;
pub use frame::{
    LocomotionState, PhysicsFrameHold, PhysicsFrameInput, SeatedInteractions, frame_simulates_tick,
};

#[cfg(test)]
mod input_state_tests;
