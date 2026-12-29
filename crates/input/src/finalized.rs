//! Retained observations from the semantic input router.
use crate::{Action, ActionPhase, ActionSnapshot};

/// The last action frame accepted by the semantic router.
#[derive(Debug, Default, Clone)]
pub struct FinalizedInput(Option<ActionSnapshot>, bool);

impl FinalizedInput {
    /// Retains a finalized router result for consumers.
    pub fn from_finalized(snapshot: ActionSnapshot) -> Self {
        Self(Some(snapshot), false)
    }

    /// Whether the current movement buttons come from resolved mod controls.
    pub fn movement_is_resolved(&self) -> bool {
        self.1
    }

    /// Borrows the finalized action frame when one is available.
    #[must_use]
    pub fn snapshot(&self) -> Option<&ActionSnapshot> {
        self.0.as_ref()
    }

    /// Returns movement after input routing and filtering.
    #[must_use]
    pub fn movement(&self) -> [f32; 2] {
        self.0
            .as_ref()
            .map_or([0.0; 2], |snapshot| snapshot.movement)
    }

    /// Returns the original movement axes.
    #[must_use]
    pub fn raw_movement(&self) -> [f32; 2] {
        self.0
            .as_ref()
            .map_or([0.0; 2], |snapshot| snapshot.raw_movement)
    }

    /// Returns the analogue movement axes.
    #[must_use]
    pub fn analogue_movement(&self) -> [f32; 2] {
        self.0
            .as_ref()
            .map_or([0.0; 2], |snapshot| snapshot.analogue_movement)
    }

    /// Returns the finalized look delta.
    #[must_use]
    pub fn look_delta(&self) -> [f32; 2] {
        self.0
            .as_ref()
            .map_or([0.0; 2], |snapshot| snapshot.look_delta)
    }

    /// Returns the finalized phase of one action.
    #[must_use]
    pub fn phase(&self, action: Action) -> ActionPhase {
        self.0.as_ref().map_or(ActionPhase::default(), |snapshot| {
            snapshot.phases[action as usize]
        })
    }

    /// Adds one attack edge to an existing held input without changing its authority.
    pub fn request_mod_attack_press(&mut self) -> bool {
        let Some(snapshot) = self.0.as_mut() else {
            return false;
        };
        let attack = &mut snapshot.phases[Action::Attack as usize];
        if !attack.held || attack.pressed {
            return false;
        }
        attack.pressed = true;
        if let Some(ordered) = snapshot.ordered.as_mut() {
            ordered.push(crate::ActionEvent {
                action: Action::Attack,
                pressed: true,
                buttons: crate::ActionButtons::new(snapshot.phases.map(|phase| phase.held)),
            });
        }
        true
    }

    /// Applies one generic action filter after semantic authority has been resolved.
    /// Returns which requested attack and item-use repeats were admitted.
    pub fn filter_actions(
        &mut self,
        state: &mut crate::action_filter::ActionFilterState,
        owner: Option<u64>,
        time_us: u64,
        repeat: [bool; 2],
        use_tap: bool,
        decide: impl FnMut(
            &crate::action_filter::ActionFilterFrame,
        ) -> Option<crate::action_filter::ActionVerdict>,
    ) -> [bool; 2] {
        if let Some(snapshot) = self.0.as_mut() {
            state.filter_with_tap(snapshot, owner, time_us, repeat, use_tap, decide)
        } else {
            state.reset();
            [false; 2]
        }
    }

    /// Publishes the router result for this frame.
    pub fn replace(&mut self, snapshot: ActionSnapshot) {
        self.0 = Some(snapshot);
        self.1 = false;
    }

    /// Retires a frame that could not be finalized.
    pub fn clear(&mut self) {
        self.0 = None;
        self.1 = false;
    }
}

/// Retains only synthesized button ownership between finalized physical frames.
#[derive(Default)]
pub struct MovementOverlay {
    held: [bool; 3],
}

impl MovementOverlay {
    /// Overlays ordinary walking while retaining unrelated actions and physical releases.
    /// The caller arbitrates focus, world identity and manual movement first.
    pub fn apply(&mut self, input: &mut FinalizedInput, intent: Option<([f32; 2], [bool; 3])>) {
        input.1 = intent.is_some();
        self.remap(input, intent.map(|(axes, held)| (axes.map(Some), held)));
    }

