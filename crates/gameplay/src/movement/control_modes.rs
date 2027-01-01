//! Latched sprint and sneak state: sprint key, double-tap forward, toggle options and
//! the conditions that end a sprint.

use std::time::Duration;

/// Minimum forward input needed to begin sprinting.
pub(super) const SPRINT_THRESHOLD: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Food level at or below which survival sprinting is refused.
pub const SPRINT_HUNGER_FLOOR: u16 = 6;

/// Stamina capacity on a full hunger bar; the effective maximum scales with hunger.
pub const MAX_STAMINA: f32 = client_world::MAX_STAMINA;
/// Stamina drained per second while sprinting.
const STAMINA_DRAIN_PER_SECOND: f32 = 20.0;
/// Stamina regenerated per second once the rest delay has passed.
const STAMINA_REGEN_PER_SECOND: f32 = 25.0;
/// Sprint-free time before regeneration resumes.
const STAMINA_REGEN_DELAY: Duration = Duration::from_millis(500);
/// Extra stamina each jump initiated while sprinting costs, flat units of the full bar.
const SPRINT_JUMP_STAMINA_COST: f32 = 5.0;

/// One render frame of sprint/sneak-relevant facts.
#[derive(Debug, Clone, Copy, Default)]
pub struct ControlObservation {
    pub now: Duration,
    /// Held controls are already resolved; physical toggle latches retain their own intent.
    pub resolved_movement: bool,
    /// Forward axis after device normalization; positive is forward.
    pub forward: f32,
    pub sideways: f32,
    /// Touch sprint ends when its initiating sprint control is released.
    pub touch_input: bool,
    pub sprint_pressed: bool,
    pub sprint_held: bool,
    pub sneak_pressed: bool,
    pub sneak_held: bool,
    pub toggle_sprint: bool,
    pub always_sprint: bool,
    pub toggle_sneak: bool,
    /// Hunger prevents both new and continuing sprints.
    pub sprint_blocked: bool,
    /// Hunger as a fraction of its maximum; the stamina ceiling scales with it.
    pub hunger_fraction: f32,
    /// Using an item prevents a new sprint without stopping an existing one.
    pub sprint_start_blocked: bool,
    /// Ability flight is active, where sneak means descend and never latches.
    pub flying: bool,
    /// In water or swimming, where touch's crouch button sinks while held and never latches.
    pub in_water: bool,
    /// Riding, or got off this frame: touch's crouch button gets off and leaves the latch alone.
    pub mounted: bool,
    /// Vanilla cannot stop an existing sprint while the previous
    /// swimming pose has current body-water contact.
    pub retain_sprint: bool,
    /// Input is suspended under persistent controls, so sneak keeps its last state.
    pub hold_sneak: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ControlOutput {
    pub sprint_request: bool,
    pub sprint_down: bool,
    pub stop_sprinting: bool,
    pub sneaking: bool,
    /// The sneak control is the toggle control here, whether or not it is held.
    pub sneak_toggles: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ControlModes {
    /// Touch's stick finger steered the player last frame.
    touch_steering: bool,
    sprinting: bool,
    sprint_toggled: bool,
    was_always_sprint: bool,
    sneak_toggled: bool,
    sneaking: bool,
    stop_sprinting: bool,
    started_by_sprint_control: bool,
    /// Current stamina in `0.0..=MAX_STAMINA`, drained while sprinting.
    stamina: f32,
    /// Set when stamina empties: sprint stays off like a released key until a fresh press,
    /// or until stamina refills while the sprint button is still held from before.
    stamina_exhausted: bool,
    /// Frame time of the previous update, for drain and regeneration amounts.
    previous_now: Option<Duration>,
    /// Frame time sprinting last drained stamina; regeneration waits out the delay from it.
    last_sprint_now: Option<Duration>,
}

impl Default for ControlModes {
    fn default() -> Self {
        Self {
            touch_steering: false,
            sprinting: false,
            sprint_toggled: false,
            was_always_sprint: false,
            sneak_toggled: false,
            sneaking: false,
            stop_sprinting: false,
            started_by_sprint_control: false,
            stamina: MAX_STAMINA,
            stamina_exhausted: false,
            previous_now: None,
            last_sprint_now: None,
        }
    }
}

impl ControlModes {
    /// Sprint and sneak toggles, which outlive the tap that set them.
    pub(super) fn latched_buttons(&self) -> (bool, bool) {
        (self.sprint_toggled, self.sneak_toggled)
    }

    /// Ends touch's sprint toggle when the steering finger lifts or a screen takes its input;
    /// sneak keeps its toggle through both.
    pub(super) fn observe_touch(&mut self, steering: bool, input_released: bool) {
        let lifted = std::mem::replace(&mut self.touch_steering, steering) && !steering;
        if lifted || input_released {
            self.sprint_toggled = false;
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Clears latches while input is suspended; persistent controls keep sneak.
    pub fn suspend(&mut self, persist_sneak: bool) {
        let kept = *self;
        self.reset();
        if persist_sneak {
            self.sneak_toggled = kept.sneak_toggled;
            self.sneaking = kept.sneaking;
        }
    }

    /// Adopts the completed fixed tick's actor flag without changing toggle intent.
    pub(crate) fn adopt_tick_sprinting(&mut self, sprinting: bool) {
        self.sprinting = sprinting;
        self.stop_sprinting = false;
    }

    /// Adopts server actor states without changing the user's toggle requests.
    pub fn adopt_server_flags(&mut self, sprinting: Option<bool>, sneaking: Option<bool>) {
        if let Some(sprinting) = sprinting {
            self.sprinting = sprinting;
        }
        if let Some(sneaking) = sneaking {
            self.sneaking = sneaking;
        }
    }

    /// Current stamina in `0.0..=MAX_STAMINA` units.
    #[must_use]
    pub fn stamina(&self) -> f32 {
        self.stamina
    }

    /// Whether stamina currently blocks sprinting, like the hunger floor blocks it.
    #[must_use]
    pub fn stamina_blocked(&self) -> bool {
        self.stamina_exhausted || self.stamina <= 0.0
    }

    /// Charges the extra stamina for jumps the simulator initiated while sprinting.
    ///
    /// Held jump bunny-hops initiate a jump on every landing, so charging per
    /// initiation — not per key press — costs every hop exactly once.
    pub fn charge_sprint_jumps(&mut self, jumps: u32) {
        if jumps == 0 {
            return;
        }
        self.stamina = (self.stamina - SPRINT_JUMP_STAMINA_COST * jumps as f32).max(0.0);
        if self.stamina <= 0.0 {
            self.stamina_exhausted = true;
            self.sprint_toggled = false;
        }
    }

    pub fn update(&mut self, observed: ControlObservation) -> ControlOutput {
        let delta = observed
            .now
            .checked_sub(self.previous_now.unwrap_or(observed.now))
            .unwrap_or_default();
        self.previous_now = Some(observed.now);
        let hunger_fraction = observed.hunger_fraction.clamp(0.0, 1.0);
        let stamina_maximum = MAX_STAMINA * hunger_fraction;
        self.stamina = self.stamina.min(stamina_maximum);
        let always_sprint = observed.always_sprint && !observed.resolved_movement;
        // Emptying the bar deactivates sprint like running out of saturation: the toggle
        // clears and sprint stays off until a fresh press, or until stamina refills to
        // its effective maximum while the button is still held from before emptying —
        // the ordinary held-sprint admission below then resumes it.
        let stamina_full = stamina_maximum > 0.0 && self.stamina >= stamina_maximum;
        if observed.sprint_pressed || (stamina_full && (observed.sprint_held || always_sprint)) {
            self.stamina_exhausted = false;
        }
        if self.stamina <= 0.0 && stamina_maximum > 0.0 && !observed.flying {
            self.stamina_exhausted = true;
            self.sprint_toggled = false;
        }
        let stamina_blocked = !observed.flying && (self.stamina_exhausted || self.stamina <= 0.0);
        let moving_forward = observed.forward >= SPRINT_THRESHOLD;
        // Touch swaps its crouch button for another control on a mount, in flight and in water.
        let sneak_toggles = observed.toggle_sneak
            && !(observed.touch_input
                && (observed.mounted || observed.flying || observed.in_water));
        let sneaking = if observed.hold_sneak {
            self.sneaking
        } else if observed.resolved_movement {
            observed.sneak_held
        } else if observed.toggle_sneak && observed.touch_input && observed.mounted {
            self.sneak_toggled
        } else if sneak_toggles && !observed.flying {
            if observed.sneak_pressed {
                self.sneak_toggled = !self.sneak_toggled;
            }
            self.sneak_toggled
        } else {
            self.sneak_toggled = false;
            observed.sneak_held
        };
        self.sneaking = sneaking;

        if self.was_always_sprint && !always_sprint && !observed.retain_sprint {
            self.sprinting = false;
            self.stop_sprinting = true;
        }
        self.was_always_sprint = always_sprint;

        if observed.resolved_movement {
            if !observed.sprint_held && !observed.retain_sprint {
                self.stop_sprinting |= self.sprinting;
                self.sprinting = false;
            }
        } else if observed.toggle_sprint {
            // Native toggling only flips the latch; like a released key, clearing it leaves an
            // ongoing keyboard sprint to the direction, stall and touch stops.
            if observed.sprint_pressed {
                self.sprint_toggled = !self.sprint_toggled;
            }
        } else {
            self.sprint_toggled = false;
        }

        let sprint_down = always_sprint
            || if observed.resolved_movement {
                observed.sprint_held
            } else if observed.toggle_sprint {
                self.sprint_toggled
            } else {
                observed.sprint_held
            };
        let directional = if self.sprinting {
            can_continue_sprint(observed.sideways, observed.forward)
        } else {
            moving_forward
        };
        let touch_released = observed.touch_input && self.started_by_sprint_control && !sprint_down;
        let can_sprint = directional
            && !observed.sprint_blocked
            && !stamina_blocked
            && !touch_released
            && (self.sprinting || !observed.sprint_start_blocked);
        if !can_sprint {
            if !observed.retain_sprint {
                self.sprinting = false;
            }
        } else if always_sprint
            || (observed.sprint_held && (observed.resolved_movement || !observed.toggle_sprint))
            || (!observed.resolved_movement && self.sprint_toggled)
        {
            if !self.sprinting {
                self.started_by_sprint_control = sprint_down;
            }
            self.sprinting = true;
        }
        if !observed.flying {
            let seconds = delta.as_secs_f32();
            if self.sprinting {
                self.stamina = (self.stamina - STAMINA_DRAIN_PER_SECOND * seconds).max(0.0);
                if self.stamina <= 0.0 && stamina_maximum > 0.0 {
                    self.stamina_exhausted = true;
                    self.sprint_toggled = false;
                }
                self.last_sprint_now = Some(observed.now);
            } else if self.last_sprint_now.is_none_or(|last| {
                observed
                    .now
                    .checked_sub(last)
                    .is_some_and(|rested| rested >= STAMINA_REGEN_DELAY)
            }) {
                self.stamina =
                    (self.stamina + STAMINA_REGEN_PER_SECOND * seconds).min(stamina_maximum);
            }
        }
        ControlOutput {
            sprint_request: self.sprinting,
            sprint_down,
            stop_sprinting: self.stop_sprinting,
            sneaking,
            sneak_toggles,
        }
    }
}

/// Existing sprints permit a reduced forward component only within the forward cone.
pub(super) fn can_continue_sprint(sideways: f32, forward: f32) -> bool {
    (sideways * sideways + forward * forward).sqrt() >= SPRINT_THRESHOLD
        && forward > 0.0
        && sideways.abs() <= SPRINT_THRESHOLD
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(millis: u64, forward: f32) -> ControlObservation {
        ControlObservation {
            now: Duration::from_millis(millis),
            forward,
            hunger_fraction: 1.0,
            ..ControlObservation::default()
        }
    }

    /// Analogue admission and continuation have distinct input thresholds.
    #[test]
    fn analogue_sprint_uses_start_threshold_and_continuation_cone() {
        let mut modes = ControlModes::default();
        let below = f32::from_bits(SPRINT_THRESHOLD.to_bits() - 1);
        assert!(
            !modes
                .update(ControlObservation {
                    sprint_held: true,
                    ..frame(0, below)
                })
                .sprint_request
        );
        assert!(
            modes
                .update(ControlObservation {
                    sprint_held: true,
                    ..frame(50, SPRINT_THRESHOLD)
                })
                .sprint_request
        );
        assert!(
            modes
                .update(ControlObservation {
                    sideways: 0.6,
                    ..frame(100, 0.5)
                })
                .sprint_request
        );
        assert!(
            !modes
                .update(ControlObservation {
                    sideways: 0.8,
                    ..frame(150, 0.5)
                })
                .sprint_request
        );
    }

    /// Sprinting drains stamina; at zero it blocks sprinting until regeneration after the rest delay.
    #[test]
    fn stamina_drains_blocks_at_zero_and_regenerates_after_rest() {
        let mut modes = ControlModes::default();
        let sprinting = |millis| ControlObservation {
            sprint_held: true,
            ..frame(millis, 1.0)
        };
        // 100 units at 20/s: five seconds of sprinting empties the bar.
        for millis in (0..=4_950).step_by(50) {
            assert!(
                modes.update(sprinting(millis)).sprint_request,
                "sprinting at {millis} ms"
            );
        }
        assert!(
            modes.stamina() <= 1.0,
            "nearly drained: {}",
            modes.stamina()
        );
        assert!(
            modes.update(sprinting(5_000)).sprint_request,
            "the last unit still sprints"
        );
        assert_eq!(modes.stamina(), 0.0);
        assert!(
            !modes.update(sprinting(5_050)).sprint_request,
            "an empty bar cannot sprint"
        );
        // Within the 0.5 s rest delay nothing regenerates yet.
        let stopped = modes.update(frame(5_400, 1.0));
        assert!(!stopped.sprint_request);
        assert_eq!(modes.stamina(), 0.0, "still resting at 400 ms");
        // After the delay regeneration runs and sprinting is possible again above zero.
        let walking = modes.update(frame(5_600, 1.0));
        assert!(!walking.sprint_request, "walking while regenerating");
        assert!(modes.stamina() > 0.0, "regenerating: {}", modes.stamina());
        assert!(
            !modes.update(sprinting(5_650)).sprint_request,
            "holding the key does not resume sprinting before the bar refills"
        );
        // Walking (no sprint held) refills the bar; the next held frame at full resumes
        // sprinting through the ordinary held admission, with no fresh press.
        let mut millis = 5_700;
        while modes.stamina() < MAX_STAMINA {
            modes.update(frame(millis, 1.0));
            millis += 50;
        }
        assert_eq!(modes.stamina(), MAX_STAMINA);
        assert!(
            modes.update(sprinting(millis)).sprint_request,
            "a still-held button resumes sprinting once the bar is full"
        );
    }

    /// Hunger scales the stamina ceiling and clamps the current value down to it.
    #[test]
    fn hunger_scales_the_stamina_ceiling() {
        let mut modes = ControlModes::default();
        let half_hungry = |millis| ControlObservation {
            hunger_fraction: 0.5,
            ..frame(millis, 1.0)
        };
        modes.update(half_hungry(0));
        assert_eq!(modes.stamina(), MAX_STAMINA * 0.5);
        modes.update(ControlObservation {
            hunger_fraction: 0.0,
            ..frame(50, 1.0)
        });
        assert_eq!(modes.stamina(), 0.0, "no hunger, no stamina");
        assert!(
            !modes
                .update(ControlObservation {
                    sprint_held: true,
                    hunger_fraction: 0.0,
                    ..frame(100, 1.0)
                })
                .sprint_request,
            "zero hunger cannot sprint on stamina"
        );
    }

    /// Each initiated sprint jump costs extra stamina, held re-jumps included.
    #[test]
    fn sprint_jump_costs_extra_stamina() {
        let mut modes = ControlModes::default();
        modes.charge_sprint_jumps(0);
        assert_eq!(modes.stamina(), MAX_STAMINA, "no jump, no charge");
        modes.charge_sprint_jumps(1);
        assert_eq!(modes.stamina(), MAX_STAMINA - SPRINT_JUMP_STAMINA_COST);
        modes.charge_sprint_jumps(2);
        assert_eq!(
            modes.stamina(),
            MAX_STAMINA - 3.0 * SPRINT_JUMP_STAMINA_COST,
            "every held re-jump charges"
        );
        // A sprint jump that empties the bar engages the same exhaustion latch.
        let mut low = ControlModes::default();
        low.update(frame(0, 1.0));
        for millis in (50..=4_950).step_by(50) {
            low.update(ControlObservation {
                sprint_held: true,
                ..frame(millis, 1.0)
            });
        }
        assert!(
            low.stamina() <= SPRINT_JUMP_STAMINA_COST,
            "low: {}",
            low.stamina()
        );
        low.charge_sprint_jumps(1);
        assert_eq!(low.stamina(), 0.0);
        assert!(
            !low.update(ControlObservation {
                sprint_held: true,
                ..frame(5_050, 1.0)
            })
            .sprint_request,
            "the emptying jump blocks sprinting like draining to zero"
        );
    }

    /// A server sneak correction during suspended input replaces the retained sneak.
    #[test]
    fn server_sneak_correction_replaces_sneak_retained_while_suspended() {
        let mut modes = ControlModes::default();
        let toggle = ControlObservation {
            toggle_sneak: true,
            sneak_pressed: true,
            ..frame(0, 0.0)
        };
        assert!(modes.update(toggle).sneaking);
        modes.suspend(true);
        modes.adopt_server_flags(None, Some(false));
        let suspended = ControlObservation {
            toggle_sneak: true,
            hold_sneak: true,
            ..frame(50, 0.0)
        };
        assert!(!modes.update(suspended).sneaking);
    }

    /// Touch release stops a key-started sprint while keyboard release remains latched.
    #[test]
    fn touch_sprint_control_release_ends_its_sprint() {
        let mut modes = ControlModes::default();
        assert!(
            modes
                .update(ControlObservation {
                    touch_input: true,
                    sprint_held: true,
                    ..frame(0, 1.0)
                })
                .sprint_request
        );
        assert!(
            !modes
                .update(ControlObservation {
                    touch_input: true,
                    ..frame(50, 1.0)
                })
                .sprint_request
        );
    }

    /// Item use blocks a new sprint while an existing sprint keeps its actor state.
    #[test]
    fn item_use_only_blocks_new_sprint_admission() {
        let mut modes = ControlModes::default();
        assert!(
            !modes
                .update(ControlObservation {
                    sprint_held: true,
                    sprint_start_blocked: true,
                    ..frame(0, 1.0)
                })
                .sprint_request
        );
        assert!(
            modes
                .update(ControlObservation {
                    sprint_held: true,
                    ..frame(50, 1.0)
                })
                .sprint_request
        );
        assert!(
            modes
                .update(ControlObservation {
                    sprint_start_blocked: true,
                    ..frame(100, 1.0)
                })
                .sprint_request
        );
    }

    #[test]
    fn sprint_key_latches_until_forward_input_ends() {
        let mut modes = ControlModes::default();
        let held = ControlObservation {
            sprint_held: true,
            ..frame(0, 1.0)
        };
        assert!(modes.update(held).sprint_request);
        assert!(modes.update(frame(50, 1.0)).sprint_request);
        assert!(!modes.update(frame(100, 0.0)).sprint_request);
        assert!(!modes.update(frame(900, 1.0)).sprint_request);
    }

    #[test]
    fn wet_swimming_retains_sprint_until_the_native_stop_path_is_available() {
        let mut modes = ControlModes::default();
        assert!(
            modes
                .update(ControlObservation {
                    sprint_held: true,
                    ..frame(0, 1.0)
                })
                .sprint_request
        );
        for (millis, forward, sneak, blocked) in [
            (50, -1.0, false, false),
            (100, 0.0, false, false),
            (150, 1.0, true, false),
            (200, 1.0, false, true),
        ] {
            assert!(
                modes
                    .update(ControlObservation {
                        retain_sprint: true,
                        sneak_held: sneak,
                        sprint_blocked: blocked,
                        ..frame(millis, forward)
                    })
                    .sprint_request
            );
        }
        assert!(!modes.update(frame(250, -1.0)).sprint_request);
        // Retention inhibits stopping; it cannot create an invalid new start.
        assert!(
            !modes
                .update(ControlObservation {
                    retain_sprint: true,
                    sprint_held: true,
                    ..frame(300, -1.0)
                })
                .sprint_request
        );
    }

    #[test]
    fn completed_sprint_state_does_not_replace_toggle_intent() {
        let mut modes = ControlModes::default();
        modes.adopt_tick_sprinting(true);
        assert!(!modes.sprint_toggled);
        assert!(
            modes
                .update(ControlObservation {
                    retain_sprint: true,
                    ..frame(50, -1.0)
                })
                .sprint_request
        );
        modes.adopt_tick_sprinting(false);
        assert!(!modes.update(frame(100, 1.0)).sprint_request);
    }

    /// Metadata changes actor state without replacing the player's toggle request.
    #[test]
    fn server_sprint_flags_preserve_toggle_intent() {
        for held in [false, true] {
            let mut modes = ControlModes::default();
            assert!(
                modes
                    .update(ControlObservation {
                        toggle_sprint: true,
                        sprint_pressed: true,
                        sprint_held: true,
                        ..frame(0, 1.0)
                    })
                    .sprint_request
            );
            modes.adopt_server_flags(Some(false), None);
            let resumed = modes.update(ControlObservation {
                toggle_sprint: true,
                sprint_held: held,
                ..frame(50, 1.0)
            });
            assert!(resumed.sprint_down);
            assert!(resumed.sprint_request);
            assert!(!resumed.stop_sprinting);
        }
        let mut modes = ControlModes::default();
        modes.adopt_server_flags(Some(true), None);
        modes.adopt_tick_sprinting(false);
        assert!(
            !modes
                .update(ControlObservation {
                    toggle_sprint: true,
                    ..frame(50, 1.0)
                })
                .sprint_request
        );
    }

    #[test]
    fn render_frame_forward_taps_wait_for_fixed_tick_admission() {
        let mut modes = ControlModes::default();
        modes.update(frame(0, 1.0));
        modes.update(frame(100, 0.0));
        assert!(!modes.update(frame(200, 1.0)).sprint_request);

        let mut slow = ControlModes::default();
        slow.update(frame(0, 1.0));
        slow.update(frame(100, 0.0));
        assert!(!slow.update(frame(900, 1.0)).sprint_request);
    }

    #[test]
    fn sneak_retains_sprint_and_hunger_ends_it() {
        let mut modes = ControlModes::default();
        let sprint = ControlObservation {
            sprint_held: true,
            ..frame(0, 1.0)
        };
        assert!(modes.update(sprint).sprint_request);

        let sneak = ControlObservation {
            sneak_held: true,
            ..sprint
        };
        let output = modes.update(sneak);
        assert!(output.sneaking && output.sprint_request);

        let hungry = ControlObservation {
            sprint_blocked: true,
            ..sprint
        };
        assert!(!modes.update(hungry).sprint_request);
    }

    /// Toggle sprint survives key release; a second press clears the toggle without stopping
    /// the ongoing sprint, so only the next natural stop ends it and nothing restarts it.
    #[test]
    fn toggle_sprint_second_press_clears_the_toggle_without_stopping_the_sprint() {
        let mut modes = ControlModes::default();
        let press = |millis| ControlObservation {
            toggle_sprint: true,
            sprint_pressed: true,
            sprint_held: true,
            ..frame(millis, 1.0)
        };
        let walk = |millis, forward| ControlObservation {
            toggle_sprint: true,
            ..frame(millis, forward)
        };
        assert!(modes.update(press(0)).sprint_request);
        assert!(modes.update(walk(50, 1.0)).sprint_request);
        let second = modes.update(press(100));
        assert!(second.sprint_request && !second.stop_sprinting);
        assert!(modes.update(walk(150, 1.0)).sprint_request);
        assert!(!modes.update(walk(200, 0.0)).sprint_request);
        assert!(
            !modes.update(walk(250, 1.0)).sprint_request,
            "a cleared toggle does not restart the sprint"
        );
        assert!(modes.update(press(300)).sprint_request);
    }

    #[test]
    fn toggle_sneak_latches_and_flight_never_latches() {
        let mut modes = ControlModes::default();
        let press = ControlObservation {
            toggle_sneak: true,
            sneak_pressed: true,
            sneak_held: true,
            ..ControlObservation::default()
        };
        assert!(modes.update(press).sneaking);
        let released = ControlObservation {
            toggle_sneak: true,
            ..ControlObservation::default()
        };
        assert!(modes.update(released).sneaking);
        let flying = ControlObservation {
            flying: true,
            ..released
        };
        assert!(!modes.update(flying).sneaking);
        assert!(!modes.update(released).sneaking);
    }

    /// Touch's crouch button is held in flight and in water, which also end a crouch toggled on
    /// land.
    #[test]
    fn touch_sneak_never_toggles_in_flight_or_water() {
        let touch = ControlObservation {
            touch_input: true,
            toggle_sneak: true,
            ..Default::default()
        };
        let press = |observed| ControlObservation {
            sneak_pressed: true,
            sneak_held: true,
            ..observed
        };
        for away in [
            ControlObservation {
                flying: true,
                ..touch
            },
            ControlObservation {
                in_water: true,
                ..touch
            },
        ] {
            let mut modes = ControlModes::default();
            let toggled = modes.update(press(touch));
            assert!(toggled.sneaking && toggled.sneak_toggles);
            for observed in [away, press(away), away] {
                let output = modes.update(observed);
                assert_eq!(output.sneaking, observed.sneak_held, "{observed:?}");
                assert!(!output.sneak_toggles, "{observed:?}");
                assert_eq!(modes.latched_buttons(), (false, false));
            }
            assert!(!modes.update(touch).sneaking);
        }
    }

    /// Touch's crouch button gets off a mount, so it neither sets nor clears the toggle there.
    #[test]
    fn touch_sneak_on_a_mount_leaves_the_toggle_alone() {
        for toggled in [false, true] {
            let mut modes = ControlModes::default();
            let on_foot = ControlObservation {
                touch_input: true,
                toggle_sneak: true,
                ..Default::default()
            };
            modes.update(ControlObservation {
                sneak_pressed: toggled,
                ..on_foot
            });
            let output = modes.update(ControlObservation {
                mounted: true,
                sneak_pressed: true,
                sneak_held: true,
                ..on_foot
            });
            assert_eq!(output.sneaking, toggled);
            assert!(!output.sneak_toggles);
            assert_eq!(modes.update(on_foot).sneaking, toggled);
        }
    }

    #[test]
    fn toggle_disabled_follows_the_held_button() {
        let mut modes = ControlModes::default();
        let held = ControlObservation {
            sneak_held: true,
            ..ControlObservation::default()
        };
        assert!(modes.update(held).sneaking);
        assert!(!modes.update(ControlObservation::default()).sneaking);
    }
    #[test]
    fn resolved_controls_do_not_toggle_or_invert_physical_latches() {
        let mut modes = ControlModes::default();
        let held = ControlObservation {
            resolved_movement: true,
            toggle_sneak: true,
            toggle_sprint: true,
            always_sprint: true,
            sneak_pressed: true,
            sneak_held: true,
            sprint_pressed: true,
            sprint_held: true,
            forward: 1.0,
            hunger_fraction: 1.0,
            ..Default::default()
        };
        for _ in 0..2 {
            let active = modes.update(held);
            assert!(active.sneaking && active.sprint_request);
            let released = modes.update(ControlObservation {
                sneak_held: false,
                sprint_held: false,
                sneak_pressed: false,
                sprint_pressed: false,
                ..held
            });
            assert!(!released.sneaking && !released.sprint_request);
        }
        let physical = modes.update(ControlObservation {
            toggle_sneak: true,
            toggle_sprint: true,
            ..Default::default()
        });
        assert!(!physical.sneaking && !physical.sprint_down);
        modes.update(ControlObservation {
            toggle_sneak: true,
            sneak_pressed: true,
            ..Default::default()
        });
        modes.update(ControlObservation {
            sneak_held: false,
            ..held
        });
        let restored = modes.update(ControlObservation {
            toggle_sneak: true,
            ..Default::default()
        });
        assert!(
            restored.sneaking,
            "native ownership lost the physical toggle"
        );
    }
}
