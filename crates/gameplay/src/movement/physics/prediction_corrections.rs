//! Missing-frame prediction corrections retained for a later rewind.

use super::*;
use crate::movement::PhysicsAnchor;

/// Corrections attach to the current captured frame without changing live prediction.
#[derive(Debug, Clone, Default)]
pub(super) struct DeferredPredictionCorrections {
    frames: VecDeque<PhysicsAnchor>,
    dirty: bool,
}

impl DeferredPredictionCorrections {
    /// Keeps the last complete position/motion correction for each retained frame.
    pub(super) fn record(
        &mut self,
        mut anchor: PhysicsAnchor,
        tick: u64,
        oldest: u64,
        capacity: usize,
    ) {
        self.frames
            .retain(|frame| frame.tick >= oldest && frame.tick != tick);
        anchor.tick = tick;
        if self.frames.len() >= capacity {
            self.frames.pop_front();
        }
        self.frames.push_back(anchor);
        self.dirty = true;
    }

    /// A newer correction of the same frame replaces all earlier spatial correction values.
    pub(super) fn supersede(&mut self, corrected_tick: u64) {
        self.frames
            .retain(|frame| Some(frame.tick) != corrected_tick.checked_add(1));
    }

    /// A later velocity-only correction wins while preserving the earlier position and ground state.
    pub(super) fn replace_motion(&mut self, tick: u64, velocity: [f32; 3]) {
        if let Some(anchor) = self.frames.iter_mut().find(|frame| frame.tick == tick) {
            anchor.velocity = Some(velocity);
        }
    }

    /// Pending history corrections prevent an otherwise matching echo from skipping replay.
    pub(super) fn needs_replay(&self) -> bool {
        self.dirty
    }

    /// Clears the dirty marker while retaining corrections for repeated rewinds.
    pub(super) fn mark_replayed(&mut self) {
        self.dirty = false;
    }

    /// Applies retained spatial state before the input of its captured frame is simulated.
    pub(super) fn apply_before(&self, state: &mut PlayerState) {
        let Some(anchor) = self
            .frames
            .iter()
            .find(|frame| Some(frame.tick) == state.tick.checked_add(1))
        else {
            return;
        };
        state.set_position(Vec3::new(
            f64::from(anchor.network_position[0]),
            f64::from(anchor.network_position[1] - PLAYER_NETWORK_OFFSET),
            f64::from(anchor.network_position[2]),
        ));
        state.on_ground = anchor.on_ground;
        // The previous location's collisions cannot authorize a climb at the corrected position.
        state.collisions = sim::AxisCollisions::default();
        if let Some(velocity) = anchor
            .velocity
            .filter(|velocity| velocity.iter().all(|axis| axis.is_finite()))
        {
            state.velocity = Vec3::new(
                f64::from(velocity[0]),
                f64::from(velocity[1]),
                f64::from(velocity[2]),
            );
        }
    }
}

impl LocalPhysicsController {
    /// Preserves later authoritative state when a failed replay must discard speculative history.
    pub(in crate::movement) fn replay_fallback_anchor(
        &self,
        anchor: PhysicsAnchor,
    ) -> PhysicsAnchor {
        if !self.retains_tick(anchor.tick) {
            return anchor;
        }
        let Some(superseded_boundary) = anchor.tick.checked_add(1) else {
            return anchor;
        };
        let mut latest = self
            .corrections
            .deferred_corrections
            .frames
            .iter()
            .filter(|frame| frame.tick > superseded_boundary && self.retains_tick(frame.tick))
            .max_by_key(|frame| frame.tick)
            .copied()
            .unwrap_or(anchor);
        let mut velocity_boundary = latest.tick;
        let mut placement_boundary = latest.tick;
        let mut has_later_authority = latest.tick != anchor.tick;
        if let Some((boundary, position)) = self.actor_position_after(anchor.tick)
            && boundary >= latest.tick
        {
            position.replace_anchor_position(&mut latest);
            // A pending next-frame placement must not advance the completed input clock.
            latest.tick = boundary.min(self.state.as_ref().map_or(boundary, |state| state.tick));
            placement_boundary = boundary;
            if position.skips_travel() {
                velocity_boundary = boundary;
            }
            has_later_authority = true;
        }
        if let Some((boundary, on_ground)) = self.server_ground_after(anchor.tick)
            && boundary >= placement_boundary
        {
            latest.on_ground = on_ground;
        }
        if !has_later_authority {
            return latest;
        }
        // Same-frame motion was merged on arrival; later frames replace only velocity.
        if let Some(motion) = self
            .server_motions
            .iter()
            .filter(|motion| motion.tick > velocity_boundary)
            .max_by_key(|motion| motion.tick)
        {
            latest.velocity = Some([
                motion.velocity.x as f32,
                motion.velocity.y as f32,
                motion.velocity.z as f32,
            ]);
        }
        latest
    }

