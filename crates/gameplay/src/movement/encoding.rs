use protocol::PlayerInputFlags;

use super::PhysicsMovementSample;

/// Previous actor state used only for start/stop actions between ticks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct HeldInput {
    spinning: bool,
    sneaking: bool,
    sprinting: bool,
    mode: sim::MovementMode,
    pose_flags: Option<super::PoseFlags>,
}

impl From<&PhysicsMovementSample> for HeldInput {
    fn from(sample: &PhysicsMovementSample) -> Self {
        Self {
            spinning: sample.processed.spinning,
            sneaking: sample.processed.sneaking,
            sprinting: sample.processed.sprinting,
            mode: sample.processed.mode,
            pose_flags: sample.processed.pose_flags,
        }
    }
}

/// Maps physical digital buttons without inferring them from the movement vector.
pub(super) fn direction_flags(buttons: semantic_input::MovementButtons) -> PlayerInputFlags {
    PlayerInputFlags::NONE
        .with_mask(PlayerInputFlags::UP, buttons.forward)
        .with_mask(PlayerInputFlags::DOWN, buttons.backward)
        .with_mask(PlayerInputFlags::LEFT, buttons.left)
        .with_mask(PlayerInputFlags::RIGHT, buttons.right)
        .with_mask(PlayerInputFlags::UP_LEFT, buttons.forward_left)
        .with_mask(PlayerInputFlags::UP_RIGHT, buttons.forward_right)
}

/// The raw jump and sneak lanes also cover their slow flight controls, flying or not.
fn merge_phases(
    control: semantic_input::ActionPhase,
    slow: semantic_input::ActionPhase,
) -> semantic_input::ActionPhase {
    semantic_input::ActionPhase {
        pressed: control.pressed || slow.pressed,
        held: control.held || slow.held,
        released: control.released || slow.released,
    }
}

/// Encodes independent input requests, raw button edges and resulting actor transitions.
pub(super) fn input_flags(sample: &PhysicsMovementSample, previous: HeldInput) -> PlayerInputFlags {
    // A tick without terrain runs no controls, so nothing it holds starts or stops there.
    let previous = if sample.input.terrain_wait.is_some() {
        HeldInput::from(sample)
    } else {
        previous
    };
    let mut flags = direction_flags(sample.input.movement_buttons);
    if sample.processed.spin_started {
        flags |= PlayerInputFlags::START_SPIN_ATTACK;
    }
    // Server flag changes are not actions: compare with the state they left.
    let previous_spinning = sample.input.server_spinning.unwrap_or(previous.spinning);
    if !sample.processed.spinning && (previous_spinning || sample.processed.spin_started) {
        flags |= PlayerInputFlags::STOP_SPIN_ATTACK;
    }

    if sample.horizontal_collision {
        flags |= PlayerInputFlags::HORIZONTAL_COLLISION;
    }
    if sample.vertical_collision {
        flags |= PlayerInputFlags::VERTICAL_COLLISION;
    }

    let raw_jump = merge_phases(sample.input.jump, sample.input.fly_up_slow);
    // Auto-jump can trigger takeoff without a held jump control.
    flags = flags
        .with_mask(
            PlayerInputFlags::JUMP_DOWN | PlayerInputFlags::WANT_UP,
            sample.input.jump_down(),
        )
        .with_mask(
            PlayerInputFlags::WANT_UP_SLOW,
            sample.input.ascend_slow_down(),
        )
        .with_mask(PlayerInputFlags::JUMP_CURRENT_RAW, raw_jump.held)
        .with_mask(PlayerInputFlags::JUMP_PRESSED_RAW, raw_jump.pressed)
        .with_mask(PlayerInputFlags::JUMP_RELEASED_RAW, raw_jump.released)
        .with_mask(PlayerInputFlags::JUMPING, sample.jumping);
    if sample.processed.jump_initiated {
        flags |= PlayerInputFlags::START_JUMPING;
    }

    let raw_sneak = merge_phases(sample.input.sneak, sample.input.fly_down_slow);
    // A toggle changes the resulting mode before encoding, but the press still belongs
    // to the controls that were active at the start of this tick.
    let flying = match sample.processed.flight_request {
        Some(start) => !start,
        None => sample.processed.mode == sim::MovementMode::Flying,
    };
    let touch_descend = sample.input_mode == protocol::PlayerInputMode::Touch
        && sample.processed.ride.is_none()
        && flying;
    let ordinary_touch_flight = touch_descend && !sample.processed.spectator;
    let sneak_down = if ordinary_touch_flight {
        sample.input.touch_descend_down()
    } else {
        sample.input.sneak_down
    };
    flags = flags
        .with_mask(PlayerInputFlags::SNEAKING, sneak_down)
        .with_mask(PlayerInputFlags::SNEAK_DOWN, sneak_down && !touch_descend)
        .with_mask(PlayerInputFlags::DESCEND, sneak_down && touch_descend)
        .with_mask(
            PlayerInputFlags::CHANGE_HEIGHT,
            sneak_down && ordinary_touch_flight,
        )
        .with_mask(PlayerInputFlags::WANT_DOWN, sneak_down)
        .with_mask(
            PlayerInputFlags::SNEAK_TOGGLE_DOWN,
            sample.input.sneak_toggle_down,
        )
        .with_mask(
            PlayerInputFlags::WANT_DOWN_SLOW,
            sample.input.descend_slow_down(),
        )
        .with_mask(PlayerInputFlags::SNEAK_CURRENT_RAW, raw_sneak.held)
        .with_mask(PlayerInputFlags::SNEAK_PRESSED_RAW, raw_sneak.pressed)
        .with_mask(PlayerInputFlags::SNEAK_RELEASED_RAW, raw_sneak.released)
        .with_mask(PlayerInputFlags::SPRINT_DOWN, sample.input.sprint_down)
        .with_mask(
            PlayerInputFlags::SPRINTING,
            sample.input.sprint_down || sample.input.kept_sprint,
        );
    let previous_sneaking = sample.input.server_sneaking.unwrap_or(previous.sneaking);
    if sample.processed.sneaking != previous_sneaking {
        flags |= if sample.processed.sneaking {
            PlayerInputFlags::START_SNEAKING
        } else {
            PlayerInputFlags::STOP_SNEAKING
        };
    }
    let previous_sprinting = sample
        .processed
        .sprinting_before
        .or(sample.input.server_sprinting)
        .unwrap_or(previous.sprinting);
    if sample.processed.sprinting != previous_sprinting {
        flags |= if sample.processed.sprinting {
            PlayerInputFlags::START_SPRINTING
        } else {
            PlayerInputFlags::STOP_SPRINTING
        };
    }
    if sample.processed.refused_sprint {
        flags |= PlayerInputFlags::START_SPRINTING | PlayerInputFlags::STOP_SPRINTING;
    }
    if sample.processed.refused_glide {
        flags |= PlayerInputFlags::START_GLIDING | PlayerInputFlags::STOP_GLIDING;
    }
    if sample.input_mode.persists_sneak() {
        flags |= PlayerInputFlags::PERSIST_SNEAK;
    }
    flags | mode_flags(sample, previous)
}

