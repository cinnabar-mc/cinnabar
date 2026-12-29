//! Classification and reconciliation of committed local-player corrections and
//! other tick-stamped timeline edits into prediction and the outbox.

use protocol::PLAYER_NETWORK_OFFSET;
use sim::CollisionWorld;

use super::correction_plan::UnsentInputs;
use super::physics::{self, LocalPhysicsController};
use super::{
    MovementTicker, PhysicsAuthorityFault, PhysicsCorrectionMode, PhysicsCorrectionOutcome,
};

const _: () = assert!(sim::PLAYER_NETWORK_OFFSET == PLAYER_NETWORK_OFFSET);

/// How one committed correction must be applied to prediction state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrectionShape {
    /// Position, motion and ground flag match the retained frame within the
    /// vanilla epsilon, so nothing is replayed and no state is touched.
    Confirmed,
    /// Replace the retained authoritative state and replay later inputs,
    /// regardless of the distance between predicted and corrected positions.
    Replay,
}

/// Squared distance within which vanilla treats a correction's position and
/// motion as already matching the retained frame.
pub(super) const CORRECTION_MATCH_EPSILON_SQUARED: f32 = 1.0e-5;

impl LocalPhysicsController {
    /// Classifies one committed correction against prediction state retained
    /// for the correction's own authoritative tick.
    ///
    /// Matching position, motion (when carried) and ground flag within the
    /// vanilla epsilon needs no replay. A missing retained tick selects replay
    /// so the not-retained policy decides instead of unrelated current state.
    #[must_use]
    pub fn correction_shape(
        &self,
        network_position: [f32; 3],
        correction_tick: u64,
        on_ground: bool,
        velocity: Option<[f32; 3]>,
    ) -> CorrectionShape {
        // Invalid anchors are rejected before reconciliation mutates state. A rewind that is
        // already due takes every further correction with it.
        if !network_position.into_iter().all(f32::is_finite) || self.rewind_is_due() {
            return CorrectionShape::Replay;
        }
        // A ridden tick cannot replay, but a correction that matches its record still confirms it.
        let Some(state) = self
            .state_after(correction_tick)
            .or_else(|| self.recorded_after(correction_tick))
        else {
            return CorrectionShape::Replay;
        };
        let current = [
            state.position.x as f32,
            state.position.y as f32 + PLAYER_NETWORK_OFFSET,
            state.position.z as f32,
        ];
        let position_error = squared_distance(current, network_position);
        let velocity_matches = velocity.is_none_or(|velocity| {
            let retained = [
                state.velocity.x as f32,
                state.velocity.y as f32,
                state.velocity.z as f32,
            ];
            squared_distance(retained, velocity) <= CORRECTION_MATCH_EPSILON_SQUARED
        });
        if position_error <= CORRECTION_MATCH_EPSILON_SQUARED
            && velocity_matches
            && state.on_ground == on_ground
        {
            return CorrectionShape::Confirmed;
        }
        CorrectionShape::Replay
    }
}

/// Compares positions or velocities in the packet's float precision.
fn squared_distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

/// Applies one committed correction to prediction according to its shape.
///
/// `Ok(None)` means the correction confirmed the current prediction and
/// deliberately mutated nothing — no replay, no interpolation re-anchor, no
/// settle-window engagement. `Ok(Some(_))` reports the applied outcome for
/// evidence attribution.
pub fn reconcile_committed_correction(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    network_position: [f32; 3],
    correction_tick: u64,
    on_ground: bool,
    velocity: Option<[f32; 3]>,
    world: &impl CollisionWorld,
) -> Result<Option<PhysicsCorrectionOutcome>, PhysicsAuthorityFault> {
    let shape = physics.correction_shape(network_position, correction_tick, on_ground, velocity);
    if shape != CorrectionShape::Confirmed {
        super::diagnostics::note_correction(
            super::diagnostics::CorrectionKind::Correct,
            correction_tick,
            network_position,
            on_ground,
            physics.sample_at(correction_tick),
        );
    }
    let mode = match shape {
        CorrectionShape::Confirmed => return Ok(None),
        CorrectionShape::Replay => PhysicsCorrectionMode::ReplayIfRetained,
    };
    reconcile_physics_anchor(
        ticker,
        physics,
        PhysicsAnchor {
            network_position,
            tick: correction_tick,
            on_ground,
            velocity,
        },
        mode,
        world,
    )
    .map(Some)
}

