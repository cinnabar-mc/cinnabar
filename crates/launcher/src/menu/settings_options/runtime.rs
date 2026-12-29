//! Converts stored values into the existing subsystem settings.
use std::num::NonZeroU16;

use super::SettingId;
use super::{
    ANIMATIONS_OPTION, FRAME_RATE_UNLIMITED, MOTION_BLUR_OPTION, MOUSE_SENSITIVITY_OPTION,
    SMAA_OPTION, SettingsOptions,
};
use render_api::FrameRateLimit;
use semantic_input::PerspectiveMode;

/// The selected FPS cap, or Unlimited for a value outside the fixed-cap range.
#[must_use]
pub fn frame_rate_limit(value: i32) -> FrameRateLimit {
    match value {
        FRAME_RATE_UNLIMITED.. => FrameRateLimit::Unlimited,
        fixed => u16::try_from(fixed)
            .ok()
            .and_then(NonZeroU16::new)
            .map_or(FrameRateLimit::Unlimited, FrameRateLimit::Fixed),
    }
}

/// A numeric cap or localized Unlimited with the active VSync constraint.
pub fn frame_rate_label(value: i32, vsync: bool, translate: &dyn Fn(&str) -> String) -> String {
    match frame_rate_limit(value) {
        FrameRateLimit::Unlimited => {
            let label = translate("options.framerateLimit.max");
            if vsync {
                format!("{label} (VSync)")
            } else {
                label
            }
        }
        FrameRateLimit::Fixed(fps) => fps.to_string(),
    }
}

/// Formats the automatic full-detail radius or a localized chunk distance.
pub fn full_detail_label(value: i32, chunks: &dyn Fn(i32) -> String) -> String {
    if value == render_api::far_terrain::FULL_DETAIL_AUTO as i32 {
        "Auto".to_owned()
    } else {
        chunks(value)
    }
}

impl SettingsOptions {
    /// The player's choice before any launch override.
    pub fn vsync(&self) -> render_api::VsyncMode {
        render_api::VsyncMode::from_value(self.value(SettingId::Vsync))
    }

    /// Before schema 4 the fixed caps ended at 240, so any higher saved value meant Unlimited.
    pub(super) fn keep_unlimited_frame_rate(&mut self) {
        const OLD_MAX_FIXED_FRAME_RATE: i32 = 240;
        if let Some(value) = self.values.get_mut(SettingId::MaxFramerate.name())
            && *value > OLD_MAX_FIXED_FRAME_RATE
        {
            *value = FRAME_RATE_UNLIMITED;
        }
    }

