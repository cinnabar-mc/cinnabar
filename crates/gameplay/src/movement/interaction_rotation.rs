//! Interaction aim stays separate from actor facing and camera presentation.

use super::MovementTicker;

/// The float conversion used when publishing a picked direction.
const DEGREES_PER_RADIAN: f32 = 57.295_776;

/// Converts a finite, nonzero ray into interaction pitch and yaw.
pub(super) fn from_direction([x, y, z]: [f32; 3]) -> Option<[f32; 2]> {
    let horizontal = (x * x + z * z).sqrt();
    if ![x, y, z, horizontal].into_iter().all(f32::is_finite) || (horizontal == 0.0 && y == 0.0) {
        return None;
    }
    Some([
        -y.atan2(horizontal) * DEGREES_PER_RADIAN,
        z.atan2(x) * DEGREES_PER_RADIAN - 90.0,
    ])
}

/// Samples ordinary crosshair aim through the movement direction lookup table.
pub(super) fn from_facing([pitch, yaw]: [f32; 2]) -> [f32; 2] {
    let direction = sim::view_direction(pitch, yaw);
    from_direction([direction.x as f32, direction.y as f32, direction.z as f32])
        .unwrap_or([pitch, yaw])
}

impl MovementTicker {
    /// Sets the interaction model the touch control mode reports.
    pub fn set_touch_control_mode(&mut self, mode: semantic_input::TouchControlMode) {
        self.staged.touch_interaction_model = match mode {
            semantic_input::TouchControlMode::Touch => protocol::PlayerInteractionModel::Touch,
            semantic_input::TouchControlMode::Crosshair => {
                protocol::PlayerInteractionModel::Crosshair
            }
            semantic_input::TouchControlMode::Classic => protocol::PlayerInteractionModel::Classic,
        };
    }

    /// The block breaking delay lane under default options, where the crosshair model turns
    /// the delay off. Vanilla reports the control mode, and with it the delay, whatever the
    /// input device: a mouse tick carries the touch model by default.
    pub(super) fn block_breaking_delay_flag(
        model: protocol::PlayerInteractionModel,
    ) -> protocol::PlayerInputFlags {
        protocol::PlayerInputFlags::NONE.with_mask(
            protocol::PlayerInputFlags::BLOCK_BREAKING_DELAY_ENABLED,
            model != protocol::PlayerInteractionModel::Crosshair,
        )
    }

    /// Reports the ray of a click the server was sent with `tick`, unsent or still to come, so
    /// both name one aim. The last click of a tick wins.
    pub fn report_click_aim(&mut self, tick: u64, direction: [f32; 3]) -> bool {
        let Some(rotation) = from_direction(direction) else {
            return false;
        };
        if let Some(sample) = self
            .queues
            .outbox
            .iter_mut()
            .find(|sample| sample.snapshot.tick == tick)
        {
            sample.snapshot.interact_rotation = rotation;
            return true;
        }
        if tick != self.next_tick || !self.physics_is_authorized() {
            return false;
        }
        self.staged.next_tick_click_aim = Some(rotation);
        true
    }

    /// Reports the ray held mining picked along on the ticks after `first` that carry its actions.
    /// The first tick already reports it, or a click's.
    pub fn report_held_mining_aim(&mut self, first: u64, direction: [f32; 3]) {
        let Some(rotation) = from_direction(direction) else {
            return;
        };
        for sample in &mut self.queues.outbox {
            let mines = |mining: &crate::mining::QueuedMiningInteraction| {
                !mining.interactions.block_actions.is_empty()
            };
            if sample.snapshot.tick > first && sample.mining.as_ref().is_some_and(mines) {
                sample.snapshot.interact_rotation = rotation;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The control mode sets the interaction model of every input device.
    #[test]
    fn every_input_device_reports_the_control_mode() {
        use crate::{movement::MovementSource, test_support::survival_mining::completed};
        use protocol::{PlayerInputMode, PlayerInteractionModel};
        for (mode, expected) in [
            (
                semantic_input::TouchControlMode::Touch,
                PlayerInteractionModel::Touch,
            ),
            (
                semantic_input::TouchControlMode::Classic,
                PlayerInteractionModel::Classic,
            ),
        ] {
            let mut ticker = MovementTicker::default();
            ticker.reset(7, 100, completed(101).position);
            ticker.set_source(MovementSource::Physics);
            ticker.set_touch_control_mode(mode);
            for (tick, input_mode) in [
                (101, PlayerInputMode::Touch),
                (102, PlayerInputMode::Mouse),
                (103, PlayerInputMode::GamePad),
            ] {
                let mut sample = completed(tick);
                sample.input_mode = input_mode;
                ticker.enqueue_completed_physics(sample).unwrap();
            }
            assert!(
                ticker
                    .queues
                    .outbox
                    .iter()
                    .all(|sample| sample.snapshot.interaction_model == expected)
            );
        }
    }

    #[test]
    fn block_breaking_delay_follows_the_interaction_model() {
        use crate::{movement::MovementSource, test_support::survival_mining::completed};
        use protocol::{PlayerInputFlags, PlayerInputMode};
        use semantic_input::TouchControlMode;
        for (mode, input_mode, expected) in [
            (TouchControlMode::Touch, PlayerInputMode::Touch, true),
            (TouchControlMode::Classic, PlayerInputMode::Touch, true),
            (TouchControlMode::Crosshair, PlayerInputMode::Touch, false),
            (TouchControlMode::Touch, PlayerInputMode::Mouse, true),
            (TouchControlMode::Touch, PlayerInputMode::GamePad, true),
            (TouchControlMode::Crosshair, PlayerInputMode::Mouse, false),
        ] {
            let mut ticker = MovementTicker::default();
            ticker.reset(7, 100, completed(101).position);
            ticker.set_source(MovementSource::Physics);
            ticker.set_touch_control_mode(mode);
            let mut sample = completed(101);
            sample.input_mode = input_mode;
            ticker.enqueue_completed_physics(sample).unwrap();
            let bits = ticker.queues.outbox[0].snapshot.flags.bits();
            assert_eq!(
                bits & PlayerInputFlags::BLOCK_BREAKING_DELAY_ENABLED.bits() != 0,
                expected,
                "{mode:?} {input_mode:?}",
            );
        }
    }

    #[test]
    fn picked_directions_keep_their_independent_pitch_and_unwrapped_yaw() {
        for (direction, expected) in [
            ([0.0, 0.0, 1.0], [0.0, 0.0]),
            ([1.0, 0.0, 0.0], [0.0, -90.0]),
            ([-1.0, 1.0, 0.0], [-45.0, 90.0]),
            ([0.0, -1.0, -1.0], [45.0, -180.0]),
        ] {
            let actual = from_direction(direction).unwrap();
            assert!(
                actual
                    .into_iter()
                    .zip(expected)
                    .all(|(a, b)| (a - b).abs() < 0.000_1)
            );
        }
        assert!(from_direction([0.0; 3]).is_none());
        assert!(from_direction([f32::NAN, 0.0, 1.0]).is_none());
    }
}