/// Start/stop edges for each locomotion mode.
///
/// Flight edges follow the double-tap request alone: ability updates and ground
/// contact change flight without one, as in vanilla.
fn mode_flags(sample: &PhysicsMovementSample, previous: HeldInput) -> PlayerInputFlags {
    use sim::MovementMode::{Crawling, Gliding, Swimming};
    let mut flags = PlayerInputFlags::NONE;
    let current = sample.processed.mode;
    let previous_mode = sample.input.server_mode.unwrap_or(previous.mode);
    let current_poses = sample
        .processed
        .pose_flags
        .unwrap_or_else(|| super::PoseFlags::from_mode(current));
    let previous_poses = sample
        .input
        .server_pose_flags
        .or(previous.pose_flags)
        .unwrap_or_else(|| super::PoseFlags::from_mode(previous_mode));
    for (mode, start, stop) in [
        (
            Swimming,
            PlayerInputFlags::START_SWIMMING,
            PlayerInputFlags::STOP_SWIMMING,
        ),
        (
            Gliding,
            PlayerInputFlags::START_GLIDING,
            PlayerInputFlags::STOP_GLIDING,
        ),
        (
            Crawling,
            PlayerInputFlags::START_CRAWLING,
            PlayerInputFlags::STOP_CRAWLING,
        ),
    ] {
        match (current_poses.has(mode), previous_poses.has(mode)) {
            (true, false) => flags |= start,
            (false, true) => flags |= stop,
            _ => {}
        }
    }
    match sample.processed.flight_request {
        Some(true) => flags |= PlayerInputFlags::START_FLYING,
        Some(false) => flags |= PlayerInputFlags::STOP_FLYING,
        None => {}
    }
    if current == sim::MovementMode::Riding && sample.processed.ride == Some(super::RideKind::Boat)
    {
        // Other device modes retain the provisional steering mapping.
        let forward =
            sample.input_mode != protocol::PlayerInputMode::Mouse && sample.move_vector[1] > 0.0;
        if forward || sample.move_vector[0] < 0.0 {
            flags |= PlayerInputFlags::PADDLING_LEFT;
        }
        if forward || sample.move_vector[0] > 0.0 {
            flags |= PlayerInputFlags::PADDLING_RIGHT;
        }
    }
    flags
}

/// Converts processed right-positive controls to the wire's left-positive vector.
pub(super) fn wire_move_vector(vector: [f32; 2]) -> [f32; 2] {
    let [right, forward] = semantic_input::clamp_movement_vector(vector);
    [if right == 0.0 { 0.0 } else { -right }, forward]
}