    /// Replaces the supplied right and forward axes and holds the buttons as if their bindings
    /// were held, so the player's toggle and always-sprint modes still apply. An absent axis
    /// keeps its physical input. Leaves any resolved movement from [`Self::apply`] in place;
    /// `None` releases only this overlay's buttons.
    pub fn remap(
        &mut self,
        input: &mut FinalizedInput,
        intent: Option<([Option<f32>; 2], [bool; 3])>,
    ) {
        if let (Some(snapshot), Some((axes, _))) = (input.0.as_mut(), intent) {
            for (index, axis) in axes.into_iter().enumerate() {
                if let Some(axis) = axis {
                    snapshot.raw_movement[index] = axis;
                    snapshot.analogue_movement[index] = axis;
                }
            }
            let buttons = &mut snapshot.movement_buttons;
            // A replaced axis splits a D-pad diagonal into its two plain sides.
            if axes.iter().any(Option::is_some) {
                buttons.split_diagonals();
            }
            if let Some(right) = axes[0] {
                buttons.left = right < 0.0;
                buttons.right = right > 0.0;
            }
            if let Some(forward) = axes[1] {
                buttons.forward = forward > 0.0;
                buttons.backward = forward < 0.0;
            }
            // The physical vector was clamped with the replaced axis, so clamp the merged one.
            snapshot.movement = match axes {
                [Some(right), Some(forward)] => [right, forward],
                [None, None] => snapshot.movement,
                _ => crate::clamp_movement_vector(snapshot.raw_movement),
            };
        }
        self.hold(input, intent.map_or([false; 3], |(_, held)| held));
    }

