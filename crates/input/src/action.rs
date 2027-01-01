use crate::identity::{InputAuthorityGeneration, InputSequence};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(u8)]
pub enum Action {
    MoveForward,
    MoveBackward,
    MoveLeft,
    MoveRight,
    LookUp,
    LookDown,
    LookLeft,
    LookRight,
    Jump,
    Sneak,
    Sprint,
    Attack,
    Use,
    CyclePerspective,
    Menu,
    Back,
    Hotbar1,
    Hotbar2,
    Hotbar3,
    Hotbar4,
    Hotbar5,
    Hotbar6,
    Hotbar7,
    Hotbar8,
    Hotbar9,
    HotbarPrevious,
    HotbarNext,
    UiUp,
    UiDown,
    UiLeft,
    UiRight,
    UiAccept,
    UiCancel,
    UiTabNext,
    UiTabPrevious,
    PlayerList,
    Freelook,
    /// Vanilla's "Open Notification": opens what the showing toast offers.
    InteractWithToast,
    PickItem,
    FlyUpSlow,
    FlyDownSlow,
    LookUpSlight,
    LookDownSlight,
    LookUpRight,
    LookUpStep,
    LookUpLeft,
    LookRightStep,
    LookCenter,
    LookLeftStep,
    LookDownRight,
    LookDownStep,
    LookDownLeft,
    LookUpSmooth,
    LookDownSmooth,
    LookLeftSmooth,
    LookRightSmooth,
}

