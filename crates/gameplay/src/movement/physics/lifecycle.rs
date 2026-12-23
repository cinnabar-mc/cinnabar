//! Resets and anchors the local movement controller.

use super::*;

impl LocalPhysicsController {
    /// Clears session-owned prediction, accepted sync state and pending corrections.
    pub fn deactivate(&mut self) {
        self.prediction_sync.clear();
        self.vehicle.reset();
        self.terrain = Default::default();
        self.posture.sync_state.reset();
        self.posture.sync_pending.clear();
        self.state = None;
        self.view.eye_offset = eye::LocalEyeOffset::default();
        self.view.visual_correction = visual_correction::VisualCorrection::default();
        self.clock.accumulated_seconds = 0.0;
        self.clock.discard_next_elapsed = false;
        self.skip_travel_pending = false;
        self.jump.previous_jump_held = false;
        self.jump.jump_edge_pending = false;
        self.input_edges = Default::default();
        self.jump.jump_pulse_pending = false;
        self.jump.jump_pulse_held = false;
        self.jump.jump_pulse_scope = None;
        self.jump.processed_jump_arc_active = false;
        self.retained.last_world_identity = None;
        self.retained.sample_history.clear();
        self.replayed_speed = None;
        self.retained.rewind_pending = None;
        self.retained.controller_history.clear();
        self.posture.live_climber = None;
        self.posture.pending_climber = Default::default();
        self.motion.motion_ticks.clear();
        self.motion.motion_anchor = self
            .state
            .as_ref()
            .map(motion_ticks::CompletedMotionTick::anchor);
        self.server_motions.clear();
        self.corrections.actor_position_pending = None;
        self.corrections.current_correction = None;
        self.corrections.server_ground_pending = None;
        self.easing.movement_lerp = None;
        self.easing.network_height = None;
        self.easing.eased_rotation = None;
        self.corrections.deferred_corrections = Default::default();
        self.posture.server_control_flags = None;
        self.posture.live_posture = Default::default();
        self.posture.server_flags = Default::default();
        self.riptide_pending = None;
        self.boosts.clear();
        self.modes.reset();
        self.last_environment = sim::MovementEnvironment::default();
        self.dimension_waiting = false;
        self.retained.history = PredictionHistory::new(self.retained.history_capacity)
            .expect("local physics history capacity is non-zero");
    }

    /// Replaces prediction state from a server network-position anchor.
    ///
    /// Bedrock player movement positions carry the protocol network offset;
    /// collision simulation uses the feet origin. Non-finite anchors disable
    /// local prediction instead of allowing invalid state to reach collision.
    ///
    /// This is a hard reset used by StartGame, session/dimension replacement,
    /// teleports, and un-replayable corrections. It deliberately clears the
    /// retained axis collisions along with the rest of the history: no prior
    /// motion survives the reset, so nothing can justify the discrete
    /// ladder-climb branch until a fresh tick re-derives them.
    pub fn reanchor_network_position(
        &mut self,
        network_position: [f32; 3],
        tick: u64,
        on_ground: bool,
    ) {
        if !network_position.into_iter().all(f32::is_finite) {
            self.deactivate();
            return;
        }
        let feet = Vec3::new(
            f64::from(network_position[0]),
            f64::from(network_position[1] - PLAYER_NETWORK_OFFSET),
            f64::from(network_position[2]),
        );
        let mut state = PlayerState::new(feet);
        state.tick = tick;
        state.on_ground = on_ground;
        self.state = Some(state);
        self.view.previous_position = feet;
        self.view.eye_offset = eye::LocalEyeOffset::default();
        self.view.visual_correction = visual_correction::VisualCorrection::default();
        self.clock.accumulated_seconds = 0.0;
        self.clock.discard_next_elapsed = false;
        self.skip_travel_pending = false;
        self.jump.previous_jump_held = false;
        self.jump.jump_edge_pending = false;
        self.input_edges = Default::default();
        self.jump.jump_pulse_pending = false;
        self.jump.jump_pulse_held = false;
        self.jump.jump_pulse_scope = None;
        self.jump.processed_jump_arc_active = false;
        self.clock.dropped_tick_count = 0;
        self.retained.last_world_identity = None;
        self.retained.sample_history.clear();
        self.replayed_speed = None;
        self.retained.rewind_pending = None;
        self.retained.controller_history.clear();
        self.posture.live_climber = None;
        self.posture.pending_climber = Default::default();
        self.motion.motion_ticks.clear();
        self.motion.motion_anchor = self
            .state
            .as_ref()
            .map(motion_ticks::CompletedMotionTick::anchor);
        self.server_motions.clear();
        self.posture.server_flags.reset_history();
        self.corrections.actor_position_pending = None;
        self.corrections.current_correction = None;
        self.corrections.server_ground_pending = None;
        self.easing.movement_lerp = None;
        self.easing.network_height = Some(movement_lerp::NetworkHeight::new(network_position[1]));
        self.easing.eased_rotation = None;
        self.corrections.deferred_corrections = Default::default();
        self.modes.reset();
        self.posture.live_posture = Default::default();
        self.riptide_pending = None;
        self.last_environment = sim::MovementEnvironment::default();
        self.dimension_waiting = false;
        self.retained.history = PredictionHistory::new(self.retained.history_capacity)
            .expect("local physics history capacity is non-zero");
    }
}
