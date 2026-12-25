//! World-resolution help, its live default and the saved choice existing players keep.

use super::{SettingId, SettingsOptions};
use std::{io, path::Path};

pub const DESCRIPTION: &str = "Lower values improve frame rate by rendering the world at a lower resolution. Menus and the HUD stay at native resolution. Applies to a single full-window game view. Reset picks a value for your graphics hardware and window size.";

impl SettingsOptions {
    /// Replaces the unsaved default without changing a saved choice; `None` restores the
    /// platform default.
    pub fn set_render_resolution_default(&mut self, percent: Option<u8>) {
        self.render_resolution_default = percent;
    }

    /// The unsaved default for the current device and window, once known.
    pub fn render_resolution_default(&self) -> Option<u8> {
        self.render_resolution_default
    }

    /// Saves the platform default unless a choice is saved, so an existing player's world
    /// resolution does not change on upgrade.
    pub(super) fn keep_platform_render_resolution(&mut self) {
        let option = SettingId::RenderResolution.definition();
        self.values
            .entry(option.name.to_owned())
            .or_insert(option.default);
    }

    /// Writes a first settings file when `path` has none. `existing_install` marks a player who
    /// never changed a setting, so the file keeps the world resolution they already had.
    pub fn create_missing(path: &Path, existing_install: bool) -> io::Result<()> {
        if path.try_exists()? {
            return Ok(());
        }
        let mut options = Self::default();
        if existing_install {
            options.keep_platform_render_resolution();
        }
        options.save(path)
    }
}

#[cfg(test)]
mod tests {
    use crate::menu::settings_options::{
        SETTINGS_FILE, SETTINGS_SCHEMA, SettingId, SettingsGroup, SettingsOptions,
        video_presets::VideoPreset,
    };

    const EXPECTED_SCALE: u8 = if cfg!(target_os = "android") { 75 } else { 100 };

    #[test]
    fn platform_resolution_defaults_for_new_and_existing_settings() {
        assert_eq!(
            ui::VideoSettings::default().render_scale_percent,
            EXPECTED_SCALE
        );
        for bytes in [b"{}".as_slice(), br#"{"values":{"msaa":4}}"#] {
            let saved = SettingsOptions::decode(bytes).unwrap();
            assert_eq!(
                saved.user_settings().video.render_scale_percent,
                EXPECTED_SCALE
            );
        }
    }

    /// The percentage the renderer would use for a device and window recommending `automatic`.
    fn effective(options: &SettingsOptions, automatic: u8) -> u8 {
        let mut options = options.clone();
        options.set_render_resolution_default(Some(automatic));
        options.user_settings().video.render_scale_percent
    }

    fn reload(options: &SettingsOptions) -> SettingsOptions {
        SettingsOptions::decode(&serde_json::to_vec(options).unwrap()).unwrap()
    }

    #[test]
    fn older_files_without_a_resolution_keep_the_platform_default() {
        for bytes in [
            b"{}".as_slice(),
            br#"{"schema":1,"values":{"gamma":60}}"#,
            br#"{"schema":2,"values":{"gamma":60}}"#,
        ] {
            let loaded = SettingsOptions::decode(bytes).unwrap();
            assert_eq!(effective(&loaded, 50), EXPECTED_SCALE);
            assert_eq!(effective(&reload(&loaded), 50), EXPECTED_SCALE);
        }
    }