impl Action {
    /// Stable action name for physical binding observations.
    pub const fn binding_name(self) -> &'static str {
        match self {
            Self::MoveForward => "move-forward",
            Self::MoveBackward => "move-backward",
            Self::MoveLeft => "move-left",
            Self::MoveRight => "move-right",
            Self::LookUp => "look-up",
            Self::LookDown => "look-down",
            Self::LookLeft => "look-left",
            Self::LookRight => "look-right",
            Self::Jump => "jump",
            Self::Sneak => "sneak",
            Self::Sprint => "sprint",
            Self::Attack => "attack",
            Self::Use => "use",
            Self::CyclePerspective => "cycle-perspective",
            Self::Menu => "menu",
            Self::Back => "back",
            Self::Hotbar1 => "hotbar-1",
            Self::Hotbar2 => "hotbar-2",
            Self::Hotbar3 => "hotbar-3",
            Self::Hotbar4 => "hotbar-4",
            Self::Hotbar5 => "hotbar-5",
            Self::Hotbar6 => "hotbar-6",
            Self::Hotbar7 => "hotbar-7",
            Self::Hotbar8 => "hotbar-8",
            Self::Hotbar9 => "hotbar-9",
            Self::HotbarPrevious => "hotbar-previous",
            Self::HotbarNext => "hotbar-next",
            Self::UiUp => "ui-up",
            Self::UiDown => "ui-down",
            Self::UiLeft => "ui-left",
            Self::UiRight => "ui-right",
            Self::UiAccept => "ui-accept",
            Self::UiCancel => "ui-cancel",
            Self::UiTabNext => "ui-tab-next",
            Self::UiTabPrevious => "ui-tab-previous",
            Self::PlayerList => "player-list",
            Self::Freelook => "freelook",
            Self::InteractWithToast => "interact-with-toast",
            Self::PickItem => "pick-item",
            Self::FlyUpSlow => "fly-up-slow",
            Self::FlyDownSlow => "fly-down-slow",
            Self::LookUpSlight => "look-up-slight",
            Self::LookDownSlight => "look-down-slight",
            Self::LookUpRight => "look-up-right",
            Self::LookUpStep => "look-up-step",
            Self::LookUpLeft => "look-up-left",
            Self::LookRightStep => "look-right-step",
            Self::LookCenter => "look-center",
            Self::LookLeftStep => "look-left-step",
            Self::LookDownRight => "look-down-right",
            Self::LookDownStep => "look-down-step",
            Self::LookDownLeft => "look-down-left",
            Self::LookUpSmooth => "look-up-smooth",
            Self::LookDownSmooth => "look-down-smooth",
            Self::LookLeftSmooth => "look-left-smooth",
            Self::LookRightSmooth => "look-right-smooth",
        }
    }

    /// Parses a stable action name from [`Self::binding_name`], as mods name actions.
    pub fn from_binding_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|action| action.binding_name() == name)
    }

    pub const COUNT: usize = Self::LookRightSmooth as usize + 1;

    pub(crate) const ALL: [Self; Self::COUNT] = [
        Self::MoveForward,
        Self::MoveBackward,
        Self::MoveLeft,
        Self::MoveRight,
        Self::LookUp,
        Self::LookDown,
        Self::LookLeft,
        Self::LookRight,
        Self::Jump,
        Self::Sneak,
        Self::Sprint,
        Self::Attack,
        Self::Use,
        Self::CyclePerspective,
        Self::Menu,
        Self::Back,
        Self::Hotbar1,
        Self::Hotbar2,
        Self::Hotbar3,
        Self::Hotbar4,
        Self::Hotbar5,
        Self::Hotbar6,
        Self::Hotbar7,
        Self::Hotbar8,
        Self::Hotbar9,
        Self::HotbarPrevious,
        Self::HotbarNext,
        Self::UiUp,
        Self::UiDown,
        Self::UiLeft,
        Self::UiRight,
        Self::UiAccept,
        Self::UiCancel,
        Self::UiTabNext,
        Self::UiTabPrevious,
        Self::PlayerList,
        Self::Freelook,
        Self::InteractWithToast,
        Self::PickItem,
        Self::FlyUpSlow,
        Self::FlyDownSlow,
        Self::LookUpSlight,
        Self::LookDownSlight,
        Self::LookUpRight,
        Self::LookUpStep,
        Self::LookUpLeft,
        Self::LookRightStep,
        Self::LookCenter,
        Self::LookLeftStep,
        Self::LookDownRight,
        Self::LookDownStep,
        Self::LookDownLeft,
        Self::LookUpSmooth,
        Self::LookDownSmooth,
        Self::LookLeftSmooth,
        Self::LookRightSmooth,
    ];

    pub(crate) const fn is_ui_preview(self) -> bool {
        matches!(
            self,
            Self::Menu
                | Self::Back
                | Self::UiUp
                | Self::UiDown
                | Self::UiLeft
                | Self::UiRight
                | Self::UiAccept
                | Self::UiCancel
                | Self::UiTabNext
                | Self::UiTabPrevious
        )
    }

    pub(crate) const fn is_one_shot(self) -> bool {
        matches!(
            self,
            Self::CyclePerspective
                | Self::PickItem
                | Self::InteractWithToast
                | Self::Menu
                | Self::Back
                | Self::Hotbar1
                | Self::Hotbar2
                | Self::Hotbar3
                | Self::Hotbar4
                | Self::Hotbar5
                | Self::Hotbar6
                | Self::Hotbar7
                | Self::Hotbar8
                | Self::Hotbar9
                | Self::HotbarPrevious
                | Self::HotbarNext
                | Self::UiUp
                | Self::UiDown
                | Self::UiLeft
                | Self::UiRight
                | Self::UiAccept
                | Self::UiCancel
                | Self::UiTabNext
                | Self::UiTabPrevious
        )
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ActionPhase {
    pub pressed: bool,
    pub held: bool,
    pub released: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum InputMode {
    #[default]
    KeyboardMouse,
    GamePad,
    Touch,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum PerspectiveMode {
    #[default]
    FirstPerson,
    ThirdPersonBack,
    ThirdPersonFront,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum InputContext {
    #[default]
    Gameplay,
    UiFocused,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ReleaseReason {
    WindowFocusLost,
    UiFocusTaken,
    ControllerDisconnected,
    SessionReplaced,
    DimensionReplaced,
    AuthorityChanged,
    BindingChanged,
    InputOverflow,
}

impl ReleaseReason {
    pub(crate) const fn priority(self) -> u8 {
        match self {
            Self::SessionReplaced => 8,
            Self::DimensionReplaced => 7,
            Self::AuthorityChanged => 6,
            Self::BindingChanged => 5,
            Self::InputOverflow => 4,
            Self::ControllerDisconnected => 3,
            Self::WindowFocusLost => 2,
            Self::UiFocusTaken => 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActionSnapshot {
    /// Ordered desktop transitions, when supplied by the physical adapter.
    pub ordered: Option<crate::OrderedActions>,
    /// Held desktop controls admitted to gameplay by this exact finalized routing sample.
    /// Empty for another context/device, focus loss or a release barrier; never action names.
    pub admitted_desktop: Vec<crate::PhysicalControl>,
    pub frame_sequence: InputSequence,
    pub authority_generation: InputAuthorityGeneration,
    /// Unit-clamped movement consumed by simulation and packet construction.
    pub movement: [f32; 2],
    /// Controlling-device differential before magnitude normalization.
    ///
    /// Only [`Self::input_mode`] contributes. The platform can select it before
    /// hit-testing, otherwise the latest activity sequence wins.
    pub raw_movement: [f32; 2],
    /// Analog-axis contribution of the controlling device (post-deadzone
    /// gamepad axes). Keyboard buttons leave this vector empty.
    pub analogue_movement: [f32; 2],
    /// Digital direction buttons, independent of analogue axes and opposing-key cancellation.
    pub movement_buttons: MovementButtons,
    /// A stick or D-pad finger that moved the player is still down, even back in the dead zone.
    pub touch_steering: bool,
    pub look_delta: [f32; 2],
    pub input_mode: InputMode,
    pub phases: [ActionPhase; Action::COUNT],
    pub release_reasons: [Option<ReleaseReason>; Action::COUNT],
    /// An input authority boundary occurred, including when no action was held.
    pub authority_released: bool,
}

/// Direction buttons retain their identities even when their resulting vector is zero.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MovementButtons {
    pub forward: bool,
    pub backward: bool,
    pub left: bool,
    pub right: bool,
    /// The D-pad's own forward-left cell, which presses neither `forward` nor `left`.
    pub forward_left: bool,
    /// The D-pad's own forward-right cell, which presses neither `forward` nor `right`.
    pub forward_right: bool,
}

impl MovementButtons {
    /// Records only movement actions supplied by a digital control.
    pub(crate) fn set(&mut self, action: Action) {
        match action {
            Action::MoveForward => self.forward = true,
            Action::MoveBackward => self.backward = true,
            Action::MoveLeft => self.left = true,
            Action::MoveRight => self.right = true,
            _ => {}
        }
    }

    /// Presses a D-pad diagonal's two plain sides in place of its own cell.
    pub(crate) fn split_diagonals(&mut self) {
        let (left, right) = (
            std::mem::take(&mut self.forward_left),
            std::mem::take(&mut self.forward_right),
        );
        self.forward |= left || right;
        self.left |= left;
        self.right |= right;
    }

    pub(crate) fn from_dpad([right, forward]: [f32; 2]) -> Self {
        let (ahead, left, right) = (forward > 0.0, right < 0.0, right > 0.0);
        Self {
            forward: ahead && !left && !right,
            backward: forward < 0.0,
            left: left && !ahead,
            right: right && !ahead,
            forward_left: ahead && left,
            forward_right: ahead && right,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Action;

    /// Every stable action name parses back to its action, and unknown names are refused.
    #[test]
    fn binding_names_round_trip() {
        for action in Action::ALL {
            assert_eq!(
                Action::from_binding_name(action.binding_name()),
                Some(action)
            );
        }
        assert_eq!(Action::from_binding_name("key.freelook"), None);
        assert_eq!(Action::from_binding_name(""), None);
    }
}
