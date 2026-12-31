//! Vendor-independent, renderer-independent semantic input primitives.

mod action;
pub mod action_filter;
mod axes;
mod binding;
mod button_events;
mod desktop;
mod device;
pub mod finalized;
pub mod identity;
mod keyboard_look;
mod ordered;
mod router;

pub use action::{
    Action, ActionPhase, ActionSnapshot, InputContext, InputMode, MovementButtons, PerspectiveMode,
    ReleaseReason,
};
pub use axes::{clamp_movement_vector, radial_deadzone};
pub use binding::{
    ActionBinding, AxisDirection, BindingError, ControlSettings, DEFAULT_GAMEPAD_DEADZONE,
    DEFAULT_KEYBOARD_SENSITIVITY, DEFAULT_LOOK_SENSITIVITY, InputChord, MAX_BINDINGS,
    ModifierChord, MouseAxis, PhysicalControl,
};
pub use desktop::{KEYBOARD_USAGES, KeyboardKey, ScrollUnit};
pub use device::{
    ButtonEdges, ControllerFrame, DeviceFrame, FrameError, KeyboardMouseFrame,
    MAX_CONTROLLER_BUTTONS, MAX_CONTROLLERS, MAX_DISCONNECTED_CONTROLLERS, MAX_KEYBOARD_KEYS,
    MAX_MOUSE_BUTTONS, MAX_TOUCH_CONTACTS, MAX_TOUCH_CONTROLS, TouchAxis, TouchContact,
    TouchControl, TouchControlKind, TouchControlLayout, TouchLayoutError,
};
pub use keyboard_look::KeyboardLook;
pub use ordered::{ActionButtons, ActionEvent, DesktopEvent, DesktopEvents, OrderedActions};
pub use router::{MAX_LOOK_DELTA_PER_FRAME, RouterError, SemanticInputRouter};

/// Stable default hit identifiers supplied by the app-owned touch layout.
pub mod touch {
    pub const JUMP: u16 = 1;
    pub const SNEAK: u16 = 2;
    pub const SPRINT: u16 = 3;
    pub const ATTACK: u16 = 4;
    pub const USE: u16 = 5;
    pub const PERSPECTIVE: u16 = 6;
    pub const MENU: u16 = 7;
    pub const BACK: u16 = 8;
    pub const HOTBAR_1: u16 = 9;
    pub const HOTBAR_2: u16 = 10;
    pub const HOTBAR_3: u16 = 11;
    pub const HOTBAR_4: u16 = 12;
    pub const HOTBAR_5: u16 = 13;
    pub const HOTBAR_6: u16 = 14;
    pub const HOTBAR_7: u16 = 15;
    pub const HOTBAR_8: u16 = 16;
    pub const HOTBAR_9: u16 = 17;
    pub const HOTBAR_PREVIOUS: u16 = 18;
    pub const HOTBAR_NEXT: u16 = 19;
    pub const UI_UP: u16 = 20;
    pub const UI_DOWN: u16 = 21;
    pub const UI_LEFT: u16 = 22;
    pub const UI_RIGHT: u16 = 23;
    pub const UI_ACCEPT: u16 = 24;
    pub const UI_CANCEL: u16 = 25;
    pub const UI_TAB_NEXT: u16 = 26;
    pub const UI_TAB_PREVIOUS: u16 = 27;
    pub const LOOK_UP: u16 = 28;
    pub const LOOK_DOWN: u16 = 29;
    pub const LOOK_LEFT: u16 = 30;
    pub const LOOK_RIGHT: u16 = 31;
    /// Drags anywhere outside another control; the contact delta drives all four look axes.
    pub const LOOK_SURFACE: u16 = 32;
    /// The movement stick; the contact delta is its movement, positive Y forward, and can exceed
    /// unit length.
    pub const JOYSTICK: u16 = 33;
    pub const INVENTORY: u16 = 34;
    pub const CHAT: u16 = 35;
    pub const EMOTE: u16 = 36;
    pub const UTILITIES: u16 = 37;
    pub const DEBUG_OVERLAY: u16 = 38;
    pub const PLAYER_LIST: u16 = 39;
    pub const DISMISS_UTILITIES: u16 = 40;
    /// The classic D-pad; the contact delta is the digital direction of the cell under the
    /// finger, positive Y forward.
    pub const DPAD: u16 = 41;
    /// A HUD area whose pack keeps fingers from steering or reaching the world. Its finger never
    /// enters the gameplay router's layout.
    pub const HUD_AREA: u16 = 42;
    /// A finger on a button that follows another finger; only its drag counts, as button look.
    pub const BUTTON_LOOK: u16 = 43;
    pub const COPY_PERFORMANCE_REPORT: u16 = 44;
    /// Dropdown buttons that act on release inside the same row.
    pub const UTILITY_CHOICES: [u16; 4] =
        [DEBUG_OVERLAY, PLAYER_LIST, EMOTE, COPY_PERFORMANCE_REPORT];
    /// Mod-registered buttons, one per presented slot. They complete as taps in the app and
    /// never enter the gameplay router's layout.
    pub const MOD_BUTTONS: std::ops::Range<u16> = 64..80;

    /// The presented slot of a mod button's hit id.
    pub fn mod_button_slot(hit_id: u16) -> Option<usize> {
        MOD_BUTTONS
            .contains(&hit_id)
            .then(|| usize::from(hit_id - MOD_BUTTONS.start))
    }

    /// The hit id of a presented mod button slot.
    pub fn mod_button(slot: usize) -> Option<u16> {
        u16::try_from(slot)
            .ok()
            .and_then(|slot| MOD_BUTTONS.start.checked_add(slot))
            .filter(|id| MOD_BUTTONS.contains(id))
    }

    /// Whether this HUD button changes the selected hotbar slot, which it does on release.
    pub fn selects_slot(hit_id: u16) -> bool {
        (HOTBAR_1..=HOTBAR_NEXT).contains(&hit_id)
    }

    /// Whether dragging this control's finger past a deadzone also pans the camera.
    ///
    /// Excludes `JOYSTICK` (movement stick), `LOOK_SURFACE` (dedicated look surface),
    /// directional look axes, screen-opening controls, utility choices, and mod buttons.
    pub const fn is_drag_look_button(hit_id: u16) -> bool {
        matches!(
            hit_id,
            JUMP | SNEAK | SPRINT | ATTACK | USE | PERSPECTIVE | HOTBAR_1
                ..=HOTBAR_NEXT | BUTTON_LOOK
        )
    }

    /// Whether samples from this control can carry look motion.
    pub const fn is_look_source(hit_id: u16) -> bool {
        hit_id == LOOK_SURFACE || is_drag_look_button(hit_id)
    }
}

mod touch_controls;
pub use touch_controls::{
    ACTION_BUTTON_DRAG_DEADZONE, TouchBounds, TouchControlRegion, TouchControlState,
    TouchSprintSteering,
};
mod touch_interact;
pub use touch_interact::{TouchControlMode, TouchGesture, TouchGestures};

pub mod cursor_focus;

/// Hotbar digit actions in slot order.
pub const HOTBAR_DIGIT_ACTIONS: &[Action] = &[
    Action::Hotbar1,
    Action::Hotbar2,
    Action::Hotbar3,
    Action::Hotbar4,
    Action::Hotbar5,
    Action::Hotbar6,
    Action::Hotbar7,
    Action::Hotbar8,
    Action::Hotbar9,
];
