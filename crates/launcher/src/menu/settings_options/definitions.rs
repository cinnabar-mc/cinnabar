//! The single registry for persisted settings, reset membership and displayed rows.

use super::{layout::SettingPanel, reset::SettingsGroup};
use assets::audio_category::AudioCategory;

/// Help text shared by the native and JSON-UI Video settings rows.
pub const DYNAMIC_LIGHTS_DESCRIPTION: &str = "Adds smooth client-side light from nearby players holding light-emitting items and from dropped light-emitting items. Existing block and sky lighting stay unchanged.";

#[derive(Clone, Copy, Debug)]
pub struct SettingChoice {
    pub name: &'static str,
    pub label: &'static str,
}

/// Derives each VSync radio choice from the persisted mode contract.
const fn vsync_choice(mode: render_api::VsyncMode) -> SettingChoice {
    SettingChoice {
        name: mode.binding(),
        label: mode.label(),
    }
}

/// VSync radio choices derived from [`render_api::VsyncMode::ALL`]; each radio index is the
/// mode's persisted value.
pub const VSYNC_CHOICES: &[SettingChoice] = &{
    let modes = render_api::VsyncMode::ALL;
    let mut choices = [vsync_choice(modes[0]); render_api::VsyncMode::ALL.len()];
    let mut index = 0;
    while index < choices.len() {
        assert!(modes[index] as usize == index);
        choices[index] = vsync_choice(modes[index]);
        index += 1;
    }
    choices
};

