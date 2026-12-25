//! Samples semantic hotbar selection before transport admission.
use std::time::Duration;

use bevy::{
    input::mouse::{AccumulatedMouseScroll, MouseScrollUnit},
    prelude::{Local, Res, ResMut},
    time::{Real, Time},
};
use client_state::{PlayerRuntime, RuntimeSettings, ScreenFocus, SemanticInputSnapshot};
use protocol::HOTBAR_SLOT_COUNT;
use semantic_input::{Action, HOTBAR_DIGIT_ACTIONS};

/// Bedrock's shortest gap between steps from a precise device such as a trackpad, which reports
/// one gesture as many small deltas.
pub const PRECISE_WHEEL_INTERVAL: Duration = Duration::from_millis(60);

/// Turns wheel motion into hotbar steps. As in Bedrock, any motion is one step whatever its size,
/// and only precise motion waits between steps. Callers apply at most one step per frame.
#[derive(Debug, Default)]
pub struct WheelSteps {
    last_precise: Option<Duration>, // Last precise motion that stepped.
}

impl WheelSteps {
    /// Returns the selection action for one wheel motion at `now`, where positive `delta_y` turns
    /// the wheel away from the player. Call it only when the step can be applied, because a precise
    /// step starts the interval.
    pub fn step(&mut self, delta_y: f32, unit: MouseScrollUnit, now: Duration) -> Option<Action> {
        if !delta_y.is_finite() || delta_y == 0.0 {
            return None;
        }
        if unit == MouseScrollUnit::Pixel {
            if self
                .last_precise
                .is_some_and(|last| now.saturating_sub(last) < PRECISE_WHEEL_INTERVAL)
            {
                return None;
            }
            self.last_precise = Some(now);
        }
        Some(if delta_y < 0.0 {
            Action::HotbarNext
        } else {
            Action::HotbarPrevious
        })
    }
}

/// Resolves one selection action using the same slot identities as semantic hotbar input.
pub fn slot_for_action(action: Action, current: u8) -> Option<u8> {
    if let Some(index) = HOTBAR_DIGIT_ACTIONS
        .iter()
        .position(|candidate| *candidate == action)
    {
        return u8::try_from(index).ok();
    }
    let delta = cycle_delta(action)?;
    Some((i32::from(current) + delta).rem_euclid(i32::from(HOTBAR_SLOT_COUNT)) as u8)
}

/// Queues number-key, controller and mouse-wheel selection using the current screen authority.
pub fn queue_hotbar_selection(
    mut player_runtime: ResMut<PlayerRuntime>,
    input: Res<SemanticInputSnapshot>,
    scroll: Res<AccumulatedMouseScroll>,
    focus: Res<ScreenFocus>,
    settings: Res<RuntimeSettings>,
    time: Res<Time<Real>>,
    mut wheel: Local<WheelSteps>,
) {
    if input
        .snapshot()
        .is_some_and(|snapshot| snapshot.ordered.is_some())
    {
        return;
    }
    // Direct number-key selection. The router only resolves Hotbar1..9 in the Gameplay context,
    // so digits typed while chat is focused never reach this snapshot.
    let mut requested: Option<u8> = None;
    for &action in HOTBAR_DIGIT_ACTIONS {
        if input.phase(action).pressed {
            requested = slot_for_action(action, 0);
        }
    }

    // Controller actions are router-gated; raw wheel input needs the same screen ownership.
    let mut cycle: i32 = 0;
    if input.phase(Action::HotbarNext).pressed {
        cycle += cycle_delta(Action::HotbarNext).expect("cycle action");
    }
    if input.phase(Action::HotbarPrevious).pressed {
        cycle += cycle_delta(Action::HotbarPrevious).expect("cycle action");
    }
    let wheel_enabled = settings
        .user_settings_update()
        .1
        .gameplay
        .mouse_wheel_hotbar_scrolling;
    // The accumulated scroll already merges a frame's motion into one step.
    if wheel_enabled
        && !focus.absorbs_input
        && let Some(step) = wheel.step(scroll.delta.y, scroll.unit, time.elapsed())
    {
        cycle += cycle_delta(step).expect("cycle action");
    }

    if requested.is_none() && cycle != 0 {
        let current = i32::from(
            player_runtime
                .inventory
                .selected_hotbar_slot(player_runtime.facts.player_game_mode())
                .unwrap_or(0)
                .min(HOTBAR_SLOT_COUNT - 1),
        );
        let slots = i32::from(HOTBAR_SLOT_COUNT);
        requested = Some((((current + cycle) % slots + slots) % slots) as u8);
    }

    if let Some(target) = requested {
        let game_mode = player_runtime.facts.player_game_mode();
        player_runtime
            .inventory
            .queue_local_hotbar_selection(target, game_mode);
    }
}

