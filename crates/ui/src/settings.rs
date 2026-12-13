use render_api::{FrameRateLimit, VrrPreference};
use semantic_input::{ControlSettings, PerspectiveMode};

#[path = "settings/view_bobbing.rs"]
mod view_bobbing;
pub use view_bobbing::ViewBobbing;

pub const CURRENT_SETTINGS_SCHEMA: u32 = 2;
pub const DEFAULT_OUTLINE_SELECTION: bool = true;
/// Server-pack held models are enabled until the player chooses item icons.
pub const DEFAULT_SHOW_CUSTOM_ITEM_MODELS: bool = true;
/// Other players' catalog cosmetics are visible until the player opts out.
pub const DEFAULT_SHOW_OTHER_PLAYER_COSMETICS: bool = true;
/// Default and slider bounds for the field-of-view option, in degrees.
pub const DEFAULT_FOV_DEGREES: i32 = 60;
pub const MIN_FOV_DEGREES: i32 = 30;
pub const MAX_FOV_DEGREES: i32 = 130;

/// Whether this build runs on a platform Bedrock classifies as Mobile.
const MOBILE_PLATFORM: bool = cfg!(any(target_os = "android", target_os = "ios"));
/// Coverage samples per pixel this platform starts with.
pub const DEFAULT_ANTI_ALIASING_SAMPLES: u32 = default_anti_aliasing_samples(MOBILE_PLATFORM);

/// Bedrock's starting coverage samples: one (off) on Mobile platforms, two on desktop and
/// console platforms.
const fn default_anti_aliasing_samples(mobile: bool) -> u32 {
    if mobile { 1 } else { 2 }
}

/// Lowest supported world-rendering resolution relative to the output.
pub const MIN_RENDER_SCALE_PERCENT: u8 = 10;
/// Native world-rendering resolution relative to the output.
pub const MAX_RENDER_SCALE_PERCENT: u8 = 100;
/// RCAS sharpening is enabled when reconstructing a reduced world image.
pub const DEFAULT_RENDER_SCALE_SHARPEN: bool = true;
/// FSR1 RCAS sharpness in stops, where zero is strongest and each stop halves strength.
pub const FSR_SHARPNESS_STOPS: f32 = 0.2;
/// Reduced world resolution on Android so mobile GPUs sustain frame rate while menus and the
/// HUD stay at native output resolution.
const ANDROID_DEFAULT_RENDER_SCALE_PERCENT: u8 = 75;

const fn default_render_scale_percent(android: bool) -> u8 {
    if android {
        ANDROID_DEFAULT_RENDER_SCALE_PERCENT
    } else {
        MAX_RENDER_SCALE_PERCENT
    }
}

/// Native world resolution remains the default on desktop; Android defaults to 75% while menus
/// and the HUD stay at output resolution.
#[cfg(target_os = "android")]
pub const DEFAULT_RENDER_SCALE_PERCENT: u8 = default_render_scale_percent(true);
/// Native world resolution remains the default; menus and the HUD stay at output resolution.
#[cfg(not(target_os = "android"))]
pub const DEFAULT_RENDER_SCALE_PERCENT: u8 = default_render_scale_percent(false);
#[path = "settings/render_distance.rs"]
mod render_distance;
pub use render_distance::{
    MIN_RENDER_DISTANCE_CHUNKS, RenderDistanceDefaults, RenderDistanceDevice,
};
/// Sample counts represented by the rendering backend's camera settings.
pub const ANTI_ALIASING_SAMPLE_COUNTS: [u32; 4] = [1, 2, 4, 8];

/// Spatial silhouette smoothing is an opt-in addition to vanilla's MSAA setting.
pub const DEFAULT_SMAA_MODE: SmaaMode = SmaaMode::Off;

/// Motion blur exposure is fixed to this reference rate, independent of rendering cadence.
pub const MOTION_BLUR_REFERENCE_FPS: f32 = 60.0;

/// Optional camera-only exposure presets; vanilla rendering leaves this disabled.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum MotionBlurQuality {
    #[default]
    Off,
    Low,
    Medium,
    High,
}

impl MotionBlurQuality {
    pub const ALL: [Self; 4] = [Self::Off, Self::Low, Self::Medium, Self::High];

    pub const fn index(self) -> i32 {
        self as i32
    }

