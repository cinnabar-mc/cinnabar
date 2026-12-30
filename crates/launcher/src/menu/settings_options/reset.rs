//! Reset membership belongs to each registered setting.

use super::{SETTINGS_OPTIONS, SettingId, SettingsOptions};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingsGroup {
    Controls,
    Video,
    Accessibility,
    Audio,
    Chat,
    Discord,
}

impl SettingsGroup {
    /// Returns the settings restored by this group, in registry order.
    pub fn options(self) -> impl Iterator<Item = &'static super::SettingDefinition> {
        SETTINGS_OPTIONS
            .iter()
            .filter(move |option| option.reset_group.contains(&self))
    }
}

impl SettingsOptions {
    /// Restores one group's defaults without changing bindings or unrelated settings.
    pub fn reset_group(&mut self, group: SettingsGroup) -> bool {
        let mut changed = group == SettingsGroup::Controls && self.set_gyro_bias([0.; 3]);
        for option in group.options() {
            changed |= self.clear_option(option.id);
        }
        changed
    }

    /// Removes the saved choice so the option follows its live default again.
    pub fn reset_one(&mut self, id: SettingId) -> bool {
        let changed = self.clear_option(id);
        if changed && id != SettingId::GyroPreset {
            self.update_gyro_preset(id.index(), true);
        }
        changed
    }

    /// A group reset clears all stored choices without treating each one as a manual edit.
    fn clear_option(&mut self, id: SettingId) -> bool {
        let cleared = self.values.remove(id.name()).is_some();
        if id == SettingId::GraphicsApi {
            // Returning to Auto also restarts crash recovery.
            self.graphics_api_revision = self.graphics_api_revision.wrapping_add(1);
            return true;
        }
        cleared
    }

