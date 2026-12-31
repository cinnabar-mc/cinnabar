//! Keyboard camera controls are sampled once per simulation tick, independently of mouse motion.

use crate::{Action, ActionSnapshot, InputMode};

/// The highest-priority group of look keys currently down.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum KeyboardLook {
    #[default]
    Idle,
    Center,
    Turn {
        yaw: f32,
        pitch: f32,
    },
}

impl ActionSnapshot {
    /// Combines directions within a group. Pressing two keys in the same direction turns once.
    pub fn keyboard_look(&self, sensitivity: f32) -> KeyboardLook {
        use Action::*;
        if self.input_mode != InputMode::KeyboardMouse {
            return KeyboardLook::Idle;
        }
        let held = |action: Action| self.phases[action as usize].held;
        if held(LookCenter) {
            return KeyboardLook::Center;
        }
        let turn = |left: bool, right: bool, up: bool, down: bool, degrees: f32| {
            let yaw = f32::from(i8::from(right) - i8::from(left)) * degrees;
            let pitch = f32::from(i8::from(down) - i8::from(up)) * degrees;
            if yaw == 0.0 && pitch == 0.0 {
                KeyboardLook::Idle
            } else {
                KeyboardLook::Turn { yaw, pitch }
            }
        };
        if held(LookUpSlight) || held(LookDownSlight) {
            return turn(false, false, held(LookUpSlight), held(LookDownSlight), 15.0);
        }
        let left = held(LookLeftStep) || held(LookUpLeft) || held(LookDownLeft);
        let right = held(LookRightStep) || held(LookUpRight) || held(LookDownRight);
        let up = held(LookUpStep) || held(LookUpLeft) || held(LookUpRight);
        let down = held(LookDownStep) || held(LookDownLeft) || held(LookDownRight);
        const STEP: f32 = 45.0;
        if left || right || up || down {
            return turn(left, right, up, down, STEP);
        }
        let (left, right) = (held(LookLeftSmooth), held(LookRightSmooth));
        let (up, down) = (held(LookUpSmooth), held(LookDownSmooth));
        turn(left, right, up, down, STEP * sensitivity)
    }
}
