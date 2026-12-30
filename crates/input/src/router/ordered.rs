//! Reuses the binding evaluator for each desktop transition, before projecting frame phases.

use super::*;
use crate::{
    ActionButtons, ActionEvent, DesktopEvent, DesktopEvents, KeyboardMouseFrame, OrderedActions,
};

impl SemanticInputRouter {
    /// An ordered batch supplies all desktop edges. Final holds come from the physical sample,
    /// including any controls rearmed during replay.
    pub(super) fn finalize_sample(
        &mut self,
        frame: &DeviceFrame,
        filtered: &DeviceFrame,
        mode: InputMode,
    ) -> (Sample, Option<OrderedActions>, Vec<PhysicalControl>) {
        let mut ordered = None;
        if mode == InputMode::KeyboardMouse
            && let Some(events) = &frame.desktop_events
        {
            let mut output = OrderedActions::default();
            output.set_neutral(frame.keyboard_mouse.as_ref().is_some_and(|keyboard| {
                keyboard.keys.is_empty() && keyboard.mouse_buttons.is_empty()
            }));
            if events.overflowed() {
                output.invalidate();
            } else if !self.pending_release_barrier
                && !self.pending_authority_release
                && self.pending_context == Some(self.context)
                && !frame.window_focus_lost
            {
                let Some(keyboard) = &frame.keyboard_mouse else {
                    return (self.sample(filtered, mode), None, Vec::new());
                };
                let mut sample = Sample::default();
                let replay = !events.events().is_empty();
                if replay {
                    self.replay_desktop(keyboard, events, &mut output, &mut sample);
                }
                let admitted = self.finalize_desktop_admission(frame, mode, &mut sample);
                if !replay {
                    // Motion alone needs no rewind or copy of the held keys. The initial
                    // buttons exclude mouse axes even when they share a digital action.
                    let active = if keyboard.mouse_motion == [0.0; 2] {
                        sample.active
                    } else {
                        self.desktop_holds(&self.admitted_desktop_frame(frame), false)
                            .active
                    };
                    output.set_initial_buttons(
                        ActionButtons::new(active).with_modifiers(events.initial_modifiers()),
                    );
                }
                return (sample, Some(output), admitted);
            }
            ordered = Some(output);
        }
        let mut sample = if self.pending_release_barrier {
            Sample::default()
        } else {
            self.sample(filtered, mode)
        };
        let admitted = self.finalize_desktop_admission(frame, mode, &mut sample);
        (sample, ordered, admitted)
    }

    /// Rewinds the held buttons and replays transitions in backend order.
    fn replay_desktop(
        &mut self,
        held: &KeyboardMouseFrame,
        events: &DesktopEvents,
        output: &mut OrderedActions,
        sample: &mut Sample,
    ) {
        let mode = InputMode::KeyboardMouse;
        // A press consumed in this batch takes effect at its own event, not before it.
        for press in events.consumed.iter().filter(|press| press.fresh) {
            let control = QuarantinedControl::desktop(press.control);
            self.quarantined_controls
                .retain(|entry| Some(*entry) != control);
        }
        let mut keyboard = KeyboardMouseFrame {
            keys: held.keys.clone(),
            mouse_buttons: held.mouse_buttons.clone(),
            modifiers: events.initial_modifiers(),
            ..Default::default()
        };
        for event in events.events().iter().rev() {
            if let DesktopEvent::Button {
                control, pressed, ..
            } = *event
            {
                set_button(&mut keyboard, control, !pressed);
            }
        }
        let mut state = DeviceFrame {
            keyboard_mouse: Some(keyboard),
            ..Default::default()
        };
        let mut held_modifiers = events.initial_modifiers();
        let mut active = self
            .desktop_holds(&self.admitted_desktop_frame(&state), false)
            .active;
        output.set_initial_buttons(ActionButtons::new(active).with_modifiers(held_modifiers));
        for (index, event) in events.events().iter().enumerate() {
            let previous = match *event {
                DesktopEvent::Scroll { next } => {
                    if self.context == InputContext::Gameplay {
                        output.push(ActionEvent {
                            action: if next {
                                Action::HotbarNext
                            } else {
                                Action::HotbarPrevious
                            },
                            pressed: true,
                            buttons: ActionButtons::new(active).with_modifiers(held_modifiers),
                        });
                    }
                    continue;
                }
                DesktopEvent::Button {
                    control,
                    pressed,
                    modifiers,
                } => {
                    let previous = state.clone();
                    let keyboard = state
                        .keyboard_mouse
                        .as_mut()
                        .expect("desktop sample exists");
                    keyboard.key_edges = Default::default();
                    keyboard.mouse_edges = Default::default();
                    set_button(keyboard, control, pressed);
                    keyboard.modifiers = modifiers;
                    held_modifiers = modifiers;
                    let quarantined =
                        QuarantinedControl::desktop(control).expect("validated desktop button");
                    if events.consumed.iter().any(|press| press.event == index) {
                        push_quarantine(&mut self.quarantined_controls, quarantined);
                    }
                    // A quarantined button stays absent from the admitted holds through release.
                    if self.quarantined_controls.contains(&quarantined) {
                        if !pressed {
                            self.quarantined_controls
                                .retain(|entry| *entry != quarantined);
                        }
                        continue;
                    }
                    match control {
                        PhysicalControl::KeyboardUsage(code) => {
                            if pressed {
                                &mut keyboard.key_edges.pressed
                            } else {
                                &mut keyboard.key_edges.released
                            }
                            .push(code);
                        }
                        PhysicalControl::MouseButton(code) => {
                            if pressed {
                                &mut keyboard.mouse_edges.pressed
                            } else {
                                &mut keyboard.mouse_edges.released
                            }
                            .push(code);
                        }
                        _ => unreachable!("validated desktop button"),
                    }
                    previous
                }
            };
            let filtered = self.admitted_desktop_frame(&state);
            let resolved = self.sample_against(&filtered, mode, &previous);
            for action in Action::ALL {
                let index = action as usize;
                let released =
                    resolved.released[index] || (active[index] && !resolved.active[index]);
                for pressed in [true, false] {
                    if if pressed {
                        resolved.pressed[index]
                    } else {
                        released
                    } {
                        output.push(ActionEvent {
                            action,
                            pressed,
                            buttons: ActionButtons::new(resolved.active)
                                .with_modifiers(held_modifiers),
                        });
                        if pressed {
                            sample.pressed[index] = true;
                        } else {
                            sample.released[index] = true;
                        }
                    }
                }
            }
            active = resolved.active;
        }
    }
}

