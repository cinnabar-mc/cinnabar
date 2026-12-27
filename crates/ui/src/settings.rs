use render_api::{DevicePlatform, FrameRateLimit, HardwareTier, VrrPreference};
use semantic_input::{ControlSettings, PerspectiveMode};

#[path = "settings/view_bobbing.rs"]
mod view_bobbing;
pub use view_bobbing::ViewBobbing;

pub const CURRENT_SETTINGS_SCHEMA: u32 = 2;
pub const DEFAULT_OUTLINE_SELECTION: bool = true;
pub const DEFAULT_SWORD_BLOCKING: bool = true;
/// Server-pack held models are enabled until the player chooses item icons.
pub const DEFAULT_SHOW_CUSTOM_ITEM_MODELS: bool = true;
/// Other players' catalog cosmetics are visible until the player opts out.
pub const DEFAULT_SHOW_OTHER_PLAYER_COSMETICS: bool = true;
/// Mouse-wheel hotbar cycling is on until the player opts out.
pub const DEFAULT_MOUSE_WHEEL_HOTBAR_SCROLLING: bool = true;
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
/// This platform's highest starting world resolution, used until the device and window are known.
pub const DEFAULT_RENDER_SCALE_PERCENT: u8 = platform_render_scale_percent(DevicePlatform::CURRENT);
/// Lowest recommended world resolution: FSR1 is made for at most 2x upscaling per dimension.
pub const MIN_RECOMMENDED_RENDER_SCALE_PERCENT: u8 = 50;
/// Recommendations from here up use native resolution: upscaling would cost more than it saves.
const NATIVE_RENDER_SCALE_THRESHOLD_PERCENT: u8 = 95;
const RECOMMENDED_RENDER_SCALE_STEP: f64 = 5.0;

/// The highest world resolution a platform starts with.
const fn platform_render_scale_percent(platform: DevicePlatform) -> u8 {
    match platform {
        DevicePlatform::Android => 75,
        DevicePlatform::Computer | DevicePlatform::Ios => MAX_RENDER_SCALE_PERCENT,
    }
}

/// The starting world resolution that keeps a window of `size` physical pixels near the tier's
/// pixel budget. An empty window gives the platform's starting value.
#[must_use]
pub fn recommended_render_scale_percent(
    tier: HardwareTier,
    platform: DevicePlatform,
    size: [u32; 2],
) -> u8 {
    let ceiling = platform_render_scale_percent(platform);
    let pixels = u64::from(size[0]) * u64::from(size[1]);
    let Some(budget) = tier
        .world_pixel_budget()
        .filter(|budget| u64::from(*budget) < pixels)
    else {
        return ceiling;
    };
    let exact = 100.0 * (f64::from(budget) / pixels as f64).sqrt();
    let step = RECOMMENDED_RENDER_SCALE_STEP;
    let snapped = ((exact / step).round() * step) as u8;
    let percent = if snapped >= NATIVE_RENDER_SCALE_THRESHOLD_PERCENT {
        MAX_RENDER_SCALE_PERCENT
    } else {
        snapped.max(MIN_RECOMMENDED_RENDER_SCALE_PERCENT)
    };
    percent.min(ceiling)
}

/// Lowest supported on-screen touch control opacity percentage.
pub const MIN_TOUCH_CONTROLS_OPACITY_PERCENT: u8 = 15;
/// Full on-screen touch control opacity percentage.
pub const MAX_TOUCH_CONTROLS_OPACITY_PERCENT: u8 = 100;
/// Default on-screen touch control opacity percentage, preserving full alpha.
pub const DEFAULT_TOUCH_CONTROLS_OPACITY_PERCENT: u8 = MAX_TOUCH_CONTROLS_OPACITY_PERCENT;
#[path = "settings/render_distance.rs"]
mod render_distance;
pub use render_distance::{
    MIN_RENDER_DISTANCE_CHUNKS, RenderDistanceDefaults, RenderDistanceDevice,
    device_view_distance_chunks,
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
    /// Enlarges the world to output resolution when it renders below that.
    pub upscaling: render_api::UpscalingMode,
    /// Lowers the world resolution below `render_scale_percent` while the GPU is overloaded.
    pub dynamic_resolution: bool,
    pub motion_blur: MotionBlurQuality,
    pub smaa_mode: SmaaMode,
    pub ui_scale: f32,
    pub render_distance_chunks: u8,
    pub chunk_occlusion_culling: bool,
    /// Draw distance of everything but players; never affects simulation or picks.
    pub entity_distance: render_api::EntityDistance,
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
    pub sword_blocking: bool,
    /// Attack swing, hurt, glint and view-bob rules.
    pub combat_visuals: render_api::CombatVisuals,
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
            upscaling: render_api::UpscalingMode::DEFAULT,
            dynamic_resolution: false,
            motion_blur: MotionBlurQuality::default(),
            smaa_mode: DEFAULT_SMAA_MODE,
            ui_scale: 1.0,
            render_distance_chunks: MIN_RENDER_DISTANCE_CHUNKS,
            chunk_occlusion_culling: render_api::DEFAULT_CHUNK_OCCLUSION_CULLING,
            entity_distance: render_api::EntityDistance::FULL,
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
            sword_blocking: DEFAULT_SWORD_BLOCKING,
            combat_visuals: render_api::DEFAULT_COMBAT_VISUALS,
            fancy_graphics: true,
            show_custom_item_models: DEFAULT_SHOW_CUSTOM_ITEM_MODELS,
            show_other_player_cosmetics: DEFAULT_SHOW_OTHER_PLAYER_COSMETICS,
            native_skybox_offset: assets::DEFAULT_NATIVE_SKYBOX_OFFSET,
            far_terrain: render_api::far_terrain::FarTerrainMode::DEFAULT,
            full_detail_distance_chunks: render_api::far_terrain::FULL_DETAIL_AUTO,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GameplaySettings {
    pub default_perspective: PerspectiveMode,
    /// Sprint key toggles a persistent sprint instead of requiring hold.
    pub toggle_sprint: bool,
    /// Automatically requests sprint while keyboard/mouse or touch forward movement is eligible.
    pub always_sprint: bool,
    /// Sneak key toggles a persistent sneak instead of requiring hold.
    pub toggle_sneak: bool,
    /// Mouse wheel cycles hotbar slots while gameplay owns input.
    pub mouse_wheel_hotbar_scrolling: bool,
    /// Tap the on-screen sprint button again to release it.
    pub touch_toggle_sprint: bool,
    /// Tap the on-screen crouch button again to stand up.
    pub touch_toggle_sneak: bool,
    /// How touch controls move and interact.
    pub touch_control_mode: semantic_input::TouchControlMode,
    /// Opacity of on-screen touch controls as a percentage.
    pub touch_controls_opacity: u8,
}

impl Default for GameplaySettings {
    fn default() -> Self {
        Self {
            default_perspective: PerspectiveMode::default(),
            toggle_sprint: false,
            always_sprint: false,
            toggle_sneak: false,
            mouse_wheel_hotbar_scrolling: DEFAULT_MOUSE_WHEEL_HOTBAR_SCROLLING,
            touch_toggle_sprint: false,
            touch_toggle_sneak: false,
            touch_control_mode: semantic_input::TouchControlMode::default(),
            touch_controls_opacity: DEFAULT_TOUCH_CONTROLS_OPACITY_PERCENT,
        }
    }
}

/// World rendering path. `ShaderPack` is an opt-in custom look that never counts toward vanilla
/// parity.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum RenderMode {
    #[default]
    Vanilla,
    /// The selected Java (OptiFine/Iris) shader pack.
    ShaderPack,
}