    /// Holds the jump, sneak and sprint actions as if their bindings were held, leaving
    /// walking axes alone. A hold presses once when it starts and releases once when it ends,
    /// unless a physical binding holds the action; without a frame the holds are dropped.
    pub fn hold(&mut self, input: &mut FinalizedInput, held: [bool; 3]) {
        let Some(snapshot) = input.0.as_mut() else {
            self.held = [false; 3];
            return;
        };
        for (index, action) in [Action::Jump, Action::Sneak, Action::Sprint]
            .into_iter()
            .enumerate()
        {
            let phase = &mut snapshot.phases[action as usize];
            phase.pressed |= held[index] && !self.held[index] && !phase.held;
            phase.released |= self.held[index] && !held[index] && !phase.held;
            phase.held |= held[index];
        }
        self.held = held;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InputMode;

    /// Builds a frame with independently chosen movement observations.
    fn snapshot_with_carriers(
        movement: [f32; 2],
        raw_movement: [f32; 2],
        analogue_movement: [f32; 2],
    ) -> FinalizedInput {
        FinalizedInput(
            Some(ActionSnapshot {
                ordered: None,
                admitted_desktop: Vec::new(),
                frame_sequence: crate::identity::InputSequence::new(1),
                authority_generation: crate::identity::InputAuthorityGeneration::INITIAL,
                movement,
                raw_movement,
                analogue_movement,
                movement_buttons: Default::default(),
                touch_steering: false,
                look_delta: [0.0; 2],
                input_mode: InputMode::GamePad,
                phases: [ActionPhase::default(); Action::COUNT],
                release_reasons: [None; Action::COUNT],
                authority_released: false,
            }),
            false,
        )
    }

    #[test]
    fn absent_snapshots_report_zero_move_carriers() {
        let snapshot = FinalizedInput::default();
        assert_eq!(snapshot.movement(), [0.0; 2]);
        assert_eq!(snapshot.raw_movement(), [0.0; 2]);
        assert_eq!(snapshot.analogue_movement(), [0.0; 2]);
    }

    #[test]
    fn present_snapshots_expose_each_move_carrier_independently() {
        let snapshot = snapshot_with_carriers([0.6, 0.8], [1.0, 0.8], [0.6, 0.8]);
        assert_eq!(snapshot.movement(), [0.6, 0.8]);
        assert_eq!(snapshot.raw_movement(), [1.0, 0.8]);
        assert_eq!(snapshot.analogue_movement(), [0.6, 0.8]);
    }

    #[test]
    fn personal_attack_pulse_requires_current_held_input() {
        let mut missing = FinalizedInput::default();
        assert!(!missing.request_mod_attack_press());
        assert!(missing.snapshot().is_none());

        let mut released = snapshot_with_carriers([0.0; 2], [0.0; 2], [0.0; 2]);
        released.0.as_mut().unwrap().phases[Action::Attack as usize].released = true;
        let before = released.snapshot().unwrap().clone();
        assert!(!released.request_mod_attack_press());
        assert_eq!(released.snapshot(), Some(&before));
    }

    #[test]
    fn personal_attack_pulse_only_adds_one_attack_edge() {
        let mut input = snapshot_with_carriers([0.6, 0.8], [1.0, 0.8], [0.6, 0.8]);
        let snapshot = input.0.as_mut().unwrap();
        snapshot.phases[Action::Attack as usize].held = true;
        snapshot.phases[Action::Jump as usize].pressed = true;
        snapshot.look_delta = [1.0, -2.0];
        let mut expected = snapshot.clone();
        expected.phases[Action::Attack as usize].pressed = true;

        assert!(input.request_mod_attack_press());
        assert_eq!(input.snapshot(), Some(&expected));
        assert!(!input.request_mod_attack_press());
        assert_eq!(input.snapshot(), Some(&expected));
    }
    /// A remapped vector holds buttons as bindings would, without claiming resolved movement,
    /// and never clears resolution another overlay applied.
    #[test]
    fn remapped_vectors_hold_buttons_without_resolving_movement() {
        let mut overlay = MovementOverlay::default();
        let mut frame = snapshot_with_carriers([0.0; 2], [0.0; 2], [0.0; 2]);
        overlay.remap(
            &mut frame,
            Some(([Some(1.0), Some(1.0)], [false, false, true])),
        );
        assert_eq!(frame.movement(), [1.0, 1.0]);
        assert!(!frame.movement_is_resolved());
        assert!(frame.phase(Action::Sprint).pressed && frame.phase(Action::Sprint).held);
        let mut resolved = snapshot_with_carriers([0.0; 2], [0.0; 2], [0.0; 2]);
        MovementOverlay::default().apply(&mut resolved, Some(([0.0, 1.0], [false; 3])));
        overlay.remap(&mut resolved, None);
        assert!(resolved.movement_is_resolved());
        assert!(resolved.phase(Action::Sprint).released);
    }

    /// Replacing one axis keeps the other's full physical deflection and buttons, as if the
    /// player had supplied the merged vector.
    #[test]
    fn partial_vectors_keep_the_physical_axis() {
        let diagonal = std::f32::consts::FRAC_1_SQRT_2;
        let physical = || {
            let mut frame = snapshot_with_carriers([diagonal; 2], [1.0; 2], [0.0; 2]);
            frame.0.as_mut().unwrap().movement_buttons = crate::MovementButtons {
                forward: true,
                right: true,
                ..Default::default()
            };
            frame
        };
        let mut strafe = physical();
        MovementOverlay::default().remap(&mut strafe, Some(([Some(-1.0), None], [false; 3])));
        assert_eq!(strafe.raw_movement(), [-1.0, 1.0]);
        assert_eq!(strafe.analogue_movement(), [-1.0, 0.0]);
        assert_eq!(
            strafe.movement(),
            crate::clamp_movement_vector([-1.0, 1.0]),
            "the merged diagonal keeps unit length"
        );
        assert_eq!(
            strafe.snapshot().unwrap().movement_buttons,
            crate::MovementButtons {
                forward: true,
                left: true,
                ..Default::default()
            }
        );
        let mut centred = physical();
        MovementOverlay::default().remap(&mut centred, Some(([Some(0.0), None], [false; 3])));
        assert_eq!(
            centred.movement(),
            [0.0, 1.0],
            "clearing strafe restores full forward input"
        );
        let mut forward = physical();
        MovementOverlay::default().remap(&mut forward, Some(([None, Some(0.0)], [false; 3])));
        assert_eq!(forward.movement(), [1.0, 0.0]);
        let mut buttons = physical();
        MovementOverlay::default().remap(&mut buttons, Some(([None; 2], [true, false, false])));
        let mut expected = physical();
        MovementOverlay::default().hold(&mut expected, [true, false, false]);
        assert_eq!(buttons.snapshot(), expected.snapshot());
    }

    /// A D-pad diagonal keeps only its side on the untouched axis once the other is replaced.
    #[test]
    fn replaced_axes_split_dpad_diagonals() {
        let remapped = |axes| {
            let mut frame = snapshot_with_carriers([0.0; 2], [-1.0, 1.0], [0.0; 2]);
            frame.0.as_mut().unwrap().movement_buttons = crate::MovementButtons {
                forward_left: true,
                ..Default::default()
            };
            MovementOverlay::default().remap(&mut frame, Some((axes, [false; 3])));
            frame.snapshot().unwrap().movement_buttons
        };
        let buttons = crate::MovementButtons::default;
        for (axes, expected) in [
            (
                [None, None],
                crate::MovementButtons {
                    forward_left: true,
                    ..buttons()
                },
            ),
            (
                [Some(1.0), None],
                crate::MovementButtons {
                    forward: true,
                    right: true,
                    ..buttons()
                },
            ),
            (
                [None, Some(0.0)],
                crate::MovementButtons {
                    left: true,
                    ..buttons()
                },
            ),
            ([Some(0.0), Some(0.0)], buttons()),
        ] {
            assert_eq!(remapped(axes), expected, "{axes:?}");
        }
    }

    #[test]
    fn held_intents_add_to_physical_bindings_without_walking() {
        let mut overlay = MovementOverlay::default();
        let mut frame = snapshot_with_carriers([0.3, 0.0], [0.3, 0.0], [0.0; 2]);
        overlay.hold(&mut frame, [false, true, true]);
        assert_eq!(frame.movement(), [0.3, 0.0]);
        assert!(!frame.movement_is_resolved());
        for action in [Action::Sneak, Action::Sprint] {
            assert!(frame.phase(action).pressed && frame.phase(action).held);
        }
        assert_eq!(frame.phase(Action::Jump), ActionPhase::default());
        let sprinting = || {
            let mut frame = snapshot_with_carriers([0.0; 2], [0.0; 2], [0.0; 2]);
            frame.0.as_mut().unwrap().phases[Action::Sprint as usize].held = true;
            frame
        };
        let mut renewed = sprinting();
        overlay.hold(&mut renewed, [false, true, true]);
        assert!(renewed.phase(Action::Sneak).held && !renewed.phase(Action::Sneak).pressed);
        let mut released = sprinting();
        overlay.hold(&mut released, [false; 3]);
        assert!(released.phase(Action::Sneak).released);
        assert!(
            !released.phase(Action::Sprint).released && released.phase(Action::Sprint).held,
            "a physically held binding keeps the action held"
        );
        overlay.hold(&mut FinalizedInput::default(), [false, true, false]);
        let mut next = snapshot_with_carriers([0.0; 2], [0.0; 2], [0.0; 2]);
        overlay.hold(&mut next, [false; 3]);
        assert!(
            !next.phase(Action::Sneak).released,
            "a frame without input drops the hold"
        );
    }

    #[test]
    fn mod_walking_uses_one_button_edge_and_releases_to_physical_input() {
        let mut overlay = MovementOverlay::default();
        let mut frame = snapshot_with_carriers([0.0; 2], [0.0; 2], [0.0; 2]);
        frame.0.as_mut().unwrap().phases[Action::Attack as usize].held = true;
        let physical = frame.clone();
        overlay.apply(&mut frame, Some(([0.0, 1.0], [true, false, true])));
        assert_eq!(frame.movement(), [0.0, 1.0]);
        assert!(frame.phase(Action::Jump).pressed);
        assert!(frame.phase(Action::Attack).held);
        let mut second = physical.clone();
        overlay.apply(&mut second, Some(([0.0, 1.0], [true, false, true])));
        assert!(second.phase(Action::Jump).held);
        assert!(!second.phase(Action::Jump).pressed);
        let mut release = snapshot_with_carriers([0.5, 0.0], [0.5, 0.0], [0.5, 0.0]);
        overlay.apply(&mut release, None);
        assert_eq!(release.movement(), [0.5, 0.0]);
        assert!(release.phase(Action::Jump).released);
        assert!(release.phase(Action::Sprint).released);
        assert!(!release.phase(Action::Jump).held);
        let mut idle = physical;
        overlay.apply(&mut idle, None);
        assert!(!idle.phase(Action::Jump).released);
    }
}