/// Enters one `CorrectPlayerMovePrediction` into prediction, for the rewind before the next tick.
///
/// Returns whether the correction differs from the prediction. Old and zero ticks are discarded.
pub fn record_prediction_correction(
    ticker: &MovementTicker,
    physics: &mut LocalPhysicsController,
    anchor: PhysicsAnchor,
) -> Result<bool, PhysicsAuthorityFault> {
    if !physics.names_a_frame(anchor.tick) {
        super::diagnostics::note_dropped_correction(anchor.tick);
        return Ok(false);
    }
    if !ticker.physics_is_authorized() {
        return Err(PhysicsAuthorityFault::Unauthorized);
    }
    if !anchor.network_position.into_iter().all(f32::is_finite) {
        return Err(PhysicsAuthorityFault::CorrectionReplayFailed);
    }
    let recorded = physics.record_correction(anchor);
    if recorded {
        super::diagnostics::note_correction(
            super::diagnostics::CorrectionKind::Correct,
            anchor.tick,
            anchor.network_position,
            anchor.on_ground,
            physics.sample_at(anchor.tick),
        );
    }
    Ok(recorded)
}

/// Records a correction and runs the rewind it asks for, as the start of the next tick does.
#[cfg(test)]
pub(crate) fn reconcile_prediction_correction(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    network_position: [f32; 3],
    tick: u64,
    on_ground: bool,
    velocity: [f32; 3],
    world: &impl CollisionWorld,
) -> Result<Option<PhysicsCorrectionOutcome>, PhysicsAuthorityFault> {
    let anchor = PhysicsAnchor {
        network_position,
        tick,
        on_ground,
        velocity: Some(velocity),
    };
    record_prediction_correction(ticker, physics, anchor)?;
    Ok(settle_server_writes(ticker, physics, world))
}

/// Starts a tick as vanilla does: the rewind the server's writes ask for, then the actor data
/// that arrived with them. Returns the outcome of the rewind.
///
/// Every completed tick already sent its input, so the rewind changes none of them.
pub fn settle_server_writes(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    world: &impl CollisionWorld,
) -> Option<PhysicsCorrectionOutcome> {
    let outcome = physics
        .due_rewind()
        .and_then(|tick| run_due_rewind(ticker, physics, tick, world));
    if ticker.physics_is_authorized() {
        for data in physics.take_actor_data() {
            if let Some(edited) = physics.apply_server_movement_flags(data.tick, data.flags) {
                physics.note_edit(edited, physics::Edit::Noted);
            }
            if let Some(dimensions) = data.dimensions {
                physics.note_server_dimensions(dimensions);
            }
        }
    }
    outcome
}

/// Rewinds to `tick`, or places the player at the server's newest position when the replay fails.
fn run_due_rewind(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    tick: u64,
    world: &impl CollisionWorld,
) -> Option<PhysicsCorrectionOutcome> {
    let fault = match rewind_timeline(ticker, physics, tick, UnsentInputs::Keep, world) {
        Ok(outcome) => {
            ticker.note_committed_correction_outcome(outcome);
            return Some(outcome);
        }
        Err(fault) => fault,
    };
    let Some(anchor) = physics.latest_position_write() else {
        tracing::debug!(
            ?fault,
            tick,
            "the rewind failed, so its writes apply live only"
        );
        physics.postpone_rewind();
        return None;
    };
    tracing::warn!(
        ?fault,
        tick,
        "movement replay failed; snapping correction to the current tick"
    );
    let stands_still = physics.skips_next_travel_tick();
    let outcome = reconcile_anchor(
        ticker,
        physics,
        anchor,
        PhysicsCorrectionMode::Snap,
        UnsentInputs::Keep,
        world,
    )
    .ok()?;
    if stands_still {
        // The input that acknowledges a teleport is still to come, and reports its target.
        physics.skip_next_travel_tick();
    }
    ticker.note_committed_correction_outcome(outcome);
    Some(outcome)
}

/// Live-to-target distance from which a teleport `MovePlayer` clears retained history.
const MOVE_PLAYER_RESET_DISTANCE: f32 = 16.0;