    /// Builds the existing subsystem settings from the controller's saved values.
    pub fn user_settings(&self) -> ui::UserSettings {
        let mut settings = ui::UserSettings {
            controls: self.controls().unwrap_or_default(),
            ..Default::default()
        };
        settings.video.horizontal_fov_degrees = self.value(SettingId::FieldOfView) as f32;
        settings.video.brightness = self.value(SettingId::Gamma) as f32 / 100.0;
        settings.video.distortion_scale = self.value(SettingId::ScreenDistortion) as f32 / 100.0;
        settings.controls.gamepad_look_sensitivity =
            self.value(SettingId::ControllerSensitivity) as f32 / 100.0;
        settings.controls.touch_look_sensitivity = (self.value(SettingId::TouchSensitivity) as f32
            / SettingId::TouchSensitivity.definition().default as f32)
            .max(0.01);
        settings.controls.invert_gamepad_y = self.value(SettingId::ControllerInvertYAxis) != 0;
        settings.video.camera_shake = self.value(SettingId::CameraShake) != 0;
        settings.video.damage_bob = self.value(SettingId::DamageBob) as f32 / 100.0;
        settings.video.frame_rate_limit = frame_rate_limit(self.value(SettingId::MaxFramerate));
        settings.video.background_frame_rate_limit =
            frame_rate_limit(self.value(SettingId::BackgroundFramerate));
        settings.video.vsync = self.vsync();
        settings.video.vrr =
            render_api::VrrPreference::from_value(self.value(super::VRR_OPTION.id));
        settings.video.anti_aliasing_samples = self.value(SettingId::Msaa) as u32;
        settings.video.render_scale_percent = self.value(SettingId::RenderResolution) as u8;
        settings.video.upscaling =
            render_api::UpscalingMode::from_value(self.value(SettingId::Upscaling));
        settings.video.dynamic_resolution = self.value(SettingId::DynamicResolution) != 0;
        settings.video.motion_blur =
            ui::MotionBlurQuality::from_index(self.value(MOTION_BLUR_OPTION.id));
        settings.video.smaa_mode = ui::SmaaMode::from_value(self.value(SMAA_OPTION.id));
        // The single-sample path can reuse the world color target when no post effect
        // needs it. Override only this snapshot so disabling Fast Render restores all three.
        if self.value(SettingId::FastRender) != 0 {
            settings.video.anti_aliasing_samples = 1;
            settings.video.motion_blur = ui::MotionBlurQuality::Off;
            settings.video.smaa_mode = ui::SmaaMode::Off;
        }
        settings.video.fast_math = self.value(SettingId::FastMath) != 0;
        settings.video.particles = match self.value(SettingId::Particles) {
            1 => ui::ParticleDensity::Decreased,
            2 => ui::ParticleDensity::Minimal,
            3 => ui::ParticleDensity::Off,
            _ => ui::ParticleDensity::All,
        };
        settings.video.entity_shadows = self.value(SettingId::EntityShadows) != 0;
        settings.video.rain_snow = self.value(SettingId::RainSnow) != 0;
        settings.video.animated_textures = self.value(SettingId::AnimatedTextures) != 0;
        settings.video.render_distance_chunks = self.value(SettingId::RenderDistance) as u8;
        settings.video.far_terrain =
            render_api::far_terrain::FarTerrainMode::from_index(self.value(SettingId::FarTerrain));
        settings.video.full_detail_distance_chunks =
            self.value(SettingId::FullDetailDistance) as u32;
        settings.video.chunk_occlusion_culling = self.value(SettingId::ChunkOcclusionCulling) != 0;
        settings.video.entity_distance =
            render_api::EntityDistance::from_percent(self.value(SettingId::EntityDistance));
        settings.video.view_bobbing =
            ui::ViewBobbing::from_value(self.value(SettingId::ViewBobbing));
        // The Animations choices are Java 1.7, Bedrock 1.12, then Latest Bedrock.
        let animations = self.value(ANIMATIONS_OPTION.id);
        settings.video.java_animations = animations == 0;
        settings.video.combat_visuals = if animations == 2 {
            render_api::CombatVisuals::Modern
        } else {
            render_api::CombatVisuals::Legacy112
        };
        // The Graphics Mode choices are Simple, then Fancy.
        settings.video.fancy_graphics = self.value(SettingId::GraphicsMode) != 0;
        settings.video.show_custom_item_models = self.value(SettingId::ShowCustomItemModels) != 0;
        settings.video.show_other_player_cosmetics =
            self.value(SettingId::ShowOtherPlayerCosmetics) != 0;
        settings.video.native_skybox_offset =
            self.value(super::NATIVE_SKYBOX_OFFSET_OPTION.id) != 0;
        settings.video.outline_selection = self.value(SettingId::ClassicBoxSelection) != 0;
        settings.video.fov_effects_scale = self.value(SettingId::FieldOfViewToggle) as f32;
        settings.controls.mouse_sensitivity =
            self.value(MOUSE_SENSITIVITY_OPTION.id) as f32 / MOUSE_SENSITIVITY_OPTION.max as f32;
        settings.controls.invert_mouse_y = self.value(SettingId::KeyboardMouseInvertYAxis) != 0;
        settings.gameplay.touch_auto_jump = self.value(SettingId::TouchAutoJump) != 0;
        settings.gameplay.touch_toggle_sprint = self.value(SettingId::TouchToggleSprint) != 0;
        settings.gameplay.touch_toggle_sneak = self.value(SettingId::TouchToggleSneak) != 0;
        settings.gameplay.always_sprint = self.value(SettingId::AlwaysSprint) != 0;
        settings.gameplay.mouse_wheel_hotbar_scrolling =
            self.value(SettingId::MouseWheelHotbarScrolling) != 0;
        settings.gameplay.touch_controls_opacity =
            self.value(SettingId::TouchControlsOpacity) as u8;
        settings.gameplay.touch_control_mode = self.touch_control_mode();
        settings.gameplay.default_perspective = match self.value(SettingId::ThirdPerson) {
            1 => PerspectiveMode::ThirdPersonBack,
            2 => PerspectiveMode::ThirdPersonFront,
            _ => PerspectiveMode::FirstPerson,
        };
        settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_render_only_overrides_the_runtime_snapshot() {
        let mut options = SettingsOptions::default();
        options.set(SettingId::Msaa.index(), 4);
        options.set(SettingId::Smaa.index(), 1);
        options.set(SettingId::MotionBlur.index(), 2);
        let saved = options.user_settings().video;
        assert_eq!(saved.motion_blur, ui::MotionBlurQuality::Medium);
        assert_eq!(saved.smaa_mode, ui::SmaaMode::Smaa);
        options.set(SettingId::FastRender.index(), 1);
        let mut restored = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        let active = restored.user_settings().video;
        assert_eq!(active.anti_aliasing_samples, 1);
        assert_eq!(active.smaa_mode, ui::SmaaMode::Off);
        assert_eq!(active.motion_blur, ui::MotionBlurQuality::Off);
        restored.set(SettingId::FastRender.index(), 0);
        assert_eq!(restored.user_settings().video, saved);
    }

    #[test]
    fn lightweight_presets_use_visual_settings_and_balanced_restores_them() {
        use super::super::video_presets::VideoPreset;
        let mut options = SettingsOptions::default();
        let original = options.user_settings().video;
        options.apply_video_preset(VideoPreset::Minimum);
        let minimum = options.user_settings().video;
        assert!(minimum.fast_math && !minimum.entity_shadows && !minimum.rain_snow);
        assert_eq!(minimum.particles, ui::ParticleDensity::Minimal);
        assert!(!minimum.animated_textures);
        assert_eq!(options.value(SettingId::SunMoon), 0);
        assert_eq!(options.value(SettingId::RenderFog), 0);
        options.apply_video_preset(VideoPreset::Performance);
        let fast = options.user_settings().video;
        assert!(fast.fast_math && !fast.entity_shadows && fast.rain_snow);
        assert_eq!(fast.particles, ui::ParticleDensity::Decreased);
        options.apply_video_preset(VideoPreset::Balanced);
        assert_eq!(options.user_settings().video, original);
    }

    #[test]
    fn other_player_cosmetics_survive_save_and_reset() {
        let mut options = SettingsOptions::default();
        assert_eq!(
            options.user_settings().video.show_other_player_cosmetics,
            ui::VideoSettings::default().show_other_player_cosmetics
        );
        assert!(options.user_settings().video.show_other_player_cosmetics);
        assert!(options.set(SettingId::ShowOtherPlayerCosmetics.index(), 0));
        let mut restored = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        assert!(!restored.user_settings().video.show_other_player_cosmetics);
        restored.reset_group(super::super::SettingsGroup::Video);
        assert!(restored.user_settings().video.show_other_player_cosmetics);
    }

    #[test]
    fn chunk_culling_defaults_on_and_survives_save_and_reset() {
        let mut options = SettingsOptions::default();
        assert!(options.user_settings().video.chunk_occlusion_culling);
        assert!(options.set(SettingId::ChunkOcclusionCulling.index(), 0));
        let mut restored = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        assert!(!restored.user_settings().video.chunk_occlusion_culling);
        restored.reset_group(super::super::SettingsGroup::Video);
        assert!(restored.user_settings().video.chunk_occlusion_culling);
    }

    #[test]
    fn dynamic_resolution_defaults_off_and_survives_save_presets_and_reset() {
        let enabled = |options: &SettingsOptions| options.user_settings().video.dynamic_resolution;
        let mut options = SettingsOptions::default();
        assert!(!enabled(&options));
        assert!(options.set(SettingId::DynamicResolution.index(), 1));
        let mut restored = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        assert!(enabled(&restored));
        for preset in super::super::video_presets::VideoPreset::ALL {
            restored.apply_video_preset(preset);
            assert!(enabled(&restored), "{preset:?}");
        }
        restored.reset_group(super::super::SettingsGroup::Video);
        assert!(!enabled(&restored));
    }

    #[test]
    fn entity_distance_defaults_full_and_survives_save_presets_and_reset() {
        use render_api::EntityDistance;
        let mut options = SettingsOptions::default();
        let distance = |options: &SettingsOptions| options.user_settings().video.entity_distance;
        assert_eq!(distance(&options), EntityDistance::FULL);
        assert!(options.set(SettingId::EntityDistance.index(), 50));
        let mut restored = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        assert_eq!(distance(&restored), EntityDistance::from_percent(50));
        for preset in super::super::video_presets::VideoPreset::ALL {
            restored.apply_video_preset(preset);
            assert_eq!(distance(&restored), EntityDistance::from_percent(50));
        }
        restored.reset_group(super::super::SettingsGroup::Video);
        assert_eq!(distance(&restored), EntityDistance::FULL);
    }

    #[test]
    fn fancy_graphics_defaults_on_and_follows_the_graphics_mode() {
        let mut options = SettingsOptions::default();
        assert!(options.user_settings().video.fancy_graphics);
        assert!(options.set(SettingId::GraphicsMode.index(), 0));
        let restored = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        assert!(!restored.user_settings().video.fancy_graphics);
    }

    /// The controller slider covers vanilla's whole option range and starts at its default.
    #[test]
    fn controller_sensitivity_slider_sets_the_unit_option() {
        let mut options = SettingsOptions::default();
        for (percent, option) in [(50, 0.5), (0, 0.0), (75, 0.75), (100, 1.0)] {
            options.set(SettingId::ControllerSensitivity.index(), percent);
            let controls = options.user_settings().controls;
            assert_eq!(controls.gamepad_look_sensitivity, option);
        }
    }

    /// Touch sensitivity survives a save and changes only the touch look multiplier.
    #[test]
    fn touch_sensitivity_is_persisted_and_applied_to_touch_input() {
        let mut options = SettingsOptions::default();
        let original = options.user_settings().controls;
        assert!(options.set(SettingId::TouchSensitivity.index(), 75));
        let restored = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        let controls = restored.user_settings().controls;
        assert_eq!(controls.touch_look_sensitivity, 1.5);
        assert_eq!(controls.mouse_sensitivity, original.mouse_sensitivity);
        assert_eq!(
            controls.gamepad_look_sensitivity,
            original.gamepad_look_sensitivity
        );
    }
}
