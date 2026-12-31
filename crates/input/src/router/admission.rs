//! Final desktop held state, shared by gameplay gates and raw admission observations.

use super::*;
use crate::{DesktopEvent, ModifierChord};

impl SemanticInputRouter {
    /// A click consumed by a menu can still deliver its release after cursor recapture.
    /// Preserve desktop taps, scroll and motion, and keep touch's stricter idle check.
    pub(super) fn desktop_idle(&self, frame: &DeviceFrame) -> bool {
        let ignore_mouse_up = self.input_mode == InputMode::GamePad
            && self
                .previous_frame
                .keyboard_mouse
                .as_ref()
                .is_none_or(|previous| previous.mouse_buttons.is_empty());
        frame.keyboard_mouse.as_ref().is_none_or(|keyboard| {
            keyboard.keys.is_empty()
                && keyboard.mouse_buttons.is_empty()
                && keyboard.mouse_motion == [0.0; 2]
                && keyboard.key_edges == Default::default()
                && keyboard.mouse_edges.pressed.is_empty()
                && (ignore_mouse_up || keyboard.mouse_edges.released.is_empty())
        }) && frame.desktop_events.as_ref().is_none_or(|events| {
            !events.overflowed()
                && events.events().iter().all(|event| {
                    ignore_mouse_up
                        && matches!(
                            event,
                            DesktopEvent::Button {
                                control: PhysicalControl::MouseButton(_),
                                pressed: false,
                                ..
                            }
                        )
                })
        })
    }

    /// Re-evaluates final holds after ordered releases can re-arm quarantined controls.
    /// Edge modifiers remain event-local; held modifiers come only from admitted held keys.
    pub(super) fn finalize_desktop_admission(
        &self,
        frame: &DeviceFrame,
        mode: InputMode,
        sample: &mut Sample,
    ) -> Vec<PhysicalControl> {
        if mode != InputMode::KeyboardMouse {
            return Vec::new();
        }
        if self.pending_release_barrier || frame.window_focus_lost {
            return Vec::new();
        }
        let filtered = self.admitted_desktop_frame(frame);
        if filtered.keyboard_mouse.is_none() {
            return Vec::new();
        }
        // The final holds must use the same keys and modifiers we report. In particular,
        // a released or consumed modifier cannot keep a chord held through its edge flags.
        let pressed = sample.pressed;
        let released = sample.released;
        *sample = self.desktop_holds(&filtered, true);
        sample.pressed = pressed;
        sample.released = released;
        if self.context != InputContext::Gameplay {
            return Vec::new();
        }
        let keyboard = filtered.keyboard_mouse.as_ref().expect("desktop sample");
        keyboard
            .keys
            .iter()
            .copied()
            .map(PhysicalControl::KeyboardUsage)
            .chain(
                keyboard
                    .mouse_buttons
                    .iter()
                    .copied()
                    .map(PhysicalControl::MouseButton),
            )
            .collect()
    }
    /// Filters desktop quarantine and derives modifiers from its current physical held keys.
    pub(super) fn admitted_desktop_frame<'a>(
        &self,
        frame: &'a DeviceFrame,
    ) -> Cow<'a, DeviceFrame> {
        let mut filtered = without_quarantined_controls(
            frame,
            &self.quarantined_controls,
            &[],
            &[],
            &self.settings,
        );
        let Some(keyboard) = filtered.keyboard_mouse.as_ref() else {
            return filtered;
        };
        let modifiers = ModifierChord {
            control: keyboard.keys.contains(&0xe0) || keyboard.keys.contains(&0xe4),
            shift: keyboard.keys.contains(&0xe1) || keyboard.keys.contains(&0xe5),
            alt: keyboard.keys.contains(&0xe2) || keyboard.keys.contains(&0xe6),
            super_key: keyboard.keys.contains(&0xe3) || keyboard.keys.contains(&0xe7),
        };
        if keyboard.modifiers != modifiers {
            filtered
                .to_mut()
                .keyboard_mouse
                .as_mut()
                .expect("desktop sample")
                .modifiers = modifiers;
        }
        filtered
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KeyboardMouseFrame;

    /// Unfiltered holds borrow the batch while a consumed modifier must leave the source intact.
    #[test]
    fn admission_borrows_unchanged_desktop_state() {
        let mut router = SemanticInputRouter::default();
        let frame = DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                keys: vec![0xe1, 0x1a],
                modifiers: ModifierChord {
                    shift: true,
                    ..Default::default()
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(matches!(
            router.admitted_desktop_frame(&frame),
            Cow::Borrowed(_)
        ));
        router.consume_control(PhysicalControl::KeyboardUsage(0xe1));
        let filtered = router.admitted_desktop_frame(&frame);
        let keyboard = filtered.keyboard_mouse.as_ref().unwrap();
        assert_eq!(keyboard.keys, [0x1a]);
        assert!(!keyboard.modifiers.shift);
        let original = frame.keyboard_mouse.as_ref().unwrap();
        assert_eq!(original.keys, [0xe1, 0x1a]);
        assert!(original.modifiers.shift);
    }
}