    /// Unknown indices keep the optional effect disabled.
    pub const fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Low,
            2 => Self::Medium,
            3 => Self::High,
            _ => Self::Off,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }

    pub const fn shutter_angle_degrees(self) -> f32 {
        match self {
            Self::Off => 0.0,
            Self::Low => 90.0,
            Self::Medium => 180.0,
            Self::High => 270.0,
        }
    }

    /// Total color samples, including the center pixel.
    pub const fn sample_count(self) -> u32 {
        match self {
            Self::Off => 0,
            Self::Low => 5,
            Self::Medium => 9,
            Self::High => 13,
        }
    }
}

/// Spatial SMAA can run alone or alongside multisample coverage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i32)]
pub enum SmaaMode {
    Off = 0,
    Smaa = 1,
}

impl Default for SmaaMode {
    /// Uses the shared preference also used by saved Video settings.
    fn default() -> Self {
        DEFAULT_SMAA_MODE
    }
}

impl SmaaMode {
    /// Labels shared by every Video settings host.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Smaa => "SMAA",
        }
    }

    /// Decodes the validated integral setting without enabling unknown modes.
    pub const fn from_value(value: i32) -> Self {
        if value == Self::Smaa as i32 {
            Self::Smaa
        } else {
            Self::Off
        }
    }
}

/// The intersection of color and depth sample counts supported by the active device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AntiAliasingSupport(u32);

impl Default for AntiAliasingSupport {
    fn default() -> Self {
        Self::from_counts(ANTI_ALIASING_SAMPLE_COUNTS)
    }
}

impl AntiAliasingSupport {
    /// Always retains single sampling and drops counts the camera cannot represent.
    pub fn from_counts(counts: impl IntoIterator<Item = u32>) -> Self {
        Self(counts.into_iter().fold(1, |mask, count| {
            mask | if ANTI_ALIASING_SAMPLE_COUNTS.contains(&count) {
                count
            } else {
                0
            }
        }))
    }

    /// Lists supported slider stops in increasing quality order.
    pub fn counts(self) -> impl DoubleEndedIterator<Item = u32> {
        ANTI_ALIASING_SAMPLE_COUNTS
            .into_iter()
            .filter(move |count| self.0 & count != 0)
    }

