//! Device capabilities constrain the vanilla MSAA slider without rewriting saved preferences.

use super::SettingId;
use super::{SETTINGS_OPTIONS, SettingsOptions};

impl SettingsOptions {
    /// Replaces runtime capabilities; they are never persisted with user preferences.
    pub fn set_anti_aliasing_support(&mut self, support: ui::AntiAliasingSupport) -> bool {
        if self.anti_aliasing_support == support {
            return false;
        }
        self.anti_aliasing_support = support;
        true
    }

    /// Returns the sample counts accepted by both the color and depth attachments.
    pub fn anti_aliasing_support(&self) -> ui::AntiAliasingSupport {
        self.anti_aliasing_support
    }

    /// Advances discrete MSAA stops and the existing integral sliders for keyboard input.
    pub fn offset_value(&self, index: usize, direction: i32) -> i32 {
        let Some(option) = SETTINGS_OPTIONS.get(index) else {
            return 0;
        };
        let value = self.get(index);
        if option.id == SettingId::GraphicsApi {
            return (option.min..=option.max)
                .filter(|choice| {
                    super::graphics_api::visible(
                        *choice as usize,
                        crate::graphics_backend::Platform::current(),
                    )
                })
                .filter(|choice| {
                    if direction > 0 {
                        *choice > value
                    } else {
                        *choice < value
                    }
                })
                .min_by_key(|choice| choice.abs_diff(value))
                .unwrap_or(value);
        }
        if option.id != SettingId::Msaa {
            return value.saturating_add(direction * option.step);
        }
        let counts: Vec<_> = self.anti_aliasing_support.counts().collect();
        let position = counts
            .iter()
            .position(|count| *count == value as u32)
            .unwrap_or(0);
        let next = (position as i32 + direction).clamp(0, counts.len() as i32 - 1);
        counts[next as usize] as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Finds the registered control used by persistence and UI actions.
    fn index() -> usize {
        SETTINGS_OPTIONS
            .iter()
            .position(|option| option.id == SettingId::Msaa)
            .unwrap()
    }

    #[test]
    fn antialiasing_round_trips_samples_and_keeps_device_caps_out_of_storage() {
        let mut settings = SettingsOptions::default();
        assert_eq!(
            settings.user_settings().video.anti_aliasing_samples,
            ui::DEFAULT_ANTI_ALIASING_SAMPLES
        );
        assert!(settings.set(index(), 8));
        settings.set_anti_aliasing_support(ui::AntiAliasingSupport::from_counts([1, 4]));
        assert_eq!(settings.get(index()), 4);
        assert_eq!(settings.offset_value(index(), -1), 1);
        let bytes = serde_json::to_vec(&settings).unwrap();
        let loaded = SettingsOptions::decode(&bytes).unwrap();
        assert_eq!(loaded.user_settings().video.anti_aliasing_samples, 8);
        assert!(
            !String::from_utf8(bytes)
                .unwrap()
                .contains("anti_aliasing_support")
        );
    }

    #[test]
    fn only_valid_saved_msaa_counts_override_single_sampling() {
        for (values, expected) in [
            ("{}", 1),
            (r#"{"msaa":2}"#, 2),
            (r#"{"msaa":3}"#, 1),
            (r#"{"msaa":16}"#, 1),
        ] {
            let bytes = format!(r#"{{"values":{values}}}"#);
            let settings = SettingsOptions::decode(bytes.as_bytes()).unwrap();
            assert_eq!(settings.get(index()), expected, "{values}");
            let saved = serde_json::to_value(&settings).unwrap();
            assert_eq!(
                saved["values"]["msaa"].as_i64(),
                (expected == 2).then_some(2)
            );
        }
    }

    #[test]
    fn msaa_slider_snaps_to_the_nearest_stop_and_resets_with_video() {
        let mut settings = SettingsOptions::default();
        settings.set(index(), 3);
        assert_eq!(settings.get(index()), 2);
        settings.set(index(), 7);
        assert_eq!(settings.get(index()), 8);
        settings.reset_group(super::super::SettingsGroup::Video);
        assert_eq!(
            settings.get(index()),
            ui::DEFAULT_ANTI_ALIASING_SAMPLES as i32
        );
    }

    #[test]
    fn smaa_defaults_off_round_trips_independently_of_msaa_and_resets_with_video() {
        let smaa = SETTINGS_OPTIONS
            .iter()
            .position(|option| option.name == super::super::SMAA_OPTION.name)
            .unwrap();
        let default = SettingsOptions::decode(br#"{"values":{"msaa":4}}"#).unwrap();
        assert_eq!(
            default.user_settings().video.smaa_mode,
            ui::DEFAULT_SMAA_MODE
        );
        let motion_blur = SETTINGS_OPTIONS
            .iter()
            .position(|option| option.name == super::super::MOTION_BLUR_OPTION.name)
            .unwrap();
        for samples in ui::ANTI_ALIASING_SAMPLE_COUNTS {
            for mode in [ui::SmaaMode::Off, ui::SmaaMode::Smaa] {
                for blur in ui::MotionBlurQuality::ALL {
                    let mut settings = SettingsOptions::default();
                    settings.set(index(), samples as i32);
                    settings.set(smaa, mode as i32);
                    settings.set(motion_blur, blur.index());
                    let loaded =
                        SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
                    assert_eq!(loaded.user_settings().video.smaa_mode, mode);
                    assert_eq!(loaded.user_settings().video.anti_aliasing_samples, samples);
                    assert_eq!(loaded.user_settings().video.motion_blur, blur);
                }
            }
        }
        let mut enabled = SettingsOptions::default();
        enabled.set(smaa, ui::SmaaMode::Smaa as i32);
        assert!(enabled.reset_group(super::super::SettingsGroup::Video));
        assert_eq!(
            enabled.user_settings().video.smaa_mode,
            ui::DEFAULT_SMAA_MODE
        );
    }
}
