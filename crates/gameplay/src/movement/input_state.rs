//! Input request lanes and button edges retained independently of actor movement outcomes.

use semantic_input::{ActionPhase, MovementButtons};

/// Requests and server control updates retained through fixed ticks, replay and send retries.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TickInput {
    pub movement_buttons: MovementButtons,
    pub jump: ActionPhase,
    pub sneak: ActionPhase,
    pub fly_up_slow: ActionPhase,
    pub fly_down_slow: ActionPhase,
    /// Server locks over this tick, which mask its controls and leave the buttons raw.
    pub locks: protocol::ClientInputLocks,
    /// Sprint control after the hold/toggle setting, before sprint admission.
    pub sprint_down: bool,
    /// The sprint flag stays reported without its control, as while a dimension loads.
    pub kept_sprint: bool,
    /// Sneak control after the hold/toggle setting, before forced-pose admission.
    pub sneak_down: bool,
    /// Held touch button before applying the walking crouch latch, when sampled by the router.
    pub touch_descend_held: Option<bool>,
    /// The sneak control is held while it acts as the toggle-sneak control:
    /// always on a gamepad, otherwise under the toggle-sneak setting.
    pub sneak_toggle_down: bool,
    /// Server sprint state applied before this tick admits local sprint input.
    pub server_sprinting: Option<bool>,
    /// Server sneak state applied before this tick admits local sneak input.
    pub server_sneaking: Option<bool>,
    /// Locomotion mode this tick started with, after server flag writes, which
    /// vanilla makes without a start or stop action.
    pub server_mode: Option<sim::MovementMode>,
    /// Independent pose flags this tick starts with, including server writes.
    pub server_pose_flags: Option<super::PoseFlags>,
    /// Riptide spin this tick started with, after server flag writes.
    pub server_spinning: Option<bool>,
    /// Set on a tick without terrain, whose device moves on while its controls are held.
    pub terrain_wait: Option<TerrainWaitInput>,
}

/// Held controls and live device state that a tick without terrain cannot read from its sample.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TerrainWaitInput {
    /// Held jump and slow flight controls, whose raw buttons stay live.
    jump: bool,
    ascend: bool,
    descend: bool,
    /// Live pitch and yaw, which aim follows while the body keeps its own.
    pub(super) facing: [f32; 2],
    /// Live camera direction, which aim assist follows.
    pub(super) camera_orientation: [f32; 3],
    /// Live analogue stick, which the raw move vector follows.
    pub(super) analogue_move_vector: [f32; 2],
}

impl TickInput {
    /// Ordinary touch flight uses the held button. Direct callers supply their resolved control.
    pub(super) fn touch_descend_down(&self) -> bool {
        self.touch_descend_held.unwrap_or(self.sneak_down)
            && !self.locks.blocks(protocol::ClientInputLock::Sneak)
    }

    /// This tick's controls over the raw buttons, `facing`, camera and analogue stick that
    /// `live` observed without terrain.
    pub(super) fn held_through_terrain_wait(
        self,
        live: Self,
        facing: [f32; 2],
        camera_orientation: [f32; 3],
        analogue_move_vector: [f32; 2],
    ) -> Self {
        Self {
            jump: live.jump,
            sneak: live.sneak,
            fly_up_slow: live.fly_up_slow,
            fly_down_slow: live.fly_down_slow,
            server_sprinting: None,
            server_sneaking: None,
            server_mode: None,
            server_pose_flags: None,
            server_spinning: None,
            terrain_wait: Some(TerrainWaitInput {
                jump: self.jump_down(),
                ascend: self.ascend_slow_down(),
                descend: self.descend_slow_down(),
                facing,
                camera_orientation,
                analogue_move_vector,
            }),
            ..self
        }
    }

    /// The held forward key, already masked by movement locks.
    pub(super) fn forward_down(&self) -> bool {
        self.movement_buttons.forward
    }

    /// The held jump control, which a jump lock masks.
    pub(super) fn jump_down(&self) -> bool {
        self.terrain_wait.map_or(
            self.jump.held && !self.locks.blocks(protocol::ClientInputLock::Jump),
            |held| held.jump,
        )
    }

    /// The held slow-ascend control, which a jump lock masks.
    pub(super) fn ascend_slow_down(&self) -> bool {
        self.terrain_wait.map_or(
            self.fly_up_slow.held && !self.locks.blocks(protocol::ClientInputLock::Jump),
            |held| held.ascend,
        )
    }

    /// The held slow-descend control, which a sneak lock masks.
    pub(super) fn descend_slow_down(&self) -> bool {
        self.terrain_wait.map_or(
            self.fly_down_slow.held && !self.locks.blocks(protocol::ClientInputLock::Sneak),
            |held| held.descend,
        )
    }
}

/// Button edges and server stance updates wait for a completed tick.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct PendingInputEdges {
    jump: ActionPhase,
    sneak: ActionPhase,
    fly_up_slow: ActionPhase,
    fly_down_slow: ActionPhase,
    server_sprinting: Option<bool>,
    server_sneaking: Option<bool>,
}

impl PendingInputEdges {
    /// Accumulates button edges and keeps the latest server sprint state.
    pub(super) fn observe(&mut self, input: TickInput) {
        for (pending, observed) in [
            (&mut self.jump, input.jump),
            (&mut self.sneak, input.sneak),
            (&mut self.fly_up_slow, input.fly_up_slow),
            (&mut self.fly_down_slow, input.fly_down_slow),
        ] {
            pending.pressed |= observed.pressed;
            pending.released |= observed.released;
        }
        self.server_sprinting = input.server_sprinting.or(self.server_sprinting);
        self.server_sneaking = input.server_sneaking.or(self.server_sneaking);
    }

    /// Combines retained updates with the latest held requests for a simulation attempt.
    pub(super) fn sample(self, mut input: TickInput) -> TickInput {
        for (observed, pending) in [
            (&mut input.jump, self.jump),
            (&mut input.sneak, self.sneak),
            (&mut input.fly_up_slow, self.fly_up_slow),
            (&mut input.fly_down_slow, self.fly_down_slow),
        ] {
            observed.pressed = pending.pressed;
            observed.released = pending.released;
        }
        input.server_sprinting = self.server_sprinting;
        input.server_sneaking = self.server_sneaking;
        input
    }
}