/// Changes one validated held button without disturbing other controls.
fn set_button(sample: &mut KeyboardMouseFrame, control: PhysicalControl, pressed: bool) {
    match control {
        PhysicalControl::KeyboardUsage(code) => set_held(&mut sample.keys, code, pressed),
        PhysicalControl::MouseButton(code) => set_held(&mut sample.mouse_buttons, code, pressed),
        _ => unreachable!("validated desktop button"),
    }
}

/// Retains a unique held set while allowing an arbitrary ordered transition stream.
fn set_held<T: Copy + PartialEq>(values: &mut Vec<T>, value: T, pressed: bool) {
    values.retain(|candidate| *candidate != value);
    if pressed {
        values.push(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ActionPhase, ModifierChord};

    /// Counts full binding evaluations during finalization of a captured desktop frame.
    fn resolve(
        router: &mut SemanticInputRouter,
        keyboard: KeyboardMouseFrame,
        events: DesktopEvents,
        passes: usize,
    ) -> ActionSnapshot {
        router
            .route(DeviceFrame {
                keyboard_mouse: Some(keyboard),
                desktop_events: Some(events),
                ..Default::default()
            })
            .unwrap();
        BINDING_PASSES.set(0);
        let snapshot = router.finalize().unwrap();
        assert_eq!(BINDING_PASSES.get(), passes);
        snapshot
    }

    /// A held key or a consumed edge cannot manufacture a press in an empty ordered batch.
    #[test]
    fn quiet_frames_sample_holds_once_and_still_advance() {
        let mut router = SemanticInputRouter::default();
        let mut keyboard = KeyboardMouseFrame {
            activity_sequence: 1,
            keys: vec![0x1a],
            mouse_buttons: vec![1],
            ..Default::default()
        };
        keyboard.key_edges.pressed.push(0x2c);
        for sequence in 1..=2 {
            let snapshot = resolve(&mut router, keyboard.clone(), DesktopEvents::default(), 1);
            assert_eq!(snapshot.frame_sequence.get(), sequence);
            assert_eq!(snapshot.movement, [0.0, 1.0]);
            assert_eq!(
                snapshot.admitted_desktop,
                [
                    PhysicalControl::KeyboardUsage(0x1a),
                    PhysicalControl::MouseButton(1)
                ]
            );
            let ordered = snapshot.ordered.unwrap();
            assert!(!ordered.neutral());
            assert!(ordered.events().is_empty());
            for action in [Action::MoveForward, Action::Attack] {
                assert!(ordered.buttons_at(0).held(action));
                assert_eq!(
                    snapshot.phases[action as usize],
                    ActionPhase {
                        held: true,
                        ..Default::default()
                    }
                );
            }
            assert_eq!(
                snapshot.phases[Action::Jump as usize],
                ActionPhase::default()
            );
            keyboard.key_edges = Default::default();
        }
        let released = resolve(
            &mut router,
            KeyboardMouseFrame {
                activity_sequence: 2,
                ..Default::default()
            },
            DesktopEvents::default(),
            1,
        );
        assert!(released.ordered.unwrap().neutral());
        assert!(released.phases[Action::Attack as usize].released);
        assert_eq!(released.movement, [0.0; 2]);
    }

    /// Motion drives this frame's look while the pre-event buttons exclude mouse axes.
    #[test]
    fn motion_separates_initial_buttons_from_final_holds() {
        let snapshot = resolve(
            &mut SemanticInputRouter::default(),
            KeyboardMouseFrame {
                activity_sequence: 1,
                mouse_motion: [4.0, -2.0],
                mouse_buttons: vec![1],
                ..Default::default()
            },
            DesktopEvents::default(),
            2,
        );
        let buttons = snapshot.ordered.unwrap().buttons_at(0);
        assert!(buttons.held(Action::Attack));
        assert!(!buttons.held(Action::LookRight));
        assert!(snapshot.phases[Action::LookRight as usize].held);
        assert_eq!(snapshot.look_delta, [4.0, -2.0]);
    }

    #[test]
    fn consuming_a_control_and_its_final_press_suppresses_both_clicks_in_either_order() {
        let button = PhysicalControl::MouseButton(1);
        for whole_first in [false, true] {
            let mut router = SemanticInputRouter::default();
            let mut events = DesktopEvents::default();
            for pressed in [true, false, true] {
                events.push(DesktopEvent::Button {
                    control: button,
                    pressed,
                    modifiers: ModifierChord::default(),
                });
            }
            router
                .route(DeviceFrame {
                    keyboard_mouse: Some(KeyboardMouseFrame {
                        activity_sequence: 1,
                        mouse_buttons: vec![1],
                        ..Default::default()
                    }),
                    desktop_events: Some(events),
                    ..Default::default()
                })
                .unwrap();
            if whole_first {
                router.consume_control(button);
                router.consume_press(button, 0);
            } else {
                router.consume_press(button, 0);
                router.consume_control(button);
            }
            let result = router.finalize().unwrap();
            assert!(!result.admitted_desktop.contains(&button));
            assert!(
                result
                    .ordered
                    .unwrap()
                    .events()
                    .iter()
                    .all(|event| event.action != Action::Attack)
            );
        }
    }

    /// Scroll observes the last admitted buttons, even across a consumed modifier release.
    #[test]
    fn replay_samples_only_admitted_button_transitions_between_endpoints() {
        let mut router = SemanticInputRouter::default();
        let shift = PhysicalControl::KeyboardUsage(0xe1);
        let attack = PhysicalControl::MouseButton(1);
        let shifted = ModifierChord {
            shift: true,
            ..Default::default()
        };
        let plain = ModifierChord::default();
        router.consume_control(shift);
        let mut events = DesktopEvents::default();
        events.set_initial_modifiers(shifted);
        let edge = |control, pressed, modifiers| DesktopEvent::Button {
            control,
            pressed,
            modifiers,
        };
        events.push(edge(attack, true, shifted));
        events.push(DesktopEvent::Scroll { next: true });
        events.push(edge(shift, false, plain));
        events.push(DesktopEvent::Scroll { next: false });
        events.push(edge(attack, false, plain));
        events.push(edge(shift, true, shifted));
        let snapshot = resolve(
            &mut router,
            KeyboardMouseFrame {
                activity_sequence: 1,
                keys: vec![0xe1],
                modifiers: shifted,
                ..Default::default()
            },
            events,
            5,
        );
        let ordered = snapshot.ordered.unwrap();
        assert_eq!(
            ordered
                .events()
                .iter()
                .map(|event| (event.action, event.pressed))
                .collect::<Vec<_>>(),
            [
                (Action::Attack, true),
                (Action::HotbarNext, true),
                (Action::HotbarPrevious, true),
                (Action::Attack, false),
                (Action::Sneak, true),
            ]
        );
        assert_eq!(ordered.buttons_at(0).modifiers(), shifted);
        for (index, modifiers) in [(2, shifted), (3, plain)] {
            let buttons = ordered.buttons_at(index);
            assert_eq!(buttons.modifiers(), modifiers);
            assert!(buttons.held(Action::Attack));
            assert!(!buttons.held(Action::Sneak));
        }
        assert!(ordered.buttons_at(5).held(Action::Sneak));
        assert_eq!(snapshot.admitted_desktop, [shift]);
        assert!(snapshot.phases[Action::Attack as usize].released);
    }
}