/// Enters one teleport-mode `MovePlayer`.
///
/// The player lands on the target with cleared motion and skips the next tick's travel,
/// whatever tick the packet names. A distant target whose stamp names a frame also clears
/// retained history. Otherwise history stays, and only a later correction or impulse replays
/// across the teleport.
pub fn reconcile_move_player_teleport(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    network_position: [f32; 3],
    tick: u64,
    on_ground: bool,
    world: &impl CollisionWorld,
) -> Result<PhysicsCorrectionOutcome, PhysicsAuthorityFault> {
    if !ticker.physics_is_authorized() {
        return Err(PhysicsAuthorityFault::Unauthorized);
    }
    let keeps_history = !physics.names_a_frame(tick)
        || physics.mode() == sim::MovementMode::Riding
        || physics.network_position().is_some_and(|live| {
            squared_distance(live, network_position).sqrt() < MOVE_PLAYER_RESET_DISTANCE
        });
    if keeps_history && network_position.into_iter().all(f32::is_finite) {
        physics.place_teleport(network_position, tick, on_ground);
        ticker.place_tick_end(network_position);
        return Ok(PhysicsCorrectionOutcome::Snapped {
            tick: ticker.completed_tick(),
        });
    }
    let collisions = physics.state().map(|state| state.collisions);
    let outcome = snap_at_rest(ticker, physics, network_position, tick, on_ground, world)?;
    physics.finish_distant_teleport(collisions);
    Ok(outcome)
}

/// Replaces a running player's timeline with a motionless one, keeping its tick clock.
fn snap_at_rest(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    network_position: [f32; 3],
    tick: u64,
    on_ground: bool,
    world: &impl CollisionWorld,
) -> Result<PhysicsCorrectionOutcome, PhysicsAuthorityFault> {
    let clock = physics.tick_clock();
    let outcome = reconcile_physics_anchor(
        ticker,
        physics,
        PhysicsAnchor {
            network_position,
            tick,
            on_ground,
            velocity: Some([0.0; 3]),
        },
        PhysicsCorrectionMode::Snap,
        world,
    )?;
    if let Some(clock) = clock {
        physics.resume_tick_clock(clock);
    }
    Ok(outcome)
}

/// Corrects the steered boat and seats its rider on the result, or returns `None` for a
/// correction the boat ignores.
///
/// The boat replays its inputs since the corrected tick. The rider snaps to the seat at the
/// local tick, discarding stale inputs as a teleport does, and keeps its tick clock. Returns
/// the outcome and the rider's new network position.
pub fn reconcile_vehicle_correction(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    correction: &super::vehicle::VehicleCorrection,
    world: &impl CollisionWorld,
) -> Option<Result<(PhysicsCorrectionOutcome, [f32; 3]), PhysicsAuthorityFault>> {
    let corrected = physics.correct_vehicle(correction, world)?;
    let [x, y, z] = corrected.seat;
    let position = [x, y + PLAYER_NETWORK_OFFSET, z];
    let snapped = snap_at_rest(ticker, physics, position, correction.tick, false, world);
    Some(snapped.map(|outcome| {
        physics.ease_from_seat(corrected.previous);
        (outcome, position)
    }))
}

/// Enters one reset-mode `MovePlayer`: motion is cleared at the target and, for a stamp
/// inside history, every retained frame is dropped. Travel resumes on the next tick.
pub fn reconcile_move_player_reset(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    network_position: [f32; 3],
    tick: u64,
    on_ground: bool,
    world: &impl CollisionWorld,
) -> Result<PhysicsCorrectionOutcome, PhysicsAuthorityFault> {
    if ticker.physics_is_authorized()
        && physics.is_active()
        && !physics.names_a_frame(tick)
        && network_position.into_iter().all(f32::is_finite)
    {
        physics.place_reset(network_position, on_ground);
        ticker.place_tick_end(network_position);
        return Ok(PhysicsCorrectionOutcome::Snapped {
            tick: ticker.completed_tick(),
        });
    }
    snap_at_rest(ticker, physics, network_position, tick, on_ground, world)
}

/// Authoritative end-of-tick player state carried by a correction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicsAnchor {
    pub network_position: [f32; 3],
    pub tick: u64,
    pub on_ground: bool,
    /// Server velocity; `None` keeps the retained velocity.
    pub velocity: Option<[f32; 3]>,
}

pub fn reconcile_candidate_physics_correction(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    network_position: [f32; 3],
    tick: u64,
    on_ground: bool,
    mode: PhysicsCorrectionMode,
    world: &impl CollisionWorld,
) -> Result<PhysicsCorrectionOutcome, PhysicsAuthorityFault> {
    reconcile_physics_anchor(
        ticker,
        physics,
        PhysicsAnchor {
            network_position,
            tick,
            on_ground,
            velocity: None,
        },
        mode,
        world,
    )
}