impl RenderMode {
    /// Every mode, in settings order.
    pub const ALL: [Self; 2] = [Self::Vanilla, Self::ShaderPack];

    #[must_use]
    /// Stable persisted spelling of this mode.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vanilla => "vanilla",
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
    fn sword_blocking_defaults_on() {
        assert!(UserSettings::default().video.sword_blocking);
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
        assert_eq!(RenderMode::parse(" VANILLA "), Some(RenderMode::Vanilla));
        assert_eq!(
            RenderMode::parse("ShaderPack"),
            Some(RenderMode::ShaderPack)
        );
        assert_eq!(RenderMode::parse("shaders"), None);
    }
}

#[cfg(test)]
mod render_scale_tests {
    use super::*;
    use DevicePlatform::{Android, Computer, Ios};
    use HardwareTier::{High, Low, Mid};

    /// Common displays land near each tier's pixel budget without crossing the floor or ceiling.
    #[test]
    fn recommended_resolution_matches_real_displays() {
        for (size, low, mid) in [
            ([1280, 720], 100, 100),
            ([1920, 1080], 100, 100),
            ([1920, 1200], 100, 100),
            ([2560, 1440], 75, 100),
            ([2560, 1600], 70, 100),
            ([2560, 1664], 70, 100),
            ([3024, 1964], 60, 80),
            ([3840, 2160], 50, 65),
            ([5120, 2880], 50, 50),
            ([7680, 4320], 50, 50),
        ] {
            for platform in [Computer, Ios] {
                for (tier, expected) in [(Low, low), (Mid, mid), (High, 100)] {
                    assert_eq!(
                        recommended_render_scale_percent(tier, platform, size),
                        expected,
                        "{tier:?} {platform:?} {size:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn android_recommendations_never_exceed_the_platform_default() {
        for (size, expected) in [
            ([720, 1600], 75),
            ([1080, 2400], 75),
            ([1440, 3200], 65),
            ([3200, 1440], 65),
        ] {
            assert_eq!(
                recommended_render_scale_percent(Low, Android, size),
                expected,
                "{size:?}"
            );
        }
        assert_eq!(
            recommended_render_scale_percent(High, Android, [1440, 3200]),
            75
        );
    }

    #[test]
    fn degenerate_windows_use_the_platform_default_or_the_floor() {
        for tier in [Low, Mid, High] {
            for size in [[0, 0], [0, 1080], [3840, 0], [1, 1]] {
                assert_eq!(recommended_render_scale_percent(tier, Computer, size), 100);
                assert_eq!(recommended_render_scale_percent(tier, Android, size), 75);
            }
        }
        let largest = [u32::MAX; 2];
        assert_eq!(recommended_render_scale_percent(Low, Computer, largest), 50);
        assert_eq!(
            recommended_render_scale_percent(High, Computer, largest),
            100
        );
    }

    /// Growing a window must never raise its percentage, or a resize could oscillate.
    #[test]
    fn recommendations_fall_in_five_percent_steps_as_windows_grow() {
        for tier in [Low, Mid] {
            let mut previous = MAX_RENDER_SCALE_PERCENT;
            for width in (640..=8192).step_by(16) {
                let percent =
                    recommended_render_scale_percent(tier, Computer, [width, width * 9 / 16]);
                assert!(percent <= previous, "{tier:?} {width}");
                assert_eq!(percent % 5, 0);
                assert!(percent == 100 || (50..=90).contains(&percent));
                previous = percent;
            }
            assert_eq!(previous, 50);
        }
    }

    #[test]
    fn unsaved_settings_start_at_this_platforms_default() {
        assert_eq!(
            UserSettings::default().video.render_scale_percent,
            platform_render_scale_percent(DevicePlatform::CURRENT)
        );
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