    pub fn modified(&self, id: SettingId) -> bool {
        if id == SettingId::RenderDistance {
            return self.values.contains_key(id.name());
        }
        self.values
            .get(id.name())
            .is_some_and(|value| *value != self.option_default(&id.definition()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::settings_options::{SettingDefinition, SettingKind};

    /// Changes a registry option without introducing another copy of its default.
    fn change(options: &mut SettingsOptions, id: SettingId) -> i32 {
        let index = SETTINGS_OPTIONS
            .iter()
            .position(|option| option.id == id)
            .unwrap();
        let option = SETTINGS_OPTIONS[index];
        let value = if option.default == option.min {
            option.max
        } else {
            option.min
        };
        assert!(options.set(index, value));
        value
    }

    /// Saves and reloads the options as a restart would.
    fn reload(options: &SettingsOptions) -> SettingsOptions {
        SettingsOptions::decode(&serde_json::to_vec(options).unwrap()).unwrap()
    }

    /// Render distance takes its default from the device and has its own coverage.
    #[test]
    fn explicit_defaults_outlive_a_default_change_until_reset() {
        for option in SettingsGroup::Video.options().filter(|option| {
            !matches!(option.kind, SettingKind::Host) && option.id != SettingId::RenderDistance
        }) {
            let mut options = SettingsOptions::default();
            assert!(options.set(option.id.index(), option.default));
            let mut loaded = reload(&options);
            let shifted = SettingDefinition {
                default: if option.default == option.min {
                    option.max
                } else {
                    option.min
                },
                ..*option
            };
            assert_eq!(
                loaded.saved_or_default(&shifted),
                option.default,
                "{:?}",
                option.id
            );
            assert!(loaded.reset_one(option.id));
            assert_eq!(
                reload(&loaded).saved_or_default(&shifted),
                shifted.default,
                "{:?}",
                option.id
            );
        }
    }

    #[test]
    fn every_group_reset_removes_its_saved_keys() {
        for group in [
            SettingsGroup::Controls,
            SettingsGroup::Video,
            SettingsGroup::Accessibility,
            SettingsGroup::Audio,
            SettingsGroup::Chat,
            SettingsGroup::Discord,
        ] {
            let mut options = SettingsOptions::default();
            for option in SETTINGS_OPTIONS {
                options.set(option.id.index(), option.max);
            }
            assert!(options.reset_group(group));
            for option in group.options() {
                assert!(!options.values.contains_key(option.name), "{:?}", option.id);
            }
        }
    }

    /// Older files hold a mix of player choices and defaults written by a reset; both stay.
    #[test]
    fn existing_files_keep_exactly_their_saved_values() {
        let saved = serde_json::json!({
            "gamma": SettingId::Gamma.definition().default,
            "render_resolution": SettingId::RenderResolution.definition().default,
            "msaa": SettingId::Msaa.definition().max,
            "field_of_view": SettingId::FieldOfView.definition().max,
            "main_volume": SettingId::MainVolume.definition().default,
        });
        for schema in [1, crate::menu::settings_options::SETTINGS_SCHEMA] {
            let file = serde_json::json!({"schema": schema, "values": saved});
            let loaded = SettingsOptions::decode(&serde_json::to_vec(&file).unwrap()).unwrap();
            assert_eq!(serde_json::to_value(&loaded).unwrap()["values"], saved);
        }
    }

    #[test]
    fn single_reset_preserves_other_values_and_pins_across_reload() {
        let mut options =
            SettingsOptions::decode(br#"{"favorites":{"gamma":"Pin","removed_setting":"Pin"}}"#)
                .unwrap();
        assert!(options.favorite(SettingId::Gamma));
        assert_eq!(options.favorites.choices().count(), 1);
        options.toggle_favorite(SettingId::GuiScale);
        let retained = change(&mut options, SettingId::FieldOfView);
        for id in [
            SettingId::Gamma,
            SettingId::RenderDistance,
            SettingId::RenderResolution,
        ] {
            assert!(!options.modified(id));
            change(&mut options, id);
            assert!(options.modified(id));
            assert!(options.reset_one(id));
            assert!(!options.modified(id));
        }
        let loaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        assert!(loaded.favorite(SettingId::Gamma));
        assert!(loaded.favorite(SettingId::GuiScale));
        assert_eq!(loaded.value(SettingId::FieldOfView), retained);
        assert!(
            !SettingsOptions::decode(b"{}")
                .unwrap()
                .favorite(SettingId::Gamma)
        );
    }

    #[test]
    fn section_reset_restores_defaults_and_preserves_unrelated_settings() {
        for (group, member, unrelated) in [
            (
                SettingsGroup::Video,
                SettingId::FieldOfView,
                SettingId::MainVolume,
            ),
            (
                SettingsGroup::Accessibility,
                SettingId::HudTextBackgroundOpacity,
                SettingId::FieldOfView,
            ),
            (
                SettingsGroup::Audio,
                SettingId::MainVolume,
                SettingId::ChatBackgroundOpacity,
            ),
        ] {
            let mut options = SettingsOptions::default();
            change(&mut options, member);
            let retained = change(&mut options, unrelated);
            let key = options.key_control(0);
            assert!(options.reset_group(group));
            let default = SETTINGS_OPTIONS
                .iter()
                .find(|option| option.id == member)
                .unwrap()
                .default;
            assert_eq!(options.value(member), default);
            assert_eq!(options.value(unrelated), retained);
            assert_eq!(options.key_control(0), key);
        }
    }

    #[test]
    fn restored_resolution_leaves_modified_after_drag_and_reload() {
        let id = SettingId::RenderResolution;
        let mut options = SettingsOptions::default();
        assert!(options.set(id.index(), id.definition().min));
        assert!(options.modified(id));
        assert!(options.set(id.index(), id.definition().default));
        assert!(!options.modified(id));
        let loaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        assert!(!loaded.modified(id));
    }

    #[test]
    fn modified_msaa_tracks_the_saved_choice_when_the_device_clamps_it() {
        let mut options = SettingsOptions::default();
        options.set(SettingId::Msaa.index(), 8);
        options.set_anti_aliasing_support(ui::AntiAliasingSupport::from_counts([1]));
        assert!(options.modified(SettingId::Msaa));
    }

    #[test]
    fn resetting_msaa_restores_the_default_on_the_next_device() {
        let mut options = SettingsOptions::default();
        options.set_anti_aliasing_support(ui::AntiAliasingSupport::from_counts([1, 4]));
        options.set(SettingId::Msaa.index(), 4);
        assert!(options.reset_one(SettingId::Msaa));
        let loaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        assert_eq!(
            loaded.value(SettingId::Msaa),
            SettingsOptions::default().value(SettingId::Msaa)
        );
        assert!(!loaded.modified(SettingId::Msaa));
    }
}
