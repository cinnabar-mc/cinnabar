//! Spawn search suppresses wire input while preserving the global input clock.

use super::{
    HeldInput, LocalPhysicsController, MovementTicker, PhysicsAuthorityFault, PhysicsMovementSample,
};

impl MovementTicker {
    /// Revoke pre-search commands without installing the pending respawn position.
    pub fn begin_respawn_search(&mut self, physics: &mut LocalPhysicsController) {
        self.discard_respawn_actions(physics);
        self.position_authority_changed();
        self.queues.outbox.clear();
        self.clear_pending_teleport_ack();
        self.refresh_outbox_reconciliation();
    }

    /// Revokes old-life releases, temporary use state, launches, held controls and input
    /// transitions.
    pub(crate) fn discard_respawn_actions(&mut self, physics: &mut LocalPhysicsController) {
        self.release.held_release = None;
        self.release.admitted_riptide = None;
        self.release.written_riptide_tick = None;
        self.previous_input = HeldInput::default();
        self.staged.next_tick_flags = protocol::PlayerInputFlags::NONE;
        self.staged.next_tick_rotation = None;
        self.staged.next_tick_click_aim = None;
        physics.restore_riptide_request(None);
        physics.release_held_controls();
        physics.discard_server_flag_writes();
    }

    /// Advance the global input clock through a stationary tick without a wire packet.
    pub(super) fn withhold_respawn_input(
        &mut self,
        completed: PhysicsMovementSample,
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
        self.snapshot(&completed, None);
        Ok(())
    }
}