    /// Keeps a saved preference within the device's supported sample counts.
    pub fn select(self, requested: u32) -> u32 {
        self.counts()
            .rev()
            .find(|count| *count <= requested)
            .unwrap_or(1)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UserSettings {
    pub schema_version: u32,
    pub controls: ControlSettings,
    pub video: VideoSettings,
    pub gameplay: GameplaySettings,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SETTINGS_SCHEMA,
            controls: ControlSettings::default(),
            video: VideoSettings::default(),
            gameplay: GameplaySettings::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VideoSettings {
    pub horizontal_fov_degrees: f32,
    pub fullscreen: bool,
    pub frame_rate_limit: FrameRateLimit,
    pub vsync: render_api::VsyncMode,
    pub vrr: VrrPreference,
    pub anti_aliasing_samples: u32,
    /// World resolution relative to the output; menus and the HUD stay at output resolution.
    pub render_scale_percent: u8,
    /// Applies RCAS sharpening after FSR1 world upscaling.
    pub render_scale_sharpen: bool,
    pub motion_blur: MotionBlurQuality,
    pub smaa_mode: SmaaMode,
    pub ui_scale: f32,
    pub render_distance_chunks: u8,
    pub chunk_occlusion_culling: bool,
    pub brightness: f32,
    pub render_mode: RenderMode,
    /// File or folder name of the selected Java shader pack inside the shader-pack
    /// directory; drawn only while `render_mode` is [`RenderMode::ShaderPack`].
    pub shader_pack: Option<String>,
    /// Scales speed-driven FOV changes, `0..=1`.
    pub fov_effects_scale: f32,
    /// Scales portal and nausea distortion, `0..=1`.
    pub distortion_scale: f32,
    pub view_bobbing: ViewBobbing,
    pub cinematic_camera: bool,
    pub camera_shake: bool,
    pub outline_selection: bool,
    pub damage_bob: f32,
    /// Java Edition 1.7 player animations instead of vanilla Bedrock's.
    pub java_animations: bool,
    /// Bedrock's Fancy Graphics: server packs load `materials/fancy.json` as their entity
    /// material list, and `materials/sad.json` with it off.
    pub fancy_graphics: bool,
    /// Draws server-pack custom held-item models instead of their ordinary item icons.
    pub show_custom_item_models: bool,
    /// Draws other players' catalog cosmetics and their effects.
    pub show_other_player_cosmetics: bool,
    /// Preserves Bedrock skybox placement; disabling it centers the cube.
    pub native_skybox_offset: bool,
    /// When to draw cached terrain past the render distance.
    pub far_terrain: render_api::far_terrain::FarTerrainMode,
    /// Chunks meshed in full detail, or `render_api::far_terrain::FULL_DETAIL_AUTO`.
    pub full_detail_distance_chunks: u32,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            horizontal_fov_degrees: DEFAULT_FOV_DEGREES as f32,
            fullscreen: false,
            frame_rate_limit: FrameRateLimit::default(),
            vsync: render_api::VsyncMode::DEFAULT,
            vrr: VrrPreference::Automatic,
            anti_aliasing_samples: DEFAULT_ANTI_ALIASING_SAMPLES,
            render_scale_percent: DEFAULT_RENDER_SCALE_PERCENT,
            render_scale_sharpen: DEFAULT_RENDER_SCALE_SHARPEN,
            motion_blur: MotionBlurQuality::default(),
            smaa_mode: DEFAULT_SMAA_MODE,
            ui_scale: 1.0,
            render_distance_chunks: MIN_RENDER_DISTANCE_CHUNKS,
            chunk_occlusion_culling: render_api::DEFAULT_CHUNK_OCCLUSION_CULLING,
            brightness: 0.5,
            render_mode: RenderMode::Vanilla,
            shader_pack: None,
            fov_effects_scale: 1.0,
            distortion_scale: 1.0,
            view_bobbing: ViewBobbing::default(),
            cinematic_camera: false,
            camera_shake: true,
            outline_selection: DEFAULT_OUTLINE_SELECTION,
            damage_bob: 1.0,
            java_animations: false,
            fancy_graphics: true,
            show_custom_item_models: DEFAULT_SHOW_CUSTOM_ITEM_MODELS,
            show_other_player_cosmetics: DEFAULT_SHOW_OTHER_PLAYER_COSMETICS,
            native_skybox_offset: assets::DEFAULT_NATIVE_SKYBOX_OFFSET,
            // Far terrain has no setting while it is disabled.
            far_terrain: render_api::far_terrain::FarTerrainMode::Off,
            full_detail_distance_chunks: render_api::far_terrain::FULL_DETAIL_AUTO,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GameplaySettings {
    pub default_perspective: PerspectiveMode,
    /// Sprint key toggles a persistent sprint instead of requiring hold.
    pub toggle_sprint: bool,
    /// Automatically requests sprint while keyboard/mouse or touch forward movement is eligible.
    pub always_sprint: bool,
    /// Sneak key toggles a persistent sneak instead of requiring hold.
    pub toggle_sneak: bool,
    /// How touch controls move and interact.
    pub touch_control_mode: semantic_input::TouchControlMode,
}

/// World rendering path. `Enhanced` and `ShaderPack` are opt-in custom looks that never
/// count toward vanilla parity.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum RenderMode {
    #[default]
    Vanilla,
    Enhanced,
    /// The selected Java (OptiFine/Iris) shader pack.
    ShaderPack,
}

impl RenderMode {
    /// Every mode, in settings order.
    pub const ALL: [Self; 3] = [Self::Vanilla, Self::Enhanced, Self::ShaderPack];

    #[must_use]
    /// Stable persisted spelling of this mode.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vanilla => "vanilla",
            Self::Enhanced => "enhanced",
            Self::ShaderPack => "shaderpack",
        }
    }

    /// Case-insensitive inverse of [`Self::as_str`].
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|mode| value.trim().eq_ignore_ascii_case(mode.as_str()))
    }

    #[must_use]
    /// The Enhanced switch: Enhanced turns it off to Vanilla; any other mode turns it on.
    pub const fn toggled(self) -> Self {
        match self {
            Self::Vanilla | Self::ShaderPack => Self::Enhanced,
            Self::Enhanced => Self::Vanilla,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RenderMode, UserSettings};

    #[test]
    fn vrr_defaults_to_automatic_detection() {
        assert_eq!(
            UserSettings::default().video.vrr,
            render_api::VrrPreference::Automatic
        );
    }

    #[test]
    fn default_block_selection_uses_an_outline() {
        assert!(UserSettings::default().video.outline_selection);
    }

    #[test]
    fn render_mode_defaults_to_vanilla_and_round_trips_its_text() {
        assert_eq!(RenderMode::default(), RenderMode::Vanilla);
        for mode in RenderMode::ALL {
            assert_eq!(RenderMode::parse(mode.as_str()), Some(mode));
        }
        for mode in [RenderMode::Vanilla, RenderMode::Enhanced] {
            assert_eq!(mode.toggled().toggled(), mode);
        }
        assert_eq!(RenderMode::ShaderPack.toggled(), RenderMode::Enhanced);
        assert_eq!(RenderMode::parse(" ENHANCED "), Some(RenderMode::Enhanced));
        assert_eq!(
            RenderMode::parse("ShaderPack"),
            Some(RenderMode::ShaderPack)
        );
        assert_eq!(RenderMode::parse("shaders"), None);
    }
}