#[derive(Clone, Copy, Debug)]
pub enum SettingKind {
    Toggle,
    Slider,
    Dropdown(&'static [SettingChoice]),
    Host,
}

#[derive(Clone, Copy, Debug)]
pub struct SettingDefinition {
    pub id: SettingId,
    pub section: &'static [(SettingPanel, u16)],
    pub reset_group: &'static [SettingsGroup],
    pub volume: Option<AudioCategory>,
    pub oreui_label: Option<&'static str>,
    pub name: &'static str,
    pub label: &'static str,
    pub kind: SettingKind,
    pub min: i32,
    pub max: i32,
    pub step: i32,
    pub default: i32,
}

/// Variable-refresh choices shared by the persisted setting and both Video menus.
pub const VRR_CHOICES: &[SettingChoice] = &[
    SettingChoice {
        name: "vrr_radio_automatic",
        label: render_api::VrrPreference::Automatic.label(),
    },
    SettingChoice {
        name: "vrr_radio_on",
        label: render_api::VrrPreference::On.label(),
    },
    SettingChoice {
        name: "vrr_radio_off",
        label: render_api::VrrPreference::Off.label(),
    },
];

/// Automatic uses reliable platform reports; On declares VRR enabled by the player.
pub const VRR_OPTION: SettingDefinition = SettingId::Vrr.definition();

/// Ordered animation choices shared by the registry and the Video selector.
pub const ANIMATION_CHOICES: &[SettingChoice] = &[
    SettingChoice {
        name: "animations_radio_java",
        label: "Java 1.7",
    },
    SettingChoice {
        name: "animations_radio_bedrock",
        label: "Bedrock 1.12",
    },
    SettingChoice {
        name: "animations_radio_latest_bedrock",
        label: "Latest Bedrock",
    },
];

/// Bedrock 1.12 is the default; saved indexes keep their meaning, so new choices append.
pub const ANIMATIONS_OPTION: SettingDefinition = SettingId::Animations.definition();

/// Bobbing choices retain the saved toggle values and append the hand-only mode.
pub const VIEW_BOBBING_CHOICES: &[SettingChoice] = &[
    SettingChoice {
        name: "view_bobbing_radio_off",
        label: ui::ViewBobbing::Off.label(),
    },
    SettingChoice {
        name: "view_bobbing_radio_full",
        label: ui::ViewBobbing::Full.label(),
    },
    SettingChoice {
        name: "view_bobbing_radio_minimal",
        label: ui::ViewBobbing::Minimal.label(),
    },
];

/// Native placement is enabled; disabling it centers the authored cube.
pub const NATIVE_SKYBOX_OFFSET_OPTION: SettingDefinition =
    SettingId::NativeSkyboxOffset.definition();

/// Derives each radio choice from the exhaustive mode contract.
const fn far_terrain_choice(mode: render_api::far_terrain::FarTerrainMode) -> SettingChoice {
    use render_api::far_terrain::FarTerrainMode;
    match mode {
        FarTerrainMode::Auto => SettingChoice {
            name: "far_terrain_radio_auto",
            label: "Auto",
        },
        FarTerrainMode::On => SettingChoice {
            name: "far_terrain_radio_on",
            label: "On",
        },
        FarTerrainMode::Off => SettingChoice {
            name: "far_terrain_radio_off",
            label: "Off",
        },
    }
}

/// Mode captions and bindings in their persisted index order.
pub const FAR_TERRAIN_CHOICES: &[SettingChoice] = &{
    let modes = render_api::far_terrain::FarTerrainMode::ALL;
    let mut choices =
        [far_terrain_choice(modes[0]); render_api::far_terrain::FarTerrainMode::ALL.len()];
    let mut index = 0;
    while index < choices.len() {
        assert!(modes[index].index() as usize == index);
        choices[index] = far_terrain_choice(modes[index]);
        index += 1;
    }
    choices
};

/// Upscaling choices derived from [`render_api::UpscalingMode::ALL`]; each radio index is the
/// mode's persisted value.
const UPSCALING_CHOICES: &[SettingChoice] = &{
    let modes = render_api::UpscalingMode::ALL;
    let mut choices = [upscaling_choice(modes[0]); render_api::UpscalingMode::ALL.len()];
    let mut index = 0;
    while index < choices.len() {
        assert!(modes[index] as usize == index);
        choices[index] = upscaling_choice(modes[index]);
        index += 1;
    }
    choices
};

/// Derives each upscaling radio choice from the persisted mode contract.
const fn upscaling_choice(mode: render_api::UpscalingMode) -> SettingChoice {
    SettingChoice {
        name: mode.binding(),
        label: mode.label(),
    }
}

pub const MOTION_BLUR_CHOICES: &[SettingChoice] = &[
    SettingChoice {
        name: "motion_blur_radio_off",
        label: ui::MotionBlurQuality::Off.label(),
    },
    SettingChoice {
        name: "motion_blur_radio_low",
        label: ui::MotionBlurQuality::Low.label(),
    },
    SettingChoice {
        name: "motion_blur_radio_medium",
        label: ui::MotionBlurQuality::Medium.label(),
    },
    SettingChoice {
        name: "motion_blur_radio_high",
        label: ui::MotionBlurQuality::High.label(),
    },
];

pub const MOTION_BLUR_OPTION: SettingDefinition = SettingId::MotionBlur.definition();

/// Spatial edge smoothing uses the same choices in JSON-UI and OreUI.
pub const SMAA_CHOICES: &[SettingChoice] = &[
    SettingChoice {
        name: "smaa_radio_off",
        label: ui::SmaaMode::Off.label(),
    },
    SettingChoice {
        name: "smaa_radio_on",
        label: ui::SmaaMode::Smaa.label(),
    },
];

/// An extra silhouette filter independent of vanilla's coverage sample count.
pub const SMAA_OPTION: SettingDefinition = SettingId::Smaa.definition();

/// Controls background checks separately from the user's installation consent.
pub const AUTO_UPDATE_OPTION: SettingDefinition = SettingId::AutoUpdateEnabled.definition();

/// Applying on exit requires a separate opt-in and never overrides Later.
pub const INSTALL_ON_QUIT_OPTION: SettingDefinition = SettingId::InstallUpdatesOnQuit.definition();

/// A channel choice reads its name and label from the signed manifest channel contract.
const fn channel_choice(channel: update_manifest::channel::Channel) -> SettingChoice {
    SettingChoice {
        name: channel.binding(),
        label: channel.label(),
    }
}

pub const UPDATE_CHANNEL_CHOICES: &[SettingChoice] = &[
    channel_choice(update_manifest::channel::Channel::ALL[0]),
    channel_choice(update_manifest::channel::Channel::ALL[1]),
    channel_choice(update_manifest::channel::Channel::ALL[2]),
];
const _: () = assert!(UPDATE_CHANNEL_CHOICES.len() == update_manifest::channel::Channel::ALL.len());

/// Stable is offered only after its signed release exists; beta is the initial channel.
pub const UPDATE_CHANNEL_OPTION: SettingDefinition = SettingId::UpdateChannel.definition();

/// Lets other Cinnabar players see this player as one through the Cinnabar API.
pub const CINNABAR_VISIBILITY_OPTION: SettingDefinition = SettingId::CinnabarVisible.definition();

/// Publishes the client's state to Discord Rich Presence.
pub const DISCORD_PRESENCE_OPTION: SettingDefinition = SettingId::DiscordPresence.definition();

/// Controls whether the activity card names the current server or world.
pub const DISCORD_SERVER_DETAILS_OPTION: SettingDefinition =
    SettingId::DiscordServerDetails.definition();

/// Controls whether Discord receives the current and maximum player count.
pub const DISCORD_PARTY_SIZE_OPTION: SettingDefinition = SettingId::DiscordPartySize.definition();

/// Controls Discord join secrets and incoming join requests.
pub const DISCORD_ALLOW_JOINS_OPTION: SettingDefinition = SettingId::DiscordAllowJoins.definition();

/// Controls the elapsed-time timestamp on the activity card.
pub const DISCORD_TIMESTAMP_OPTION: SettingDefinition = SettingId::DiscordTimestamp.definition();

/// Optional crosshair visibility in both third-person camera views.
pub const THIRD_PERSON_CROSSHAIR_OPTION: SettingDefinition =
    SettingId::ThirdPersonCrosshair.definition();

/// Keeps the crosshair's background inversion enabled unless the player opts out.
pub const INVERT_CROSSHAIR_OPTION: SettingDefinition = SettingId::InvertCrosshair.definition();

/// Places the built-in HUD's hotbar at vanilla Bedrock's height, on by default; turning it off
/// lowers it to Java's flush placement. Its name is also the HUD pack's context flag.
pub const BEDROCK_HOTBAR_OPTION: SettingDefinition = SettingId::CinnabarBedrockHotbar.definition();

/// Percent slider over vanilla's `0.0..=1.0` mouse sensitivity option.
pub const MOUSE_SENSITIVITY_OPTION: SettingDefinition =
    SettingId::KeyboardMouseSensitivity.definition();

/// Lowest selectable frame-rate cap, in frames per second.
pub const MIN_FIXED_FRAME_RATE: i32 = 1;
/// Highest selectable frame-rate cap, in frames per second.
pub const MAX_FIXED_FRAME_RATE: i32 = 480;
/// Unlimited follows the numeric caps on the frame-rate slider. Settings files store this number,
/// so moving it needs a schema migration.
pub const FRAME_RATE_UNLIMITED: i32 = MAX_FIXED_FRAME_RATE + 1;

/// Supplies the common persisted fields; the registry adds section and reset membership.
const fn option(
    id: SettingId,
    label: &'static str,
    kind: SettingKind,
    min: i32,
    max: i32,
    default: i32,
) -> SettingDefinition {
    SettingDefinition {
        id,
        name: id.name(),
        label,
        kind,
        min,
        max,
        step: 1,
        default,
        section: &[],
        reset_group: &[],
        volume: None,
        oreui_label: None,
    }
}

/// Defines a boolean option with an integral saved value.
const fn toggle(id: SettingId, label: &'static str, default: bool) -> SettingDefinition {
    option(id, label, SettingKind::Toggle, 0, 1, default as i32)
}

/// Defines an integral slider, normalized by the JSON-UI adapter.
const fn slider(
    id: SettingId,
    label: &'static str,
    min: i32,
    max: i32,
    default: i32,
) -> SettingDefinition {
    option(id, label, SettingKind::Slider, min, max, default)
}

/// Defines a slider whose valid values are evenly spaced from its minimum.
const fn stepped_slider(
    id: SettingId,
    label: &'static str,
    min: i32,
    max: i32,
    default: i32,
    step: i32,
) -> SettingDefinition {
    SettingDefinition {
        step,
        ..slider(id, label, min, max, default)
    }
}

/// Defines a dropdown in its displayed radio-choice order.
const fn dropdown(
    id: SettingId,
    label: &'static str,
    choices: &'static [SettingChoice],
    default: i32,
) -> SettingDefinition {
    option(
        id,
        label,
        SettingKind::Dropdown(choices),
        0,
        choices.len() as i32 - 1,
        default,
    )
}

const PERSPECTIVES: &[SettingChoice] = &[
    SettingChoice {
        name: "thirdperson_radio_first",
        label: "options.thirdperson.firstperson",
    },
    SettingChoice {
        name: "thirdperson_radio_third_back",
        label: "options.thirdperson.thirdpersonback",
    },
    SettingChoice {
        name: "thirdperson_radio_third_front",
        label: "options.thirdperson.thirdpersonfront",
    },
];
const GRAPHICS: &[SettingChoice] = &[
    SettingChoice {
        name: "graphics_mode_radio_simple",
        label: "options.graphicsMode.simple",
    },
    SettingChoice {
        name: "graphics_mode_radio_fancy",
        label: "options.graphicsMode.fancy",
    },
];

macro_rules! notification_choices {
    ($($suffix:ident => $millis:expr;)+) => {
        const TOAST_DURATIONS: &[SettingChoice] = &[$(
            SettingChoice { name: concat!("notification_duration_radio_", stringify!($suffix)),
                label: concat!("options.notificationDuration.toast.", stringify!($suffix)) },
        )+];
        const CHAT_DURATIONS: &[SettingChoice] = &[$(
            SettingChoice { name: concat!("chat_message_duration_radio_", stringify!($suffix)),
                label: concat!("options.notificationDuration.chat.", stringify!($suffix)) },
        )+];
        pub(super) const NOTIFICATION_MILLIS: &[u64] = &[$($millis,)+];
    }
}

notification_choices! {
    ThreeSec => ui::TOAST_DISPLAY_MILLIS;
    TenSec => 10_000;
    ThirtySec => 30_000;
}

/// Defines a host-owned control that does not store an option value.
const fn host(id: SettingId, label: &'static str) -> SettingDefinition {
    SettingDefinition {
        kind: SettingKind::Host,
        ..toggle(id, label, false)
    }
}

// Defaults are provisional until confirmed (`docs/evidence/gates/ui.toml`).
macro_rules! settings {
    ($($id:ident => $name:literal, $kind:ident($($arg:expr),*),
        [$($placement:expr),*], [$($reset:expr),*], $volume:expr, $label:expr;)+) => {
        /// A registered setting; string names are confined to serialization and UI contracts.
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
        pub enum SettingId { $($id,)+ }

        impl SettingId {
            /// Returns the stable saved key and JSON-UI controller name.
            pub const fn name(self) -> &'static str {
                match self { $(Self::$id => $name,)+ }
            }

            /// Resolves a name at a persisted-file or JSON-UI boundary.
            pub fn from_name(name: &str) -> Option<Self> {
                match name { $($name => Some(Self::$id),)+ _ => None }
            }

            /// Returns the row index used by menu actions.
            pub const fn index(self) -> usize { self as usize }

            /// Returns the definition generated with this id.
            pub const fn definition(self) -> SettingDefinition { SETTINGS_OPTIONS[self.index()] }
        }

        /// Settings and their section, reset and mixer membership share this table.
        pub const SETTINGS_OPTIONS: &[SettingDefinition] = &[$(
            SettingDefinition {
                section: &[$($placement),*], reset_group: &[$($reset),*],
                volume: $volume, oreui_label: $label,
                ..$kind(SettingId::$id, $($arg),*)
            },
        )+];
    }
}