    /// Prediction corrections require a nonzero tick at or above the retained history floor.
    pub(in crate::movement) fn prediction_correction_is_eligible(&self, tick: u64) -> bool {
        tick != 0
            && self
                .retained
                .history
                .oldest_tick()
                .is_some_and(|oldest| tick >= oldest)
    }

    /// Stores a missing tick's correction on the current frame, superseding its earlier placement.
    pub(in crate::movement) fn defer_prediction_correction(&mut self, anchor: PhysicsAnchor) {
        let Some(tick) = self
            .state
            .as_ref()
            .map(|state| state.tick)
            .filter(|tick| self.retains_tick(*tick))
        else {
            return;
        };
        self.corrections.deferred_corrections.record(
            anchor,
            tick,
            self.retained.history.oldest_tick().unwrap_or(tick),
            self.retained.history_capacity,
        );
        if let Some(frame) = self
            .retained
            .controller_history
            .iter_mut()
            .find(|frame| frame.tick == tick)
        {
            frame.actor_position = frame
                .actor_position
                .and_then(|position| position.superseded_by(&anchor));
            frame.server_ground = None;
        }
    }

    /// Keeps a correction of the current tick until the next one completes, replacing the
    /// impulse already queued for that next tick.
    pub(in crate::movement) fn hold_current_correction(&mut self, anchor: PhysicsAnchor) {
        self.discard_corrected_motion(anchor.tick);
        self.corrections.current_correction = Some(anchor);
    }

    /// Whether a correction still waits for the tick after it to complete.
    pub(in crate::movement) fn holds_current_correction(&self) -> bool {
        self.corrections
            .current_correction
            .zip(self.state.as_ref())
            .is_some_and(|(anchor, state)| anchor.tick >= state.tick)
    }

    /// Takes the held correction once its following tick has completed.
    pub(in crate::movement) fn take_due_correction(&mut self) -> Option<PhysicsAnchor> {
        let completed = self.state.as_ref()?.tick;
        let due = self
            .corrections
            .current_correction
            .take_if(|anchor| anchor.tick < completed);
        self.corrections.settling = due.map(|anchor| anchor.tick);
        due
    }

    /// Takes the rewind an impulse for the then newest tick causes once its following tick has
    /// completed. It reaches back to a recorded teleport no rewind has covered since.
    pub(in crate::movement) fn take_due_impulse_rewind(&mut self) -> Option<u64> {
        let completed = self.state.as_ref()?.tick;
        let impulse = self
            .corrections
            .impulse_rewind
            .take_if(|tick| *tick < completed)?;
        Some(
            self.corrections
                .teleport_rewind
                .map_or(impulse, |teleport| teleport.min(impulse)),
        )
    }

    /// Reports corrections recorded since the last replay so a matching echo cannot discard them.
    pub(in crate::movement) fn has_pending_prediction_corrections(&self) -> bool {
        self.corrections.deferred_corrections.needs_replay()
    }
}