#[cfg(test)]
mod antialiasing_tests {
    use super::*;

    /// Mobile platforms start without multisampling, while desktop keeps two samples.
    #[test]
    fn anti_aliasing_default_follows_the_platform_type() {
        assert_eq!(default_anti_aliasing_samples(true), 1);
        assert_eq!(default_anti_aliasing_samples(false), 2);
        assert_eq!(
            UserSettings::default().video.anti_aliasing_samples,
            default_anti_aliasing_samples(MOBILE_PLATFORM)
        );
    }

    /// Android defaults to 75% world render scale while desktop keeps 100% native resolution.
    #[test]
    fn render_scale_default_follows_the_platform_type() {
        assert_eq!(default_render_scale_percent(true), 75);
        assert_eq!(
            default_render_scale_percent(false),
            MAX_RENDER_SCALE_PERCENT
        );
        assert_eq!(
            UserSettings::default().video.render_scale_percent,
            DEFAULT_RENDER_SCALE_PERCENT
        );
    }

    #[test]
    fn spatial_antialiasing_defaults_off_and_round_trips_setting_values() {
        assert_eq!(UserSettings::default().video.smaa_mode, SmaaMode::Off);
        assert_eq!(DEFAULT_SMAA_MODE, SmaaMode::Off);
        for mode in [SmaaMode::Off, SmaaMode::Smaa] {
            assert_eq!(SmaaMode::from_value(mode as i32), mode);
        }
        assert_eq!(SmaaMode::from_value(-1), SmaaMode::Off);
        assert_eq!(SmaaMode::from_value(2), SmaaMode::Off);
    }

    #[test]
    fn antialiasing_support_keeps_only_usable_stops_and_falls_back_downward() {
        let support = AntiAliasingSupport::from_counts([0, 3, 4, 8, 16]);
        assert_eq!(support.counts().collect::<Vec<_>>(), [1, 4, 8]);
        assert_eq!(support.select(DEFAULT_ANTI_ALIASING_SAMPLES), 1);
        assert_eq!(support.select(7), 4);
        assert_eq!(support.select(32), 8);
        assert_eq!(AntiAliasingSupport::from_counts([]).select(0), 1);
    }
}

#[cfg(test)]
mod motion_blur_tests {
    use super::*;

    #[test]
    fn motion_blur_defaults_off_and_round_trips_every_preset() {
        assert_eq!(
            UserSettings::default().video.motion_blur,
            MotionBlurQuality::Off
        );
        assert_eq!(MotionBlurQuality::Off.shutter_angle_degrees(), 0.0);
        assert_eq!(MotionBlurQuality::Off.sample_count(), 0);
        for preset in MotionBlurQuality::ALL {
            assert_eq!(MotionBlurQuality::from_index(preset.index()), preset);
            if preset != MotionBlurQuality::Off {
                assert!(preset.shutter_angle_degrees() > 0.0);
                assert!(preset.shutter_angle_degrees() <= 360.0);
                assert!(preset.sample_count() > 1);
                assert_eq!(preset.sample_count() % 2, 1);
            }
        }
        assert_eq!(MotionBlurQuality::from_index(-1), MotionBlurQuality::Off);
        assert_eq!(
            MotionBlurQuality::from_index(i32::MAX),
            MotionBlurQuality::Off
        );
    }
}