settings! {
    MacroModifier => "macro_modifier", dropdown("Macro Modifier", super::macro_modifier::MacroModifier::CHOICES, super::macro_modifier::MacroModifier::Alt as i32),
        [(SettingPanel::Keyboard, 5)], [], None, None;
    CinnabarChatPosition => "cinnabar_chat_position", dropdown("Chat Position", super::chat::CHAT_POSITIONS, super::chat::ChatDefaults::CURRENT.top as i32),
        [(SettingPanel::Chat, 5)], [SettingsGroup::Chat], None, None;
    CinnabarChatInput => "cinnabar_chat_input", dropdown("Chat Input", super::chat::CHAT_INPUTS, super::chat::ChatDefaults::CURRENT.bedrock_input as i32),
        [(SettingPanel::Chat, 6)], [SettingsGroup::Chat], None, None;
    ToastNotificationDuration => "toast_notification_duration", dropdown("options.notificationDuration.Toast", TOAST_DURATIONS, 0),
        [(SettingPanel::AccessibilityUi, 1)], [SettingsGroup::Accessibility], None, None;
    ChatMessageDuration => "chat_message_duration", dropdown("options.notificationDuration.Chat", CHAT_DURATIONS, 1),
        [(SettingPanel::Chat, 4)], [SettingsGroup::Chat], None, None;
    ControllerSensitivity => "controller_sensitivity", slider("options.sensitivity", 0, 100, 50),
        [(SettingPanel::Controller, 0)], [], None, Some("options.controller.sensitivity.name");
    SpyglassGamepadDampening => "spyglass_gamepad_dampening", slider("options.spyglassdampen", 0, 100, 50),
        [(SettingPanel::Controller, 1)], [], None, Some("options.spyglassdampen.name");
    HudTextBackgroundOpacity => "hud_text_background_opacity", slider("options.hudTextBackgroundOpacity", 0, 100, 60),
        [(SettingPanel::AccessibilityUi, 0)], [SettingsGroup::Accessibility], None, None;
    ChatBackgroundOpacity => "chat_background_opacity", slider("options.chatBackgroundOpacity", 0, 100, 50),
        [(SettingPanel::Chat, 1)], [SettingsGroup::Chat], None, None;
    Darkness => "darkness", slider("options.darknessEffectModifier", 0, 100, 100),
        [(SettingPanel::AccessibilityGameplay, 1)], [SettingsGroup::Accessibility], None, None;
    ScreenDistortion => "screen_distortion", slider("options.screenDistortion", 0, 100, 100),
        [(SettingPanel::AccessibilityGameplay, 2)], [SettingsGroup::Accessibility], None, None;
    GlintStrength => "glint_strength", slider("options.glintStrength", 0, 100, 100),
        [(SettingPanel::AccessibilityGameplay, 3)], [SettingsGroup::Accessibility], None, None;
    GlintSpeed => "glint_speed", slider("options.glintSpeed", 0, 100, 100),
        [(SettingPanel::AccessibilityGameplay, 4)], [SettingsGroup::Accessibility], None, None;
    RenderDistance => "render_distance", slider("options.renderDistance", ui::MIN_RENDER_DISTANCE_CHUNKS as i32, render_api::MAX_VIEW_RADIUS_CHUNKS, ui::MIN_RENDER_DISTANCE_CHUNKS as i32),
        [(SettingPanel::VideoPerformance, 3), (SettingPanel::VideoOverview, 1)], [SettingsGroup::Video], None, None;
    FarTerrain => "far_terrain_mode", dropdown("Far Terrain (LOD)", FAR_TERRAIN_CHOICES, render_api::far_terrain::FarTerrainMode::DEFAULT.index()),
        [(SettingPanel::VideoPerformance, 4)], [SettingsGroup::Video], None, None;
    FullDetailDistance => "far_terrain_full_detail_distance", stepped_slider("Full-Detail Distance", render_api::far_terrain::FULL_DETAIL_AUTO as i32, render_api::far_terrain::MAX_FULL_DETAIL_CHUNKS as i32, render_api::far_terrain::FULL_DETAIL_AUTO as i32, render_api::far_terrain::FULL_DETAIL_STEP_CHUNKS as i32),
        [(SettingPanel::VideoPerformance, 5)], [SettingsGroup::Video], None, None;
    ChunkOcclusionCulling => "chunk_occlusion_culling", toggle("Chunk Occlusion Culling", render_api::DEFAULT_CHUNK_OCCLUSION_CULLING),
        [(SettingPanel::VideoPerformance, 9)], [SettingsGroup::Video], None, None;
    EntityDistance => "entity_distance", stepped_slider("Entity Distance", render_api::EntityDistance::MIN_PERCENT, render_api::EntityDistance::MAX_PERCENT, render_api::EntityDistance::MAX_PERCENT, render_api::EntityDistance::STEP_PERCENT),
        [(SettingPanel::VideoPerformance, 10)], [SettingsGroup::Video], None, None;
    MaxFramerate => "max_framerate", slider("options.framerateLimit", MIN_FIXED_FRAME_RATE, FRAME_RATE_UNLIMITED, FRAME_RATE_UNLIMITED),
        [(SettingPanel::VideoPerformance, 0), (SettingPanel::VideoOverview, 3)], [SettingsGroup::Video], None, None;
    Msaa => "msaa", slider("options.msaa", ui::ANTI_ALIASING_SAMPLE_COUNTS[0] as i32, ui::ANTI_ALIASING_SAMPLE_COUNTS[ui::ANTI_ALIASING_SAMPLE_COUNTS.len() - 1] as i32, ui::DEFAULT_ANTI_ALIASING_SAMPLES as i32),
        [(SettingPanel::VideoGraphics, 2)], [SettingsGroup::Video], None, None;
    Smaa => "smaa", dropdown("Spatial Anti-Aliasing", SMAA_CHOICES, ui::DEFAULT_SMAA_MODE as i32),
        [(SettingPanel::VideoGraphics, 3)], [SettingsGroup::Video], None, None;
    MotionBlur => "motion_blur", dropdown("Motion Blur", MOTION_BLUR_CHOICES, ui::MotionBlurQuality::Off.index()),
        [(SettingPanel::VideoAccessibility, 3)], [SettingsGroup::Video], None, None;
    Vsync => "vsync", dropdown("options.vsync", VSYNC_CHOICES, render_api::VsyncMode::DEFAULT as i32),
        [(SettingPanel::VideoPerformance, 1), (SettingPanel::VideoOverview, 4)], [SettingsGroup::Video], None, None;
    Vrr => "vrr", dropdown("Variable Refresh Rate", VRR_CHOICES, render_api::VrrPreference::Automatic as i32),
        [(SettingPanel::VideoPerformance, 2)], [SettingsGroup::Video], None, None;
    FieldOfView => "field_of_view", slider("options.fov", ui::MIN_FOV_DEGREES, ui::MAX_FOV_DEGREES, ui::DEFAULT_FOV_DEGREES),
        [(SettingPanel::VideoCamera, 0), (SettingPanel::VideoOverview, 0)], [SettingsGroup::Video], None, Some("options.fov.name");
    Gamma => "gamma", slider("options.gamma", 0, 100, 50),
        [(SettingPanel::VideoGraphics, 1), (SettingPanel::VideoOverview, 2)], [SettingsGroup::Video], None, None;
    InterfaceOpacity => "interface_opacity", slider("options.hudOpacity", 0, 100, 100),
        [(SettingPanel::VideoHud, 3)], [SettingsGroup::Video], None, None;
    CinnabarBedrockHotbar => "cinnabar_bedrock_hotbar", toggle("Bedrock Hotbar Position", true),
        [(SettingPanel::VideoHud, 4)], [SettingsGroup::Video], None, None;
    DamageBob => "damage_bob", slider("options.damageBobbing", 0, 100, 100),
        [(SettingPanel::VideoAccessibility, 1)], [SettingsGroup::Video], None, None;
    PanoramaSpeed => "panorama_speed", slider("options.panoramaSpeed", 0, 100, 100),
        [(SettingPanel::Appearance, 2)], [SettingsGroup::Video], None, None;
    HideHand => "hide_hand", toggle("options.hidehand", false),
        [(SettingPanel::VideoHud, 5)], [SettingsGroup::Video], None, None;
    HidePaperdoll => "hide_paperdoll", toggle("options.hidepaperdoll", false),
        [(SettingPanel::VideoHud, 6)], [SettingsGroup::Video], None, None;
    HideHud => "hide_hud", toggle("options.hidehud", false),
        [(SettingPanel::VideoHud, 2)], [SettingsGroup::Video], None, None;
    ThirdPersonCrosshair => "third_person_crosshair", toggle("Third Person Crosshair", false),
        [(SettingPanel::VideoCrosshair, 0)], [SettingsGroup::Video], None, None;
    InvertCrosshair => "invert_crosshair", toggle("Invert Crosshair Colors", true),
        [(SettingPanel::VideoCrosshair, 1)], [SettingsGroup::Video], None, None;
    ScreenAnimations => "screen_animations", toggle("options.screenAnimations", true),
        [(SettingPanel::Appearance, 1)], [SettingsGroup::Video], None, None;
    ClassicBoxSelection => "classic_box_selection", toggle("options.classic_box_selection", ui::DEFAULT_OUTLINE_SELECTION),
        [(SettingPanel::VideoCrosshair, 2)], [SettingsGroup::Video], None, None;
    IngamePlayerNames => "ingame_player_names", toggle("options.ingamePlayerNames", true),
        [(SettingPanel::VideoCrosshair, 3)], [SettingsGroup::Video], None, Some("options.ingamePlayerNames.name");
    ViewBobbing => "view_bobbing", dropdown("options.viewBobbing", VIEW_BOBBING_CHOICES, ui::ViewBobbing::Full as i32),
        [(SettingPanel::VideoAccessibility, 0)], [SettingsGroup::Video], None, None;
    Animations => "animations", dropdown("Animations", ANIMATION_CHOICES, 1),
        [(SettingPanel::VideoCamera, 3)], [SettingsGroup::Video], None, None;
    CameraShake => "camera_shake", toggle("options.screenShake", true),
        [(SettingPanel::AccessibilityGameplay, 0), (SettingPanel::VideoAccessibility, 2)], [SettingsGroup::Video, SettingsGroup::Accessibility], None, None;
    TransparentLeaves => "transparent_leaves", toggle("options.transparentleaves", true),
        [(SettingPanel::VideoClouds, 2)], [SettingsGroup::Video], None, None;
    RenderClouds => "render_clouds", toggle("options.renderclouds", true),
        [(SettingPanel::VideoClouds, 0)], [SettingsGroup::Video], None, Some("options.renderClouds");
    CloudDistance => "cloud_distance", slider("options.cloudDistance", 8, 128, 64),
        [(SettingPanel::VideoClouds, 1)], [SettingsGroup::Video], None, Some("options.cloudDistance.name");
    FancySkies => "fancy_skies", toggle("options.fancyskies", true),
        [(SettingPanel::VideoClouds, 3)], [SettingsGroup::Video], None, None;
    SmoothLighting => "smooth_lighting", toggle("options.smooth_lighting", true),
        [(SettingPanel::VideoGraphics, 4)], [SettingsGroup::Video], None, None;
    FieldOfViewToggle => "field_of_view_toggle", toggle("options.fov.toggle", true),
        [(SettingPanel::VideoCamera, 1)], [SettingsGroup::Video], None, Some("options.fov.toggle.name");
    ThirdPerson => "third_person", dropdown("options.thirdperson", PERSPECTIVES, 0),
        [(SettingPanel::VideoCamera, 2)], [SettingsGroup::Video], None, None;
    GraphicsMode => "graphics_mode", dropdown("options.graphicsMode", GRAPHICS, 1),
        [(SettingPanel::VideoGraphics, 0)], [SettingsGroup::Video], None, Some("menu.video.mode");
    KeyboardMouseSensitivity => "keyboard_mouse_sensitivity", slider("options.sensitivity", 0, 100, (semantic_input::DEFAULT_LOOK_SENSITIVITY * 100.0) as i32),
        [(SettingPanel::Keyboard, 0)], [], None, Some("options.sensitivity.Mouse.name");
    SpyglassMouseDampening => "spyglass_mouse_dampening", slider("options.spyglassdampen", 0, 100, 50),
        [(SettingPanel::Keyboard, 1)], [], None, Some("options.spyglassdampen.name");
    KeyboardMouseInvertYAxis => "keyboard_mouse_invert_y_axis", toggle("options.invertYAxis", false),
        [(SettingPanel::Keyboard, 2)], [], None, Some("options.invertYAxis.name");
    MainVolume => "main_volume", slider("soundCategory.main", 0, 100, 100),
        [(SettingPanel::Audio, 0)], [SettingsGroup::Audio], Some(AudioCategory::Master), None;
    MusicVolume => "music_volume", slider("soundCategory.music", 0, 100, 100),
        [(SettingPanel::Audio, 1)], [SettingsGroup::Audio], Some(AudioCategory::Music), None;
    SoundVolume => "sound_volume", slider("soundCategory.sound", 0, 100, 100),
        [(SettingPanel::Audio, 2)], [SettingsGroup::Audio], Some(AudioCategory::Sound), None;
    AmbientVolume => "ambient_volume", slider("soundCategory.ambient", 0, 100, 100),
        [(SettingPanel::Audio, 3)], [SettingsGroup::Audio], Some(AudioCategory::Ambient), None;
    BlockVolume => "block_volume", slider("soundCategory.block", 0, 100, 100),
        [(SettingPanel::Audio, 4)], [SettingsGroup::Audio], Some(AudioCategory::Blocks), None;
    HostileVolume => "hostile_volume", slider("soundCategory.hostile", 0, 100, 100),
        [(SettingPanel::Audio, 5)], [SettingsGroup::Audio], Some(AudioCategory::Hostile), None;
    NeutralVolume => "neutral_volume", slider("soundCategory.neutral", 0, 100, 100),
        [(SettingPanel::Audio, 6)], [SettingsGroup::Audio], Some(AudioCategory::Neutral), None;
    PlayerVolume => "player_volume", slider("soundCategory.player", 0, 100, 100),
        [(SettingPanel::Audio, 7)], [SettingsGroup::Audio], Some(AudioCategory::Players), None;
    RecordVolume => "record_volume", slider("soundCategory.record", 0, 100, 100),
        [(SettingPanel::Audio, 8)], [SettingsGroup::Audio], Some(AudioCategory::Records), None;
    WeatherVolume => "weather_volume", slider("soundCategory.weather", 0, 100, 100),
        [(SettingPanel::Audio, 9)], [SettingsGroup::Audio], Some(AudioCategory::Weather), None;
    ControllerInvertYAxis => "controller_invert_y_axis", toggle("options.invertYAxis", false),
        [(SettingPanel::Controller, 2)], [], None, Some("options.invertYAxis.name");
    SwapGamepadAbButtons => "swap_gamepad_ab_buttons", toggle("options.swapGamepadAB", false),
        [(SettingPanel::Controller, 3)], [], None, None;
    SwapGamepadXyButtons => "swap_gamepad_xy_buttons", toggle("options.swapGamepadXY", false),
        [(SettingPanel::Controller, 4)], [], None, None;
    CinnabarVisible => "cinnabar_visible", toggle("Show me as a Cinnabar player", true),
        [(SettingPanel::GeneralNetwork, 0), (SettingPanel::Privacy, 0)], [], None, None;
    CountServerPlay => "count_server_play", toggle("Count my play on listed servers", true),
        [(SettingPanel::Privacy, 1)], [], None, None;
    CinnabarBadges => "show_cinnabar_badges", toggle("Show Cinnabar badges", true),
        [(SettingPanel::GeneralNetwork, 1)], [], None, None;
    AutoUpdateEnabled => "auto_update_enabled", toggle("Check for updates automatically", super::super::updates::Preferences::DEFAULT.checks),
        [(SettingPanel::Updates, 1)], [], None, None;
    InstallUpdatesOnQuit => "install_updates_on_quit", toggle("Install updates when I quit", super::super::updates::Preferences::DEFAULT.install_on_quit),
        [(SettingPanel::Updates, 2)], [], None, None;
    UpdateChannel => "update_channel", dropdown("Update channel", UPDATE_CHANNEL_CHOICES, 0),
        [(SettingPanel::Updates, 0)], [], None, None;
    ModUpdateChecks => "mod_update_checks", toggle("Check for mod updates", true),
        [(SettingPanel::ModUpdates, 0)], [], None, None;
    ModAutoUpdate => "mod_auto_update", toggle("Install mod updates automatically", true),
        [(SettingPanel::ModUpdates, 1)], [], None, None;
    FilterProfanity => "filter_profanity", toggle("options.filterProfanity", false),
        [(SettingPanel::General, 0)], [], None, Some("options.filterProfanity.name");
    PauseMenuOnFocusLost => "pause_menu_on_focus_lost", toggle("options.pauseMenuOnFocusLost", false),
        [(SettingPanel::GeneralPause, 0)], [], None, None;
    RecordReplays => "record_replays", toggle("Background recording", false),
        [(SettingPanel::Replays, 0)], [], None, None;
    CopyCoordinateUi => "copy_coordinate_ui", toggle("options.copyCoordinateUI", false),
        [(SettingPanel::CreatorCoordinates, 0)], [], None, Some("options.copyCoordinateUI.name");
    GuiAccessibilityScaling => "gui_accessibility_scaling", toggle("options.gui.accessibility.scaling", false),
        [(SettingPanel::AccessibilityUi, 3), (SettingPanel::VideoHud, 1)], [SettingsGroup::Video, SettingsGroup::Accessibility], None, Some("options.guiAccessibilityScaling.name");
    HideChat => "hide_chat", toggle("chat.settings.muteAll", false),
        [(SettingPanel::Chat, 0)], [SettingsGroup::Chat], None, None;
    ToggleEmoteChat => "toggle_emote_chat", toggle("chat.settings.muteEmotes", false),
        [(SettingPanel::Chat, 10)], [SettingsGroup::Chat], None, None;
    ToggleTts => "toggle_tts", toggle("chat.settings.tts", false),
        [(SettingPanel::Chat, 11)], [SettingsGroup::Chat], None, None;
    ChatColor => "chat_color", dropdown("chat.settings.chatColor", super::chat::CHAT_COLORS, 0),
        [(SettingPanel::Chat, 7)], [SettingsGroup::Chat], None, None;
    MentionsColor => "mentions_color", dropdown("chat.settings.mentionsColor", super::chat::MENTIONS_COLORS, 5),
        [(SettingPanel::Chat, 8)], [SettingsGroup::Chat], None, None;
    MentionsTarget => "mentions_target", dropdown("chat.settings.mentionsTarget", super::chat::MENTIONS_TARGETS, 1),
        [(SettingPanel::Chat, 9)], [SettingsGroup::Chat], None, None;
    ChatFontSize => "chat_font_size", slider("chat.settings.fontSize", 5, 20, 10),
        [(SettingPanel::Chat, 2)], [SettingsGroup::Chat], None, None;
    ChatLineSpacing => "chat_line_spacing", slider("chat.settings.lineSpacing", 0, 100, 0),
        [(SettingPanel::Chat, 3)], [SettingsGroup::Chat], None, None;
    AlwaysSprint => "always_sprint", toggle("Always Sprint", false),
        [(SettingPanel::Keyboard, 3)], [], None, None;
    MouseWheelHotbarScrolling => "mouse_wheel_hotbar_scrolling", toggle("mouse_wheel_hotbar_scrolling", ui::DEFAULT_MOUSE_WHEEL_HOTBAR_SCROLLING),
        [(SettingPanel::Keyboard, 4)], [], None, None;
    ShowExactServerPing => "show_exact_server_ping", toggle("options.showExactServerPing", false),
        [(SettingPanel::VideoHud, 7)], [SettingsGroup::Video], None, None;
    OreuiDarkMode => "oreui_dark_mode", toggle("options.oreuiDarkMode", false),
        [(SettingPanel::Appearance, 0)], [SettingsGroup::Video], None, None;
    F5SelfVisuals => "f5_self_visuals", toggle("options.f5SelfVisuals", false),
        [(SettingPanel::Appearance, 4)], [SettingsGroup::Video], None, Some("options.f5SelfVisuals.name");
    ShowOtherPlayerCosmetics => "show_other_player_cosmetics", toggle("options.showOtherPlayerCosmetics", ui::DEFAULT_SHOW_OTHER_PLAYER_COSMETICS),
        [(SettingPanel::Appearance, 5)], [SettingsGroup::Video], None, None;
    DiscordPresence => "discord_presence", toggle("Discord Rich Presence", true),
        [(SettingPanel::Discord, 0)], [SettingsGroup::Discord], None, Some("discord.settings.enabled");
    DiscordServerDetails => "discord_server_details", toggle("discord.settings.serverDetails", true),
        [(SettingPanel::DiscordDetails, 0)], [SettingsGroup::Discord], None, None;
    DiscordPartySize => "discord_party_size", toggle("discord.settings.partySize", true),
        [(SettingPanel::DiscordDetails, 1)], [SettingsGroup::Discord], None, None;
    DiscordAllowJoins => "discord_allow_joins", toggle("discord.settings.allowJoins", true),
        [(SettingPanel::DiscordDetails, 2)], [SettingsGroup::Discord], None, None;
    DiscordTimestamp => "discord_timestamp", toggle("discord.settings.timestamp", true),
        [(SettingPanel::DiscordDetails, 3)], [SettingsGroup::Discord], None, None;
    NativeSkyboxOffset => "native_skybox_offset", toggle("Bedrock Skybox Vertical Offset", assets::DEFAULT_NATIVE_SKYBOX_OFFSET),
        [(SettingPanel::VideoClouds, 4)], [SettingsGroup::Video], None, None;
    ShowCustomItemModels => "show_custom_item_models", toggle("Custom 3D Item Models", ui::DEFAULT_SHOW_CUSTOM_ITEM_MODELS),
        [(SettingPanel::Appearance, 3)], [SettingsGroup::Video], None, None;
    FullScreen => "full_screen", host("options.fullscreen"),
        [(SettingPanel::VideoDisplay, 0)], [SettingsGroup::Video], None, None;
    GuiScale => "gui_scale", host("options.guiScale.optionName"),
        [(SettingPanel::AccessibilityUi, 2), (SettingPanel::VideoHud, 0)], [SettingsGroup::Video, SettingsGroup::Accessibility], None, None;
    RenderResolution => "render_resolution", slider("Render Resolution", ui::MIN_RENDER_SCALE_PERCENT as i32, ui::MAX_RENDER_SCALE_PERCENT as i32, ui::DEFAULT_RENDER_SCALE_PERCENT as i32),
        [(SettingPanel::VideoPerformance, 6)], [SettingsGroup::Video], None, None;
    Upscaling => "render_scale_sharpen", dropdown("Upscaling", UPSCALING_CHOICES, render_api::UpscalingMode::DEFAULT as i32),
        [(SettingPanel::VideoPerformance, 7)], [SettingsGroup::Video], None, None;
    DynamicResolution => "dynamic_resolution", toggle("Dynamic Resolution", false),
        [(SettingPanel::VideoPerformance, 8)], [SettingsGroup::Video], None, None;
    DynamicLights => "dynamic_lights", toggle("Dynamic Lights", false),
        [(SettingPanel::VideoGraphics, 5)], [SettingsGroup::Video], None, None;
    GraphicsApi => "graphics_api", dropdown("Graphics API", super::graphics_api::CHOICES, 0),
        [(SettingPanel::VideoRenderer, 0)], [SettingsGroup::Video], None, None;
    VerboseLogging => "verbose_logging", toggle("Verbose logging", false),
        [(SettingPanel::GeneralAdvanced, 0)], [], None, None;
    RecordNetworkSession => "record_network_session", toggle("Record network session", false),
        [(SettingPanel::GeneralAdvanced, 1)], [], None, None;
    TouchControlMode => "touch_control_mode", dropdown("options.controlMode.name", super::touch_control_mode::TOUCH_CONTROL_MODE_CHOICES, super::touch_control_mode::DEFAULT_TOUCH_CONTROL_MODE),
        [(SettingPanel::Touch, 0)], [], None, None;
    TouchSensitivity => "touch_sensitivity", slider("Touch sensitivity", 0, 100, 50),
        [(SettingPanel::Touch, 1)], [], None, None;
    TouchControlsOpacity => "touch_controls_opacity", slider("Touch Controls Opacity", ui::MIN_TOUCH_CONTROLS_OPACITY_PERCENT as i32, ui::MAX_TOUCH_CONTROLS_OPACITY_PERCENT as i32, ui::DEFAULT_TOUCH_CONTROLS_OPACITY_PERCENT as i32),
        [(SettingPanel::Touch, 2)], [], None, None;
    NametagBackgroundOpacity => "nametag_background_opacity", slider("options.nametagBackgroundOpacity", 0, 100, 25),
        [(SettingPanel::VideoCrosshair, 4)], [SettingsGroup::Video], None, None;
    CustomPackHotbar => "custom_pack_hotbar", toggle("Resource Pack Hotbar", true),
        [(SettingPanel::GlobalResources, 0)], [], None, None;
    BorderlessFullscreen => "borderless_fullscreen", toggle("options.borderlessFullscreen", false),
        [(SettingPanel::VideoDisplay, 1)], [SettingsGroup::Video], None, None;
    OpenPlainInventory => "open_plain_inventory", toggle("Open Plain Inventory", false),
        [(SettingPanel::AccessibilityGameplay, 5)], [SettingsGroup::Accessibility], None, None;
    TouchAutoJump => "touch_auto_jump", toggle("Auto-jump", false),
        [(SettingPanel::Touch, 5)], [], None, None;
    TouchToggleSprint => "touch_toggle_sprint", toggle("Tap to toggle sprint", false),
        [(SettingPanel::Touch, 3)], [], None, None;
    TouchToggleSneak => "touch_toggle_sneak", toggle("Tap to toggle crouch", false),
        [(SettingPanel::Touch, 4)], [], None, None;
    RenderFog => "render_fog", toggle("options.renderFog", true),
        [(SettingPanel::VideoClouds, 5)], [SettingsGroup::Video], None, None;
    GyroPreset => "gyro_preset", dropdown("Aim preset", super::gyro::PRESETS, 0),
        [(SettingPanel::Gyro, 0)], [SettingsGroup::Controls], None, None;
    GyroActivation => "gyro_activation", dropdown("Activation", super::gyro::ACTIVATION, 0),
        [(SettingPanel::Gyro, 1)], [SettingsGroup::Controls], None, None;
    GyroSpace => "gyro_space", dropdown("Space", super::gyro::SPACES, 0),
        [(SettingPanel::Gyro, 2)], [SettingsGroup::Controls], None, None;
    GyroSensitivity => "gyro_sensitivity", stepped_slider("Horizontal sensitivity (RWS)", 25, 1000, (semantic_input::GyroSettings::DEFAULT.sensitivity*100.) as i32, 5),
        [(SettingPanel::Gyro, 3)], [SettingsGroup::Controls], None, None;
    GyroVertical => "gyro_vertical", slider("Vertical scale", 25, 150, (semantic_input::GyroSettings::DEFAULT.vertical_scale*100.) as i32),
        [(SettingPanel::Gyro, 4)], [SettingsGroup::Controls], None, None;
    GyroInvertX => "gyro_invert_x", toggle("Invert X", false),
        [(SettingPanel::Gyro, 5)], [SettingsGroup::Controls], None, None;
    GyroInvertY => "gyro_invert_y", toggle("Invert Y", false),
        [(SettingPanel::Gyro, 6)], [SettingsGroup::Controls], None, None;
    GyroTightening => "gyro_tightening", slider("Steady hand tightening", 0, 50, (semantic_input::GyroSettings::DEFAULT.tightening_deg_s*10.) as i32),
        [(SettingPanel::Gyro, 7)], [SettingsGroup::Controls], None, None;
    GyroSmoothing => "gyro_smoothing", slider("Smoothing", 0, 40, semantic_input::GyroSettings::DEFAULT.smoothing_ms as i32),
        [(SettingPanel::Gyro, 8)], [SettingsGroup::Controls], None, None;
    GyroAcceleration => "gyro_acceleration", slider("Acceleration", 100, 300, (semantic_input::GyroSettings::DEFAULT.accel_max*100.) as i32),
        [(SettingPanel::Gyro, 9)], [SettingsGroup::Controls], None, None;
    GyroConflict => "gyro_conflict", dropdown("Touch look conflict", super::gyro::CONFLICT, 0),
        [(SettingPanel::Gyro, 10)], [SettingsGroup::Controls], None, None;
    GyroPause => "gyro_pause", toggle("Show touch pause / ratchet button", true),
        [(SettingPanel::Gyro, 11)], [SettingsGroup::Controls], None, None;

}