pub fn reconcile_physics_anchor(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    anchor: PhysicsAnchor,
    mode: PhysicsCorrectionMode,
    world: &impl CollisionWorld,
) -> Result<PhysicsCorrectionOutcome, PhysicsAuthorityFault> {
    reconcile_anchor(ticker, physics, anchor, mode, UnsentInputs::Rewrite, world)
}

fn reconcile_anchor(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    anchor: PhysicsAnchor,
    mode: PhysicsCorrectionMode,
    inputs: UnsentInputs,
    world: &impl CollisionWorld,
) -> Result<PhysicsCorrectionOutcome, PhysicsAuthorityFault> {
    if !ticker.physics_is_authorized() {
        return Err(PhysicsAuthorityFault::Unauthorized);
    }

    if !anchor.network_position.into_iter().all(f32::is_finite) {
        return Err(PhysicsAuthorityFault::CorrectionReplayFailed);
    }

    let apply_candidate = |physics: &mut LocalPhysicsController, anchor: PhysicsAnchor, mode| {
        let aligned_tick = match mode {
            PhysicsCorrectionMode::ReplayIfRetained => anchor.tick,
            // As in vanilla, an unretained stamp applies at the local tick; a server's
            // own clock (often ahead of ours) never replaces the input tick.
            PhysicsCorrectionMode::Snap => ticker.next_tick.saturating_sub(1),
        };
        let mut candidate_ticker = ticker.clone();
        if matches!(mode, PhysicsCorrectionMode::ReplayIfRetained)
            && let Some(pending) = physics.edit_before(aligned_tick)
        {
            apply_timeline_rewind(&mut candidate_ticker, physics, pending, inputs, world)
                .map_err(|(fault, _)| fault)?;
        }
        let riptide_after_snap = candidate_ticker.riptide_request_after_snap(physics);
        // A snap cancels an unsent release, so a spin its predicted launch
        // started ends with it; other spins survive the snap.
        let cancelled_launch = matches!(mode, PhysicsCorrectionMode::Snap)
            && candidate_ticker
                .unconfirmed_riptide_release_tick()
                .is_some_and(|tick| physics.launched_riptide_after(tick));
        if matches!(mode, PhysicsCorrectionMode::ReplayIfRetained)
            && let Some(tick) = release_to_cancel(&candidate_ticker, inputs)
        {
            physics
                .discard_riptide_release_after(tick, world)
                .map_err(|_| PhysicsAuthorityFault::CorrectionReplayFailed)?;
        }
        let plan = physics
            .apply_correction(
                PhysicsAnchor {
                    tick: aligned_tick,
                    ..anchor
                },
                mode,
                world,
            )
            .map_err(correction_fault)?;
        if matches!(mode, PhysicsCorrectionMode::Snap) {
            physics.restore_riptide_request(riptide_after_snap);
        }
        if cancelled_launch {
            physics.end_cancelled_launch_spin();
        }
        candidate_ticker.apply_correction_plan(&plan, inputs)?;
        Ok((candidate_ticker, plan.outcome))
    };

    let rollback = matches!(mode, PhysicsCorrectionMode::ReplayIfRetained)
        .then(|| physics.replay_rollback(anchor.tick, release_to_cancel(ticker, inputs)));
    let mut result = apply_candidate(physics, anchor, mode);
    if result.is_err()
        && let Some(rollback) = rollback
    {
        rollback(physics);
    }
    if matches!(mode, PhysicsCorrectionMode::ReplayIfRetained)
        && matches!(
            result,
            Err(PhysicsAuthorityFault::CorrectionNotRetained { .. }
                | PhysicsAuthorityFault::CorrectionReplayFailed
                | PhysicsAuthorityFault::ReplayWorldIdentityMismatch { .. }
                | PhysicsAuthorityFault::PendingWorldIdentityMismatch { .. })
        )
    {
        tracing::warn!(
            tick = anchor.tick,
            error = ?result.as_ref().err(),
            "movement replay failed; snapping correction to the current tick"
        );
        // A delayed correction can outlive local history, and replaying from a
        // changed anchor or after a newly committed subchunk can legitimately
        // encounter different immutable chunk revisions. The server position
        // remains authoritative in each case, so discard speculative history
        // and continue from a current-tick snap instead of silently restoring
        // free-camera movement.
        let rewind_due = result.as_ref().err().is_some_and(rewind_was_due);
        result = apply_candidate(physics, anchor, PhysicsCorrectionMode::Snap);
        if rewind_due && result.is_ok() {
            physics.prediction_sync.arm();
        }
    }

    match result {
        Ok((candidate_ticker, outcome)) => {
            *ticker = candidate_ticker;
            Ok(outcome)
        }
        Err(fault) => {
            ticker.fail_physics_authority(&fault);
            physics.deactivate();
            Err(fault)
        }
    }
}

