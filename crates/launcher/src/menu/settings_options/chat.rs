//! Chat option definitions and normalized display settings.
use super::{
    SettingsOptions,
    definitions::{SettingChoice, SettingDefinition},
};

use super::SettingId;
use render_api::DevicePlatform;

/// The chat choices a profile without saved ones uses, and Reset Chat Settings restores.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChatDefaults {
    /// Chat Position starts at Top rather than Bottom.
    pub top: bool,
    /// Chat Input starts as Bedrock rather than Java.
    pub bedrock_input: bool,
}

impl ChatDefaults {
    /// The defaults of the platform this build targets.
    pub const CURRENT: Self = Self::for_platform(DevicePlatform::CURRENT);

    /// Follows the platform, never the attached input devices, so launches always agree.
    pub const fn for_platform(platform: DevicePlatform) -> Self {
        match platform {
            DevicePlatform::Android | DevicePlatform::Ios => Self {
                top: true,
                bedrock_input: true,
            },
            DevicePlatform::Computer => Self {
                top: false,
                bedrock_input: false,
            },
        }
    }
}

/// Selects the edge for built-in HUD chat and Java-style focused history.
pub const CHAT_POSITION_OPTION: SettingDefinition =
    super::SettingId::CinnabarChatPosition.definition();

pub const CHAT_POSITIONS: &[SettingChoice] = &[
    SettingChoice {
        name: "cinnabar_chat_bottom",
        label: "Bottom",
    },
    SettingChoice {
        name: "cinnabar_chat_top",
        label: "Top",
    },
];

/// Chooses whether mention colors apply to every name or only the local player.
///
/// Only Me is the default because vanilla colors only the local display name and the
/// all-player mention; Everyone is a Cinnabar opt-in.
pub const MENTIONS_TARGETS: &[SettingChoice] = &[
    SettingChoice {
        name: "mentions_target_everyone",
        label: "chat.settings.mentionsTarget.everyone",
    },
    SettingChoice {
        name: "mentions_target_self",
        label: "chat.settings.mentionsTarget.self",
    },
];

/// Selects the built-in presentation for open chat.
pub const CHAT_INPUT_OPTION: SettingDefinition = super::SettingId::CinnabarChatInput.definition();

/// The open chat's input presentations, in saved-value order. Each choice's name is also the
/// built-in HUD pack's context flag for it.
pub const CHAT_INPUTS: &[SettingChoice] = &[
    SettingChoice {
        name: "cinnabar_chat_input_java",
        label: "Java",
    },
    SettingChoice {
        name: "cinnabar_chat_input_bedrock",
        label: "Bedrock",
    },
];

/// One color's text code and rendered swatch.
#[derive(Clone, Copy, Debug)]
pub struct ChatColor {
    pub code: char,
    pub color: ui::BedrockColor,
}

macro_rules! chat_colors {
    ($($index:literal => $label:literal, $code:literal, $color:ident;)+) => {
        pub const CHAT_COLORS: &[SettingChoice] = &[$(
            SettingChoice { name: concat!("chat_", stringify!($index)), label: $label },
        )+];
        pub const MENTIONS_COLORS: &[SettingChoice] = &[$(
            SettingChoice { name: concat!("mentions_", stringify!($index)), label: $label },
        )+];
        pub const CHAT_PALETTE: &[ChatColor] = &[$(
            ChatColor { code: $code, color: ui::BedrockColor::$color },
        )+];
    }
}

chat_colors! {
    0 => "color.white", 'f', White;
    1 => "color.green", 'a', Green;
    2 => "color.aqua", 'b', Aqua;
    3 => "color.red", 'c', Red;
    4 => "color.light_purple", 'd', LightPurple;
    5 => "color.yellow", 'e', Yellow;
    6 => "color.gold", '6', Gold;
    7 => "color.gray", '7', Gray;
    8 => "color.dark_gray", '8', DarkGray;
    9 => "color.blue", '9', Blue;
    10 => "color.dark_green", '2', DarkGreen;
    11 => "color.dark_aqua", '3', DarkAqua;
    12 => "color.dark_purple", '5', DarkPurple;
    13 => "color.dark_red", '4', DarkRed;
    14 => "color.dark_blue", '1', DarkBlue;
    15 => "color.black", '0', Black;
}

impl SettingsOptions {
    /// Selects top placement only for the built-in chat presentation.
    pub fn chat_at_top(&self) -> bool {
        self.value(CHAT_POSITION_OPTION.id) == 1
    }

    /// Selects vanilla Bedrock's full chat screen instead of Java's input line.
    pub fn bedrock_chat_input(&self) -> bool {
        self.value(CHAT_INPUT_OPTION.id) == 1
    }

    /// Scales the bundled chat font independently of any retired typeface preference.
    pub fn chat_font_scale(&self) -> f64 {
        f64::from(self.value(SettingId::ChatFontSize)) / 100.0
    }

    /// Scales each individual chat message's maximum width.
    pub fn chat_message_max_width(&self) -> f64 {
        f64::from(self.value(SettingId::ChatMessageMaxWidth)) / 100.0
    }

    /// Applies vanilla's one-decimal padding plus its nonzero epsilon.
    pub fn chat_line_padding(&self) -> f64 {
        f64::from(self.value(SettingId::ChatLineSpacing)) / 10.0 + 0.001
    }

    /// Uses the saved index in the chat presentation palette.
    pub fn chat_color_code(&self) -> char {
        let val = self.value(SettingId::ChatColor) as usize;
        CHAT_PALETTE.get(val).map_or('f', |c| c.code)
    }

    /// Uses the saved index in the mention presentation palette.
    pub fn mentions_color_code(&self) -> char {
        let val = self.value(SettingId::MentionsColor) as usize;
        CHAT_PALETTE.get(val).map_or('e', |c| c.code)
    }

    /// Restricts mention coloring to the local display name and all-player mentions.
    pub fn mentions_only_self(&self) -> bool {
        self.value(SettingId::MentionsTarget) == 1
    }

    /// Matches the three authored notification-duration radio choices.
    pub fn chat_lifetime(&self) -> f64 {
        notification_millis(self.value(SettingId::ChatMessageDuration)) as f64 / 1_000.0
    }

    /// Uses the pack's three toast-duration choices for new notification requests.
    pub fn toast_lifetime_millis(&self) -> u64 {
        notification_millis(self.value(SettingId::ToastNotificationDuration))
    }
}

/// Both notification menus author the same three duration choices.
fn notification_millis(index: i32) -> u64 {
    super::definitions::NOTIFICATION_MILLIS
        .get(index as usize)
        .copied()
        .unwrap_or(ui::TOAST_DISPLAY_MILLIS)
}
