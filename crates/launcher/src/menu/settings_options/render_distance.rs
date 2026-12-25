//! Device recommendations supply defaults without replacing saved choices.

use super::SettingId;
use super::{SettingDefinition, SettingsOptions};

impl SettingsOptions {
    /// Updates the runtime recommendation without persisting a guessed user preference.
    pub fn set_render_distance_device(&mut self, device: ui::RenderDistanceDevice) -> bool {
        self.set_render_distance_defaults(device.defaults())
    }

    /// Replaces runtime recommendations without changing saved render-distance choices.
    pub fn set_render_distance_defaults(&mut self, defaults: ui::RenderDistanceDefaults) -> bool {
        if self.render_distance_defaults == defaults {
            return false;
        }
        self.render_distance_defaults = defaults;
        true
    }

    /// Returns the recommendation and the unextended device levels for settings hosts.
    pub fn render_distance_defaults(&self) -> ui::RenderDistanceDefaults {
        self.render_distance_defaults
    }

    /// Resolves device-sensitive defaults for untouched options and resets.
    pub(super) fn option_default(&self, option: &SettingDefinition) -> i32 {
        match option.id {
            SettingId::RenderDistance => self.render_distance_defaults.recommended as i32,
            SettingId::RenderResolution => self
                .render_resolution_default
                .map_or(option.default, i32::from),
            _ => option.default,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::settings_options::{SETTINGS_OPTIONS, SettingsGroup};

    /// Uses the same registered slider that accepts persisted values.
    fn index() -> usize {
        SETTINGS_OPTIONS
            .iter()
            .position(|option| option.id == SettingId::RenderDistance)
            .unwrap()
    }

    /// Represents a desktop with separate RAM and graphics memory.
    fn device(ram_gib: u64, gpu_gib: u64) -> ui::RenderDistanceDevice {
        ui::RenderDistanceDevice {
            physical_memory_bytes: ram_gib << 30,
            dedicated_graphics_memory_bytes: gpu_gib << 30,
            use_full_graphics_memory: false,
        }
    }

    /// Selects devices with distinct recommendations even under the Android cap.
    fn device_change() -> [(ui::RenderDistanceDevice, u8); 2] {
        if cfg!(target_os = "android") {
            let low_memory = ui::RenderDistanceDevice {
                physical_memory_bytes: 1664 << 20,
                ..Default::default()
            };
            [(device(8, 4), 8), (low_memory, 6)]
        } else {
            [(device(8, 4), 28), (device(16, 4), 35)]
        }
    }

    #[test]
    fn untouched_settings_follow_the_device_after_loading_and_after_unrelated_saves() {
        let [(first, initial), (second, updated)] = device_change();
        let mut options =
            SettingsOptions::decode(br#"{"schema":1,"values":{"gamma":60}}"#).unwrap();
        options.set_render_distance_device(first);
        assert_eq!(
            options.user_settings().video.render_distance_chunks,
            initial
        );
        let mut reloaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        reloaded.set_render_distance_device(second);
        assert_eq!(
            reloaded.user_settings().video.render_distance_chunks,
            updated
        );
    }

    #[test]
    fn explicit_choice_equal_to_the_guess_survives_device_changes_and_video_reset() {
        let [(first, initial), (second, updated)] = device_change();
        let mut options = SettingsOptions::default();
        options.set_render_distance_device(first);
        assert!(options.set(index(), options.value(SettingId::RenderDistance)));
        let mut loaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        loaded.set_render_distance_device(second);
        assert_eq!(loaded.value(SettingId::RenderDistance), i32::from(initial));
        assert!(loaded.reset_group(SettingsGroup::Video));
        assert_eq!(loaded.value(SettingId::RenderDistance), i32::from(updated));
    }

    #[test]
    fn saved_legacy_minimum_and_owner_maximum_always_win() {
        for value in [4, render_api::MAX_VIEW_RADIUS_CHUNKS] {
            let bytes = format!(r#"{{"schema":1,"values":{{"render_distance":{value}}}}}"#);
            let mut loaded = SettingsOptions::decode(bytes.as_bytes()).unwrap();
            loaded.set_render_distance_device(device(2, 0));
            assert_eq!(loaded.value(SettingId::RenderDistance), value);
        }
        let option = SETTINGS_OPTIONS[index()];
        assert_eq!(option.min, ui::MIN_RENDER_DISTANCE_CHUNKS as i32);
        assert_eq!(option.step, 1);
        assert_eq!(option.max, render_api::MAX_VIEW_RADIUS_CHUNKS);
    }
}