/// Supplies one direction policy to both frame and ordered selection consumers.
fn cycle_delta(action: Action) -> Option<i32> {
    match action {
        Action::HotbarNext => Some(1),
        Action::HotbarPrevious => Some(-1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::{App, Update, Vec2};
    use semantic_input::{
        ActionPhase, ActionSnapshot, InputMode,
        finalized::FinalizedInput,
        identity::{InputAuthorityGeneration, InputSequence},
    };

    /// Builds an unordered app at slot 0 whose clock never moves.
    fn unordered_app(input: SemanticInputSnapshot) -> App {
        let mut player = PlayerRuntime(player_state::PlayerState::new(1));
        player.inventory.set_local_selected_slot(0);
        let mut app = App::new();
        app.insert_resource(player)
            .insert_resource(input)
            .init_resource::<Time<Real>>()
            .add_systems(Update, queue_hotbar_selection);
        app
    }

    /// Runs one frame with this wheel motion and returns the selected slot.
    fn wheel_frame(
        app: &mut App,
        delta_y: f32,
        unit: MouseScrollUnit,
        wheel_enabled: bool,
        absorbs_input: bool,
    ) -> Option<u8> {
        let mut user_settings = ui::UserSettings::default();
        user_settings.gameplay.mouse_wheel_hotbar_scrolling = wheel_enabled;
        let mut settings = RuntimeSettings::default();
        settings.replace_user_settings(user_settings);
        app.insert_resource(settings)
            .insert_resource(ScreenFocus {
                absorbs_input,
                ..Default::default()
            })
            .insert_resource(AccumulatedMouseScroll {
                delta: Vec2::new(0.0, delta_y),
                unit,
            });
        app.update();
        app.world()
            .resource::<PlayerRuntime>()
            .selected_hotbar_slot()
    }

    /// Runs one unordered notch frame from slot 0 and returns the selected slot.
    fn selected_slot(
        delta_y: f32,
        wheel_enabled: bool,
        absorbs_input: bool,
        input: SemanticInputSnapshot,
    ) -> Option<u8> {
        wheel_frame(
            &mut unordered_app(input),
            delta_y,
            MouseScrollUnit::Line,
            wheel_enabled,
            absorbs_input,
        )
    }

    /// A finalized unordered frame with one pressed action.
    fn pressing(action: Action) -> SemanticInputSnapshot {
        let mut phases = [ActionPhase::default(); Action::COUNT];
        phases[action as usize].pressed = true;
        SemanticInputSnapshot(FinalizedInput::from_finalized(ActionSnapshot {
            ordered: None,
            admitted_desktop: Vec::new(),
            frame_sequence: InputSequence::new(1),
            authority_generation: InputAuthorityGeneration::INITIAL,
            movement: [0.0; 2],
            raw_movement: [0.0; 2],
            analogue_movement: [0.0; 2],
            movement_buttons: Default::default(),
            look_delta: [0.0; 2],
            input_mode: InputMode::GamePad,
            phases,
            release_reasons: [None; Action::COUNT],
            authority_released: false,
        }))
    }

    /// Notches wait for no cooldown, and their size does not matter.
    #[test]
    fn every_notch_is_one_step() {
        let mut wheel = WheelSteps::default();
        for (delta_y, expected) in [
            (-1.0, Action::HotbarNext),
            (-1.0, Action::HotbarNext),
            (-3.0, Action::HotbarNext),
            (-0.25, Action::HotbarNext),
            (1.0, Action::HotbarPrevious),
        ] {
            assert_eq!(
                wheel.step(delta_y, MouseScrollUnit::Line, Duration::ZERO),
                Some(expected),
                "{delta_y}"
            );
        }
    }

    /// Dropped trackpad deltas neither accumulate nor extend the wait.
    #[test]
    fn precise_motion_steps_once_per_interval() {
        let mut wheel = WheelSteps::default();
        let mut steps_at = Vec::new();
        for millis in 0..=130 {
            if wheel
                .step(-0.5, MouseScrollUnit::Pixel, Duration::from_millis(millis))
                .is_some()
            {
                steps_at.push(Duration::from_millis(millis));
            }
        }
        assert_eq!(
            steps_at,
            [0, 1, 2].map(|step| PRECISE_WHEEL_INTERVAL * step)
        );
    }

    #[test]
    fn notches_ignore_the_precise_interval() {
        let mut wheel = WheelSteps::default();
        for unit in [
            MouseScrollUnit::Pixel,
            MouseScrollUnit::Line,
            MouseScrollUnit::Line,
        ] {
            assert_eq!(
                wheel.step(1.0, unit, Duration::ZERO),
                Some(Action::HotbarPrevious)
            );
        }
        assert_eq!(
            wheel.step(1.0, MouseScrollUnit::Pixel, Duration::ZERO),
            None
        );
    }

    #[test]
    fn motionless_and_malformed_deltas_do_not_start_the_interval() {
        let mut wheel = WheelSteps::default();
        for delta_y in [0.0, -0.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                wheel.step(delta_y, MouseScrollUnit::Pixel, Duration::ZERO),
                None
            );
        }
        assert_eq!(
            wheel.step(-1.0, MouseScrollUnit::Pixel, Duration::ZERO),
            Some(Action::HotbarNext)
        );
    }

    #[test]
    fn steps_wrap_at_both_ends_of_the_hotbar() {
        let last = HOTBAR_SLOT_COUNT - 1;
        assert_eq!(slot_for_action(Action::HotbarNext, last), Some(0));
        assert_eq!(slot_for_action(Action::HotbarPrevious, 0), Some(last));
    }

    #[test]
    fn unordered_wheel_needs_the_setting_and_gameplay_focus() {
        let idle = SemanticInputSnapshot::default;
        let last = HOTBAR_SLOT_COUNT - 1;
        assert_eq!(selected_slot(-1.0, true, false, idle()), Some(1));
        assert_eq!(selected_slot(1.0, true, false, idle()), Some(last));
        assert_eq!(selected_slot(-1.0, true, true, idle()), Some(0));
        assert_eq!(selected_slot(-1.0, false, false, idle()), Some(0));
    }

    /// Motion that may not select must not hold back the next frame's.
    #[test]
    fn rejected_precise_motion_does_not_start_the_interval() {
        for (wheel_enabled, absorbs_input) in [(false, false), (true, true), (false, true)] {
            let mut app = unordered_app(SemanticInputSnapshot::default());
            let mut frame = |wheel_enabled, absorbs_input| {
                wheel_frame(
                    &mut app,
                    -4.0,
                    MouseScrollUnit::Pixel,
                    wheel_enabled,
                    absorbs_input,
                )
            };
            assert_eq!(frame(wheel_enabled, absorbs_input), Some(0), "rejected");
            assert_eq!(frame(true, false), Some(1), "accepted");
            assert_eq!(frame(true, false), Some(1), "inside the interval");
        }
    }

    /// The opt-out covers the wheel only, not controller buttons.
    #[test]
    fn opting_out_keeps_unordered_hotbar_buttons() {
        let next = || pressing(Action::HotbarNext);
        assert_eq!(selected_slot(-1.0, false, false, next()), Some(1));
        assert_eq!(selected_slot(-1.0, true, false, next()), Some(2));
    }
}
