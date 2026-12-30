//! Index physical controls once per binding replacement. Ordered edges still use full replay.

use super::*;

const _: () = assert!(crate::MAX_BINDINGS <= u128::BITS as usize);

/// Binding indices for each validated keyboard usage, mouse button and mouse motion.
#[derive(Debug, Default)]
pub(super) struct DesktopBindings {
    keys: Vec<u128>,
    buttons: Vec<u128>,
    motion: u128,
}

impl DesktopBindings {
    /// Groups bindings without resolving context or modifier precedence ahead of the event.
    pub(super) fn new(settings: &ControlSettings) -> Self {
        let mut index = Self::default();
        for (i, binding) in settings.bindings().iter().enumerate() {
            let bit = 1_u128 << i;
            let (table, code) = match binding.chord.control {
                PhysicalControl::KeyboardUsage(code) => (&mut index.keys, usize::from(code)),
                PhysicalControl::MouseButton(code) => (&mut index.buttons, usize::from(code)),
                PhysicalControl::MouseAxis(_) => {
                    index.motion |= bit;
                    continue;
                }
                _ => continue,
            };
            if code >= table.len() {
                table.resize(code + 1, 0);
            }
            table[code] |= bit;
        }
        index
    }

    /// Returns the bindings held even before this frame's mouse motion.
    fn buttons(&self, keyboard: &crate::KeyboardMouseFrame) -> u128 {
        let mut bits = 0;
        for &key in &keyboard.keys {
            bits |= self.keys.get(usize::from(key)).copied().unwrap_or_default();
        }
        for &button in &keyboard.mouse_buttons {
            bits |= self
                .buttons
                .get(usize::from(button))
                .copied()
                .unwrap_or_default();
        }
        bits
    }
}

impl SemanticInputRouter {
    /// Resolves admitted desktop holds in binding order, leaving presses and releases to replay.
    pub(super) fn desktop_holds(&self, frame: &DeviceFrame, include_motion: bool) -> Sample {
        let mut bits = frame.keyboard_mouse.as_ref().map_or(0, |keyboard| {
            let mut bits = self.desktop.buttons(keyboard);
            if include_motion && keyboard.mouse_motion != [0.0; 2] {
                bits |= self.desktop.motion;
            }
            bits
        });
        let indices = std::iter::from_fn(move || {
            if bits == 0 {
                return None;
            }
            let index = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            Some(index)
        });
        self.sample_bindings(frame, InputMode::KeyboardMouse, None, indices)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ActionBinding, KeyboardMouseFrame, ModifierChord};

    /// The full evaluator remains the reference for every value consumed from a held sample.
    fn compare(router: &SemanticInputRouter, keyboard: KeyboardMouseFrame) {
        let frame = DeviceFrame {
            keyboard_mouse: Some(keyboard),
            ..Default::default()
        };
        let admitted = router.admitted_desktop_frame(&frame);
        let expected = router.sample(&admitted, InputMode::KeyboardMouse);
        let actual = router.desktop_holds(&admitted, true);
        assert_eq!(actual.active, expected.active);
        assert_eq!(actual.movement, expected.movement);
        assert_eq!(actual.raw, expected.raw);
        assert_eq!(actual.analogue, expected.analogue);
        assert_eq!(actual.movement_buttons, expected.movement_buttons);
        assert_eq!(
            actual.look_delta.map(f32::to_bits),
            expected.look_delta.map(f32::to_bits)
        );
    }

    #[test]
    fn desktop_holds_match_full_sampling_across_controls_and_quarantine() {
        let mut router = SemanticInputRouter::default();
        for context in [InputContext::Gameplay, InputContext::UiFocused] {
            router.set_context(context);
            for code in 0x04..=0xe7 {
                compare(
                    &router,
                    KeyboardMouseFrame {
                        keys: vec![code],
                        mouse_buttons: vec![1, 2, 8],
                        mouse_motion: [3.75, -0.25],
                        ..Default::default()
                    },
                );
            }
        }
        router.set_context(InputContext::Gameplay);
        router.consume_control(PhysicalControl::MouseButton(1));
        compare(
            &router,
            KeyboardMouseFrame {
                mouse_buttons: vec![1],
                ..Default::default()
            },
        );
        compare(&router, KeyboardMouseFrame::default());
    }

    #[test]
    fn replacement_reindexes_the_last_binding_and_shift_precedence() {
        let mut router = SemanticInputRouter::default();
        let keyboard = KeyboardMouseFrame {
            keys: vec![0xe1, 0x1a],
            ..Default::default()
        };
        compare(&router, keyboard.clone());
        let mut bindings = vec![
            ActionBinding {
                action: Action::MoveForward,
                context: InputContext::Gameplay,
                chord: InputChord {
                    control: PhysicalControl::KeyboardUsage(0x1a),
                    modifiers: ModifierChord::default()
                },
            };
            crate::MAX_BINDINGS
        ];
        let last = bindings.last_mut().unwrap();
        last.action = Action::Jump;
        last.chord.modifiers.shift = true;
        let settings =
            ControlSettings::new(bindings, 0.5, 0.5, 1.0, true, false, 0.1, 0.1).unwrap();
        router.replace_bindings(settings).unwrap();
        compare(&router, keyboard.clone());
        router.consume_control(PhysicalControl::KeyboardUsage(0xe1));
        compare(&router, keyboard);
    }
}