/// Whether a failed replay still stood for a vanilla rewind: the frame was
/// retained and only Cinnabar's local re-simulation failed, so the sync it
/// schedules survives the fallback.
fn rewind_was_due(fault: &PhysicsAuthorityFault) -> bool {
    !matches!(fault, PhysicsAuthorityFault::CorrectionNotRetained { .. })
}

/// Replays retained prediction after an authoritative timeline edit at `tick`.
///
/// Failure commits nothing; the caller keeps the edit's live effect.
pub fn reconcile_timeline_rewind(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    tick: u64,
    world: &impl CollisionWorld,
) -> Result<PhysicsCorrectionOutcome, PhysicsAuthorityFault> {
    rewind_timeline(ticker, physics, tick, UnsentInputs::Rewrite, world)
}

fn rewind_timeline(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    tick: u64,
    inputs: UnsentInputs,
    world: &impl CollisionWorld,
) -> Result<PhysicsCorrectionOutcome, PhysicsAuthorityFault> {
    if !ticker.physics_is_authorized() {
        return Err(PhysicsAuthorityFault::Unauthorized);
    }
    // As in vanilla, a rewind starts from the first frame changed since the last one.
    let tick = physics.edit_before(tick).unwrap_or(tick);
    let rollback = physics.replay_rollback(tick, release_to_cancel(ticker, inputs));
    let mut candidate = ticker.clone();
    match apply_timeline_rewind(&mut candidate, physics, tick, inputs, world) {
        Ok(outcome) => {
            *ticker = candidate;
            Ok(outcome)
        }
        Err((fault, rewind_due)) => {
            rollback(physics);
            if rewind_due {
                physics.prediction_sync.arm();
            }
            Err(fault)
        }
    }
}

/// An unsent launch can require an earlier rewind than the incoming correction.
fn release_to_cancel(ticker: &MovementTicker, inputs: UnsentInputs) -> Option<u64> {
    match inputs {
        UnsentInputs::Rewrite => ticker.unconfirmed_riptide_release_tick(),
        UnsentInputs::Keep => None,
    }
}

/// Runs inside the caller's transaction. The error flag preserves sync across a failed rewind.
fn apply_timeline_rewind(
    ticker: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    tick: u64,
    inputs: UnsentInputs,
    world: &impl CollisionWorld,
) -> Result<PhysicsCorrectionOutcome, (PhysicsAuthorityFault, bool)> {
    if let Some(release) = release_to_cancel(ticker, inputs)
        && physics
            .discard_riptide_release_after(release, world)
            .is_err()
    {
        return Err((
            PhysicsAuthorityFault::CorrectionReplayFailed,
            physics.retains_tick(tick),
        ));
    }
    let plan = physics.replay_retained_from(tick, world).map_err(|error| {
        let fault = correction_fault(error);
        let due = rewind_was_due(&fault);
        (fault, due)
    })?;
    ticker
        .apply_correction_plan(&plan, inputs)
        .map_err(|fault| (fault, true))?;
    Ok(plan.outcome)
}

/// Keeps simulation failures distinct from missing ticks and changed collision identity.
fn correction_fault(error: physics::PhysicsCorrectionError) -> PhysicsAuthorityFault {
    match error {
        physics::PhysicsCorrectionError::NotRetained { tick } => {
            PhysicsAuthorityFault::CorrectionNotRetained { tick }
        }
        physics::PhysicsCorrectionError::WorldIdentityMismatch { tick } => {
            PhysicsAuthorityFault::ReplayWorldIdentityMismatch { tick }
        }
        physics::PhysicsCorrectionError::InvalidAnchor
        | physics::PhysicsCorrectionError::ReplayFailed => {
            PhysicsAuthorityFault::CorrectionReplayFailed
        }
    }
}