    #[test]
    fn older_files_with_a_resolution_keep_it() {
        for schema in [1, 2] {
            for percent in [37, 100] {
                let json =
                    format!(r#"{{"schema":{schema},"values":{{"render_resolution":{percent}}}}}"#);
                let loaded = SettingsOptions::decode(json.as_bytes()).unwrap();
                assert_eq!(effective(&loaded, 50), percent);
            }
        }
    }

    #[test]
    fn current_files_without_a_resolution_follow_the_live_default() {
        let mut options = SettingsOptions::default();
        options.set(SettingId::Gamma.index(), 60);
        let mut loaded = reload(&options);
        for automatic in [50, 65, 100] {
            assert_eq!(effective(&loaded, automatic), automatic);
        }
        loaded.set_render_resolution_default(Some(65));
        assert!(!loaded.modified(SettingId::RenderResolution));
        let saved = serde_json::to_value(&loaded).unwrap();
        assert!(saved["values"].get("render_resolution").is_none());
    }

    #[test]
    fn explicit_choice_survives_live_defaults_until_reset() {
        let id = SettingId::RenderResolution;
        let mut options = SettingsOptions::default();
        options.set_render_resolution_default(Some(65));
        for choice in [65, 100] {
            assert!(options.set(id.index(), choice));
            assert_eq!(effective(&reload(&options), 50), choice as u8);
        }
        assert!(options.modified(id));
        assert!(options.reset_one(id));
        assert!(!options.modified(id));
        assert_eq!(options.value(id), 65);
        assert_eq!(effective(&reload(&options), 50), 50);
    }

    /// An upgraded player opts in to the live default through Reset, and stays opted in.
    #[test]
    fn resetting_a_migrated_file_returns_to_the_live_default() {
        let mut loaded = SettingsOptions::decode(br#"{"schema":2,"values":{}}"#).unwrap();
        loaded.set_render_resolution_default(Some(50));
        assert!(loaded.modified(SettingId::RenderResolution));
        assert!(loaded.reset_group(SettingsGroup::Video));
        assert_eq!(effective(&loaded, 50), 50);
        assert_eq!(effective(&reload(&loaded), 65), 65);
    }

    #[test]
    fn presets_neither_change_nor_depend_on_the_live_default() {
        let mut options = SettingsOptions::default();
        for preset in VideoPreset::ALL {
            options.apply_video_preset(preset);
            for automatic in [50, 80, 100] {
                options.set_render_resolution_default(Some(automatic));
                assert_eq!(options.video_preset(), Some(preset));
                assert_eq!(
                    options.user_settings().video.render_scale_percent,
                    automatic
                );
            }
        }
    }

    #[test]
    fn missing_file_keeps_the_old_default_only_for_an_existing_install() {
        for (existing_install, expected) in [(false, 50), (true, EXPECTED_SCALE)] {
            let root = crate::test_support::scratch("resolution-seed").user_config_root;
            let path = root.join(SETTINGS_FILE);
            SettingsOptions::create_missing(&path, existing_install).unwrap();
            let first = std::fs::read(&path).unwrap();
            assert_eq!(effective(&SettingsOptions::load(&path), 50), expected);
            // Every later launch finds the files that mark an existing install.
            SettingsOptions::create_missing(&path, true).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), first);
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn every_integer_resolution_round_trips_and_invalid_percentages_stay_bounded() {
        let index = SettingId::RenderResolution.index();
        for expected in ui::MIN_RENDER_SCALE_PERCENT..=ui::MAX_RENDER_SCALE_PERCENT {
            let mut saved = SettingsOptions::default();
            saved.set(index, i32::from(expected));
            let loaded = SettingsOptions::decode(&serde_json::to_vec(&saved).unwrap()).unwrap();
            assert_eq!(loaded.user_settings().video.render_scale_percent, expected);
        }
        for (percent, expected) in [
            (i32::MIN, ui::MIN_RENDER_SCALE_PERCENT),
            (-1, ui::MIN_RENDER_SCALE_PERCENT),
            (0, ui::MIN_RENDER_SCALE_PERCENT),
            (1, ui::MIN_RENDER_SCALE_PERCENT),
            (2, ui::MIN_RENDER_SCALE_PERCENT),
            (3, ui::MIN_RENDER_SCALE_PERCENT),
            (4, ui::MIN_RENDER_SCALE_PERCENT),
            (9, ui::MIN_RENDER_SCALE_PERCENT),
            (101, ui::MAX_RENDER_SCALE_PERCENT),
            (i32::MAX, ui::MAX_RENDER_SCALE_PERCENT),
        ] {
            let json = format!(r#"{{"values":{{"render_resolution":{percent}}}}}"#);
            let loaded = SettingsOptions::decode(json.as_bytes()).unwrap();
            assert_eq!(loaded.user_settings().video.render_scale_percent, expected);
        }
    }

    #[test]
    fn resolution_keyboard_steps_are_one_percent_and_stop_at_the_endpoints() {
        let index = SettingId::RenderResolution.index();
        let mut saved = SettingsOptions::default();
        for (start, direction, expected) in [
            (37, 1, 38),
            (37, -1, 36),
            (
                i32::from(ui::MIN_RENDER_SCALE_PERCENT),
                -1,
                ui::MIN_RENDER_SCALE_PERCENT,
            ),
            (
                i32::from(ui::MAX_RENDER_SCALE_PERCENT),
                1,
                ui::MAX_RENDER_SCALE_PERCENT,
            ),
        ] {
            saved.set(index, start);
            saved.set(index, saved.offset_value(index, direction));
            assert_eq!(saved.user_settings().video.render_scale_percent, expected);
        }
    }

    #[test]
    fn video_reset_restores_platform_resolution_and_presets_preserve_the_players_choice() {
        let mut saved = SettingsOptions::default();
        saved.set(SettingId::RenderResolution.index(), 37);
        for preset in VideoPreset::ALL {
            saved.apply_video_preset(preset);
            assert_eq!(saved.user_settings().video.render_scale_percent, 37);
        }
        assert!(saved.reset_group(SettingsGroup::Video));
        assert_eq!(
            saved.user_settings().video.render_scale_percent,
            EXPECTED_SCALE
        );
    }

    /// Players who set the former FSR sharpness toggle keep that filter; everyone else gets Fast.
    #[test]
    fn saved_sharpness_choices_keep_their_filter_and_unsaved_files_use_fast() {
        use render_api::UpscalingMode::{Fast, Fsr1, Fsr1Sharp};
        const KEY: &str = "render_scale_sharpen";
        assert_eq!(
            SettingsOptions::default().user_settings().video.upscaling,
            Fast
        );
        for schema in 1..=SETTINGS_SCHEMA {
            for (saved, expected) in [
                (Some(0), Fsr1),
                (Some(1), Fsr1Sharp),
                (Some(2), Fast),
                (None, Fast),
            ] {
                let mut file =
                    serde_json::json!({"schema": schema, "values": {"render_resolution": 50}});
                if let Some(value) = saved {
                    file["values"][KEY] = value.into();
                }
                let loaded = SettingsOptions::decode(&serde_json::to_vec(&file).unwrap()).unwrap();
                for options in [&loaded, &reload(&loaded)] {
                    assert_eq!(
                        options.user_settings().video.upscaling,
                        expected,
                        "schema {schema}, saved {saved:?}"
                    );
                    let stored = serde_json::to_value(options).unwrap();
                    assert_eq!(
                        stored["values"].get(KEY),
                        saved.map(serde_json::Value::from).as_ref(),
                        "loading must not save a choice the player never made"
                    );
                }
            }
        }
    }

    #[test]
    fn every_upscaling_mode_persists_and_resets_with_video_settings() {
        for mode in render_api::UpscalingMode::ALL {
            let mut saved = SettingsOptions::default();
            saved.set(SettingId::RenderResolution.index(), 37);
            saved.set(SettingId::Upscaling.index(), mode as i32);
            let mut loaded = reload(&saved);
            assert_eq!(loaded.user_settings().video.render_scale_percent, 37);
            assert_eq!(loaded.user_settings().video.upscaling, mode);
            loaded.reset_group(SettingsGroup::Video);
            assert_eq!(
                loaded.user_settings().video.render_scale_percent,
                EXPECTED_SCALE
            );
            assert_eq!(
                loaded.user_settings().video.upscaling,
                render_api::UpscalingMode::DEFAULT
            );
        }
    }
}
