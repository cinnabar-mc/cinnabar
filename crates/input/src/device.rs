pub const MAX_CONTROLLERS: usize = 4;
pub const MAX_TOUCH_CONTACTS: usize = 16;
pub const MAX_KEYBOARD_KEYS: usize = 0xe7 - 0x04 + 1;
pub const MAX_MOUSE_BUTTONS: usize = 8;
pub const MAX_CONTROLLER_BUTTONS: usize = 32;
pub const MAX_DISCONNECTED_CONTROLLERS: usize = MAX_CONTROLLERS;
pub const MAX_TOUCH_CONTROLS: usize = 64;

use crate::ModifierChord;

/// Button events since the previous frame, including a complete tap within one frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ButtonEdges<T> {
    pub pressed: Vec<T>,
    pub released: Vec<T>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyboardMouseFrame {
    /// Last change stamp from one translator-wide monotonically increasing counter.
    pub activity_sequence: u64,
    pub keys: Vec<u16>,
    pub mouse_buttons: Vec<u8>,
    pub key_edges: ButtonEdges<u16>,
    pub mouse_edges: ButtonEdges<u8>,
    pub mouse_motion: [f32; 2],
    pub modifiers: ModifierChord,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ControllerFrame {
    pub device_id: u32,
    /// Last change stamp from the same global counter used by every device mode.
    pub activity_sequence: u64,
    /// Left X/Y, right X/Y, trigger axes, then two reserved portable axes.
    pub axes: [f32; 8],
    pub buttons: Vec<u8>,
    pub button_edges: ButtonEdges<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TouchContact {
    pub contact_id: u64,
    /// Last change stamp from the same global counter used by every device mode.
    pub activity_sequence: u64,
    pub position: [f32; 2],
    pub delta: [f32; 2],
    pub hit_id: Option<u16>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TouchControlLayout {
    controls: Box<[TouchControl]>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TouchControl {
    pub hit_id: u16,
    pub kind: TouchControlKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TouchControlKind {
    Button,
    LookAxis(TouchAxis),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TouchAxis {
    XPositive,
    XNegative,
    YPositive,
    YNegative,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TouchLayoutError {
    TooManyControls { actual: usize, maximum: usize },
    ZeroControlId,
    DuplicateControlId(u16),
}

impl TouchControlLayout {
    pub fn new(controls: Vec<TouchControl>) -> Result<Self, TouchLayoutError> {
        if controls.len() > MAX_TOUCH_CONTROLS {
            return Err(TouchLayoutError::TooManyControls {
                actual: controls.len(),
                maximum: MAX_TOUCH_CONTROLS,
            });
        }
        if controls.iter().any(|control| control.hit_id == 0) {
            return Err(TouchLayoutError::ZeroControlId);
        }
        if let Some(control) = controls.iter().enumerate().find_map(|(index, control)| {
            controls[..index]
                .iter()
                .any(|candidate| candidate.hit_id == control.hit_id)
                .then_some(*control)
        }) {
            return Err(TouchLayoutError::DuplicateControlId(control.hit_id));
        }
        Ok(Self {
            controls: controls.into_boxed_slice(),
        })
    }

    pub fn controls(&self) -> &[TouchControl] {
        &self.controls
    }

    pub fn contains(&self, hit_id: u16) -> bool {
        self.control(hit_id).is_some()
    }

    pub fn control(&self, hit_id: u16) -> Option<TouchControl> {
        self.controls
            .iter()
            .copied()
            .find(|control| control.hit_id == hit_id)
    }
}

impl Default for TouchControlLayout {
    fn default() -> Self {
        let mut controls: Vec<_> = (1..=27)
            .map(|hit_id| TouchControl {
                hit_id,
                kind: TouchControlKind::Button,
            })
            .collect();
        controls.extend([
            TouchControl {
                hit_id: crate::touch::LOOK_UP,
                kind: TouchControlKind::LookAxis(TouchAxis::YNegative),
            },
            TouchControl {
                hit_id: crate::touch::LOOK_DOWN,
                kind: TouchControlKind::LookAxis(TouchAxis::YPositive),
            },
            TouchControl {
                hit_id: crate::touch::LOOK_LEFT,
                kind: TouchControlKind::LookAxis(TouchAxis::XNegative),
            },
            TouchControl {
                hit_id: crate::touch::LOOK_RIGHT,
                kind: TouchControlKind::LookAxis(TouchAxis::XPositive),
            },
        ]);
        controls.extend(
            [
                crate::touch::LOOK_SURFACE,
                crate::touch::JOYSTICK,
                crate::touch::DPAD,
                crate::touch::INVENTORY,
                crate::touch::CHAT,
                crate::touch::EMOTE,
                crate::touch::UTILITIES,
                crate::touch::DEBUG_OVERLAY,
                crate::touch::PLAYER_LIST,
                crate::touch::DISMISS_UTILITIES,
                crate::touch::BUTTON_LOOK,
            ]
            .map(|hit_id| TouchControl {
                hit_id,
                kind: TouchControlKind::Button,
            }),
        );
        Self::new(controls).expect("built-in touch controls are valid")
    }
}

/// One bounded physical sample.
///
/// Every `activity_sequence` comes from a single translator-wide monotonic
/// change counter and retains its last value while that source is unchanged.
/// A new or changed source must advance strictly past the global watermark;
/// an unchanged source may retain an older stamp.
/// Without a detected mode, equal stamps retain the current mode or fall back
/// in `KeyboardMouse`, `GamePad`, then `Touch` order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceFrame {
    /// Set when the platform already selected a device before hit-testing this frame.
    pub detected_mode: Option<crate::InputMode>,
    /// Present when a backend supplies ordered desktop events; held state stays in the sample.
    pub desktop_events: Option<crate::DesktopEvents>,
    pub keyboard_mouse: Option<KeyboardMouseFrame>,
    pub controllers: Vec<ControllerFrame>,
    pub touches: Vec<TouchContact>,
    /// Touch controls a finger newly pressed since the previous frame, each at most once. A
    /// press counts even when the control never read as released between frames, as when the
    /// previous finger's lift still routes or it lifted and landed again within a frame.
    pub touch_presses: Vec<u16>,
    pub disconnected_controllers: Vec<u32>,
    pub window_focus_lost: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameError {
    TooManyControllers {
        actual: usize,
        maximum: usize,
    },
    TooManyTouches {
        actual: usize,
        maximum: usize,
    },
    TooManyKeyboardKeys {
        actual: usize,
        maximum: usize,
    },
    TooManyMouseButtons {
        actual: usize,
        maximum: usize,
    },
    TooManyControllerButtons {
        device_id: u32,
        actual: usize,
        maximum: usize,
    },
    TooManyDisconnectedControllers {
        actual: usize,
        maximum: usize,
    },
    DuplicateDeviceId(u32),
    DuplicateTouchContact(u64),
    TooManyTouchPresses {
        actual: usize,
        maximum: usize,
    },
    DuplicateTouchPress(u16),
    DuplicateKeyboardUsage(u16),
    DuplicateMouseButton(u8),
    DuplicateControllerButton {
        device_id: u32,
        button: u8,
    },
    NonFiniteAxis,
    TouchCoordinateOutOfRange,
    UnknownPhysicalCode,
    UnknownTouchControl(u16),
}

impl DeviceFrame {
    pub(crate) fn validate(&self, touch_layout: &TouchControlLayout) -> Result<(), FrameError> {
        if let Some(events) = &self.desktop_events {
            for event in events.events() {
                if let crate::DesktopEvent::Button { control, .. } = event
                    && !matches!(
                        control,
                        crate::PhysicalControl::KeyboardUsage(0x04..=0xe7)
                            | crate::PhysicalControl::MouseButton(1..=8)
                    )
                {
                    return Err(FrameError::UnknownPhysicalCode);
                }
            }
        }
        if self.controllers.len() > MAX_CONTROLLERS {
            return Err(FrameError::TooManyControllers {
                actual: self.controllers.len(),
                maximum: MAX_CONTROLLERS,
            });
        }
        if self.touches.len() > MAX_TOUCH_CONTACTS {
            return Err(FrameError::TooManyTouches {
                actual: self.touches.len(),
                maximum: MAX_TOUCH_CONTACTS,
            });
        }
        if let Some(keyboard) = &self.keyboard_mouse {
            for keys in [
                &keyboard.keys,
                &keyboard.key_edges.pressed,
                &keyboard.key_edges.released,
            ] {
                if keys.len() > MAX_KEYBOARD_KEYS {
                    return Err(FrameError::TooManyKeyboardKeys {
                        actual: keys.len(),
                        maximum: MAX_KEYBOARD_KEYS,
                    });
                }
                if keys.iter().any(|code| !(0x04..=0xe7).contains(code)) {
                    return Err(FrameError::UnknownPhysicalCode);
                }
                if let Some(code) = first_duplicate(keys) {
                    return Err(FrameError::DuplicateKeyboardUsage(code));
                }
            }
            for buttons in [
                &keyboard.mouse_buttons,
                &keyboard.mouse_edges.pressed,
                &keyboard.mouse_edges.released,
            ] {
                if buttons.len() > MAX_MOUSE_BUTTONS {
                    return Err(FrameError::TooManyMouseButtons {
                        actual: buttons.len(),
                        maximum: MAX_MOUSE_BUTTONS,
                    });
                }
                if buttons.iter().any(|button| !(1..=8).contains(button)) {
                    return Err(FrameError::UnknownPhysicalCode);
                }
                if let Some(button) = first_duplicate(buttons) {
                    return Err(FrameError::DuplicateMouseButton(button));
                }
            }
            if keyboard.mouse_motion.iter().any(|axis| !axis.is_finite()) {
                return Err(FrameError::NonFiniteAxis);
            }
        }
        for (index, controller) in self.controllers.iter().enumerate() {
            if self.controllers[..index]
                .iter()
                .any(|other| other.device_id == controller.device_id)
            {
                return Err(FrameError::DuplicateDeviceId(controller.device_id));
            }
            if controller.axes.iter().any(|axis| !axis.is_finite()) {
                return Err(FrameError::NonFiniteAxis);
            }
            for buttons in [
                &controller.buttons,
                &controller.button_edges.pressed,
                &controller.button_edges.released,
            ] {
                if buttons.len() > MAX_CONTROLLER_BUTTONS {
                    return Err(FrameError::TooManyControllerButtons {
                        device_id: controller.device_id,
                        actual: buttons.len(),
                        maximum: MAX_CONTROLLER_BUTTONS,
                    });
                }
                if buttons.iter().any(|button| *button > 31) {
                    return Err(FrameError::UnknownPhysicalCode);
                }
                if let Some(button) = first_duplicate(buttons) {
                    return Err(FrameError::DuplicateControllerButton {
                        device_id: controller.device_id,
                        button,
                    });
                }
            }
        }
        for (index, contact) in self.touches.iter().enumerate() {
            if self.touches[..index]
                .iter()
                .any(|other| other.contact_id == contact.contact_id)
            {
                return Err(FrameError::DuplicateTouchContact(contact.contact_id));
            }
            if contact
                .position
                .iter()
                .chain(contact.delta.iter())
                .any(|axis| !axis.is_finite())
            {
                return Err(FrameError::NonFiniteAxis);
            }
            if contact
                .position
                .iter()
                .any(|axis| !(0.0..=1.0).contains(axis))
            {
                return Err(FrameError::TouchCoordinateOutOfRange);
            }
            if let Some(hit_id) = contact.hit_id
                && !touch_layout.contains(hit_id)
            {
                return Err(FrameError::UnknownTouchControl(hit_id));
            }
        }
        if self.touch_presses.len() > MAX_TOUCH_CONTROLS {
            return Err(FrameError::TooManyTouchPresses {
                actual: self.touch_presses.len(),
                maximum: MAX_TOUCH_CONTROLS,
            });
        }
        if let Some(hit_id) = self
            .touch_presses
            .iter()
            .find(|hit_id| !touch_layout.contains(**hit_id))
        {
            return Err(FrameError::UnknownTouchControl(*hit_id));
        }
        if let Some(hit_id) = first_duplicate(&self.touch_presses) {
            return Err(FrameError::DuplicateTouchPress(hit_id));
        }
        if self.disconnected_controllers.len() > MAX_DISCONNECTED_CONTROLLERS {
            return Err(FrameError::TooManyDisconnectedControllers {
                actual: self.disconnected_controllers.len(),
                maximum: MAX_DISCONNECTED_CONTROLLERS,
            });
        }
        for (index, device_id) in self.disconnected_controllers.iter().enumerate() {
            if self.disconnected_controllers[..index].contains(device_id)
                || self
                    .controllers
                    .iter()
                    .any(|controller| controller.device_id == *device_id)
            {
                return Err(FrameError::DuplicateDeviceId(*device_id));
            }
        }
        Ok(())
    }
}

fn first_duplicate<T: Copy + PartialEq>(values: &[T]) -> Option<T> {
    values
        .iter()
        .enumerate()
        .find_map(|(index, value)| values[..index].contains(value).then_some(*value))
}
