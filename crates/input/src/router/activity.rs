//! What counts as new input when several devices compete for gameplay.

use super::*;
use crate::DesktopEvent;

impl SemanticInputRouter {
    /// Reports whether the merged, deadzone-adjusted controller state has new input. Letting go
    /// of a button, easing off a trigger and centering a stick are not, so none of them takes
    /// over from another device.
    pub fn controller_activity_changed<'a, 'b>(
        &self,
        previous: impl IntoIterator<Item = &'a ControllerFrame>,
        current: impl IntoIterator<Item = &'b ControllerFrame>,
    ) -> bool {
        let previous = evaluate_controller_state(previous, &self.settings);
        let current = evaluate_controller_state(current, &self.settings);
        current.buttons & !previous.buttons != 0
            || (0..CONTROLLER_AXES).any(|axis| {
                let (now, before) = (current.axes[axis], previous.axes[axis]);
                match axis {
                    0..=3 => now != before && current.axis_family_is_active(axis),
                    _ => now.abs() > before.abs(),
                }
            })
    }

    /// Whether a held stick keeps gameplay because the desktop has no new input. A stick held
    /// while a screen closes always does: the screen owned everything the desktop did before.
    pub(super) fn held_stick_owns_gameplay(&self, frame: &DeviceFrame) -> bool {
        let state = evaluate_controller_state(frame.controllers.iter(), &self.settings);
        self.context == InputContext::Gameplay
            && (state.axis_family_is_active(0) || state.axis_family_is_active(2))
            && (self.pending_stick_resume
                || (self.input_mode == InputMode::GamePad && self.desktop_idle(frame)))
    }

    /// Whether a frame without quarantined controls holds, presses and moves nothing on the
    /// desktop. Releases are not input: they end a press that a screen or gameplay already used.
    fn desktop_idle(&self, frame: &DeviceFrame) -> bool {
        // The event stream can hold a press that the sample misses, or one that follows the
        // release of a quarantined control.
        let pressed = frame.desktop_events.as_ref().is_some_and(|events| {
            let mut released = Vec::new();
            events.events().iter().any(|event| match *event {
                DesktopEvent::Button {
                    control,
                    pressed: true,
                    ..
                } => {
                    released.contains(&control)
                        || QuarantinedControl::desktop(control)
                            .is_some_and(|held| !self.quarantined_controls.contains(&held))
                }
                DesktopEvent::Button { control, .. } => {
                    released.push(control);
                    false
                }
                DesktopEvent::Scroll { .. } => false,
            })
        });
        !pressed
            && frame.keyboard_mouse.as_ref().is_none_or(|keyboard| {
                keyboard.keys.is_empty()
                    && keyboard.mouse_buttons.is_empty()
                    && keyboard.mouse_motion == [0.0; 2]
                    && keyboard.key_edges.pressed.is_empty()
                    && keyboard.mouse_edges.pressed.is_empty()
            })
    }
}
