//! Permission enforcement for frame input, retained edges and extension jump pulses.

use super::{CollisionWorld, LocalPhysicsController, PhysicsSampleContext, PlayerState};
use protocol::{ClientInputLock, ClientInputLocks};
use sim::MovementInput;

/// Uses the routed hold for flight travel, including a toggle tick that still travels in flight.
pub(super) fn apply_sneak_control(
    input: &mut MovementInput,
    sneak_request: bool,
    touch_descend_held: Option<bool>,
) {
    let mode = input.travel_mode.unwrap_or(input.mode);
    input.sneak_control = Some(if mode == sim::MovementMode::Flying && !input.spectator {
        touch_descend_held.unwrap_or(sneak_request)
    } else {
        sneak_request
    });
}

/// Recompute touch auto-jump after speed and posture are known, without pressing
/// the raw button used by flight. The caller excludes manual and mod requests.
pub(super) fn apply_auto_jump(
    state: &PlayerState,
    input: &mut MovementInput,
    can_auto_jump: bool,
    world: &(impl CollisionWorld + ?Sized),
) -> bool {
    let jump = can_auto_jump
        && input.mode.is_walking()
        && !input.sneaking
        && !input.immobile
        && !input.skip_travel
        && state.approaching_ledge(input, world);
    input.jumping = jump;
    input.jump_pressed = jump;
    jump
}

impl LocalPhysicsController {
    /// Drops unconsumed mod input when gameplay ownership or its world changes.
    pub fn set_jump_pulse_scope(&mut self, scope: Option<(u64, i32)>) {
        if scope.is_none() || scope != self.jump.jump_pulse_scope {
            self.jump.jump_pulse_pending = false;
        }
        self.jump.jump_pulse_scope = scope;
    }

    /// Queues one ordinary jump input for the next successful fixed tick; one without terrain
    /// drops it.
    pub fn request_jump_pulse(&mut self) {
        if self.jump.jump_pulse_scope.is_some() && self.is_active() {
            self.jump.jump_pulse_pending = true;
        }
    }

    /// Whether the retained simulation is ordinary walking outside liquids.
    pub fn jump_pulse_eligible(&self) -> bool {
        self.is_active()
            && self.modes.mode().is_walking()
            && !self.last_environment.in_water
            && !self.last_environment.in_lava
            && !self.dimension_waiting
    }

    /// Revokes an unconsumed mod jump immediately, including while prediction is paused.
    ///
    /// Device buttons are kept: a lock only masks the ticks that run under it.
    pub fn revoke_input_requests(&mut self, locks: ClientInputLocks) {
        if locks.blocks(ClientInputLock::Jump) {
            self.jump.jump_pulse_pending = false;
        }
    }

    /// Masks the locked controls of this frame's ticks, leaving the raw buttons.
    pub(super) fn filter_input_requests(
        &mut self,
        input: &mut MovementInput,
        context: &mut PhysicsSampleContext,
    ) {
        let locks = context.input.locks;
        if locks.blocks(ClientInputLock::Camera) {
            context.keyboard_look = Default::default();
        }
        if locks.blocks(ClientInputLock::Jump) {
            context.touch_auto_jump = false;
            input.jumping = false;
            input.jump_pressed = false;
            input.fly_up_slow = false;
        }
        if locks.blocks(ClientInputLock::Sneak) {
            input.sneaking = false;
            input.fly_down_slow = false;
            context.input.sneak_down = false;
        }
    }
}

/// Vanilla's per-input-mode request to descend through a climbable block:
/// the sneak request with a keyboard, the held toggle-sneak control (a
/// gamepad's sneak control) with the sneak request on a gamepad, and the
/// touch descend-scaffolding control, which Cinnabar's touch layout does not
/// provide yet.
pub(super) fn descent_request(
    mode: protocol::PlayerInputMode,
    sneak_request: bool,
    sneak_toggle_down: bool,
) -> bool {
    match mode {
        protocol::PlayerInputMode::Mouse => sneak_request,
        protocol::PlayerInputMode::GamePad => sneak_toggle_down && sneak_request,
        protocol::PlayerInputMode::Touch => false,
    }
}