impl super::SettingsOptions {
    /// Saves a choice snapped to its declared range and returns whether the saved choice changed.
    /// A choice equal to the current default is saved too, so it outlives a change of default.
    pub fn set(&mut self, index: usize, value: i32) -> bool {
        let changed = self.store_value(index, value);
        changed | self.update_gyro_preset(index, changed)
    }

    /// Applies registry bounds without interpreting persisted rows as interactive edits.
    pub(super) fn store_value(&mut self, index: usize, value: i32) -> bool {
        let Some(definition) = SETTINGS_OPTIONS.get(index) else {
            return false;
        };
        if matches!(definition.kind, SettingKind::Host) {
            return false;
        }
        let value = value.clamp(definition.min, definition.max);
        let value = definition.min + ((value - definition.min) / definition.step) * definition.step;
        let value = if definition.id == SettingId::Msaa {
            self.anti_aliasing_support
                .counts()
                .min_by_key(|samples| samples.abs_diff(value as u32))
                .unwrap_or(1) as i32
        } else {
            value
        };
        let changed = self.values.insert(definition.name.to_owned(), value) != Some(value);
        if definition.id == SettingId::GraphicsApi {
            self.graphics_api_revision = self.graphics_api_revision.wrapping_add(1);
            return true;
        }
        changed
    }
}
