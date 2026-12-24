//! Moves preferences between installs without the state that belongs to one of them.

use super::{SETTINGS_SCHEMA, SettingId, SettingsOptions, persistence::profile_bytes};
use serde::Deserialize;
use serde_json::Value;

/// Field holding navigation pins, which stay with the install that made them.
const FAVORITES_FIELD: &str = "favorites";

/// Why transferred preferences cannot replace the player's own.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum TransferError {
    #[error("The settings in this file are damaged.")]
    Malformed,
    #[error("This file was made by a newer version of {}.", crate::PRODUCT_NAME)]
    Newer,
    #[error("This file has key bindings that can't be used together.")]
    Bindings,
    #[error("This file has more settings than can be saved.")]
    TooLarge,
}

impl SettingsOptions {
    /// Keeps what belongs to this install and session when these preferences replace `current`.
    /// The graphics API revision only advances from `current`'s, because renderer recovery resets
    /// on any difference and must see each new choice exactly once.
    pub fn adopt_runtime_state(&mut self, current: &Self) {
        let api = SettingId::GraphicsApi.index();
        let api_changed = self.option_preference(api) != current.option_preference(api);
        // Exhaustive, so a new field does not compile until it is kept or replaced here.
        let Self {
            schema: _,
            values: _,
            favorites: _,
            graphics_api_revision,
            anti_aliasing_support,
            render_distance_defaults,
            render_resolution_default,
            keys: _,
            key_labels,
            language: _,
            command_macros: _,
            emote_slots: _,
            server_list: _,
            touch_layout: _,
            detected_hardware,
        } = current;
        self.retain_favorites_from(current);
        self.graphics_api_revision = graphics_api_revision.wrapping_add(u64::from(api_changed));
        self.anti_aliasing_support.clone_from(anti_aliasing_support);
        self.render_distance_defaults
            .clone_from(render_distance_defaults);
        self.render_resolution_default
            .clone_from(render_resolution_default);
        self.key_labels.clone_from(key_labels);
        self.detected_hardware.clone_from(detected_hardware);
    }

    /// Readies checked preferences to replace `current`, this install's stored ones, or explains why
    /// the result could not be saved. Installing updates on quit stays this install's choice, because
    /// a file must not grant it.
    pub fn prepare_import(&mut self, current: &Self) -> Result<(), TransferError> {
        self.adopt_runtime_state(current);
        let install_on_quit = current
            .option_preference(SettingId::InstallUpdatesOnQuit.index())
            .expect("registered option");
        self.restore_option_preference(install_on_quit);
        // Pins are saved apart from the profile and do not count towards its size.
        let mut profile = self.clone();
        profile.favorites = Default::default();
        profile_bytes(&profile).map_err(|_| TransferError::TooLarge)?;
        Ok(())
    }

    /// Serializes the preferences another install can use, leaving out navigation pins.
    pub fn encode_transfer(&self) -> serde_json::Result<Value> {
        let mut value = serde_json::to_value(self)?;
        if let Some(fields) = value.as_object_mut() {
            fields.remove(FAVORITES_FIELD);
        }
        Ok(value)
    }

    /// Validates transferred preferences, rejecting whatever a stored profile would replace with
    /// defaults. Single option values are still clamped or skipped as in a stored profile. Only the
    /// option values and, in the current format, the key bindings must be present; another missing
    /// field takes its default, because an earlier build of the same format may not have written it.
    pub fn decode_transfer(value: &Value) -> Result<Self, TransferError> {
        let mut fields = value.as_object().ok_or(TransferError::Malformed)?.clone();
        fields.remove(FAVORITES_FIELD);
        if !fields.get("values").is_some_and(Value::is_object) {
            return Err(TransferError::Malformed);
        }
        let current = u64::from(SETTINGS_SCHEMA);
        match fields.get("schema").and_then(Value::as_u64) {
            Some(schema) if schema > current => return Err(TransferError::Newer),
            Some(schema)
                if schema == current && !fields.get("keys").is_some_and(Value::is_object) =>
            {
                return Err(TransferError::Malformed);
            }
            _ => {}
        }
        let value = Value::Object(fields);
        let raw = Self::deserialize(&value).map_err(|_| TransferError::Malformed)?;
        if !raw.stored_bindings_valid() {
            return Err(TransferError::Bindings);
        }
        let settings = serde_json::to_vec(&value)
            .ok()
            .and_then(|bytes| Self::decode(&bytes))
            .ok_or(TransferError::Malformed)?;
        profile_bytes(&settings).map_err(|_| TransferError::TooLarge)?;
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::settings_options::{
        BindingId, SETTINGS_OPTIONS, control_bindings::UNBOUND_CONTROL,
        persistence::MAX_SETTINGS_BYTES,
    };
    use serde_json::json;

    /// Preferences touching each kind of transferred field.
    fn customized() -> SettingsOptions {
        let mut options = SettingsOptions::default();
        options.set(SettingId::Gamma.index(), 70);
        options.set(SettingId::GraphicsApi.index(), 0);
        options.set_language("de_DE");
        options.set_macro_command(0, "/spawn");
        options.toggle_catalog_pin("play.example.test");
        options
            .keys
            .insert(BindingId::Chat.name().into(), UNBOUND_CONTROL);
        options
    }

    #[test]
    fn preferences_round_trip_without_navigation_pins() {
        let mut options = customized();
        options.toggle_favorite(SettingId::Gamma);
        let value = options.encode_transfer().unwrap();
        assert!(value.get(FAVORITES_FIELD).is_none());
        let decoded = SettingsOptions::decode_transfer(&value).unwrap();
        assert!(!decoded.favorite(SettingId::Gamma));
        assert_eq!(decoded, customized());
    }

    #[test]
    fn pins_added_to_a_file_are_ignored() {
        let mut value = customized().encode_transfer().unwrap();
        for pins in [json!(["gamma"]), json!(7)] {
            value[FAVORITES_FIELD] = pins;
            let decoded = SettingsOptions::decode_transfer(&value).unwrap();
            assert!(!decoded.favorite(SettingId::Gamma));
        }
    }

    #[test]
    fn option_values_are_clamped_or_skipped_like_a_stored_profile() {
        let gamma = SettingId::Gamma;
        let mut value = SettingsOptions::default().encode_transfer().unwrap();
        value["values"] = json!({ gamma.name(): 9999, SettingId::GraphicsApi.name(): 99, "x": 1 });
        let decoded = SettingsOptions::decode_transfer(&value).unwrap();
        assert_eq!(decoded.value(gamma), SETTINGS_OPTIONS[gamma.index()].max);
        assert!(!decoded.values.contains_key(SettingId::GraphicsApi.name()));
        assert!(!decoded.values.contains_key("x"));
    }

    #[test]
    fn damaged_preferences_never_become_defaults() {
        for value in [
            json!(null),
            json!([]),
            json!({}),
            json!({ "values": [] }),
            json!({ "values": { "gamma": "bright" } }),
            json!({ "values": {}, "schema": "3" }),
            json!({ "values": {}, "keys": 4 }),
            json!({ "values": {}, "schema": SETTINGS_SCHEMA }),
        ] {
            assert_eq!(
                SettingsOptions::decode_transfer(&value),
                Err(TransferError::Malformed),
                "{value}"
            );
        }
    }

    #[test]
    fn a_newer_format_is_named_even_when_its_fields_changed() {
        let value = json!({ "values": {}, "schema": SETTINGS_SCHEMA + 1, "keys": 4 });
        let error = SettingsOptions::decode_transfer(&value).unwrap_err();
        assert_eq!(error, TransferError::Newer);
        assert!(error.to_string().contains(crate::PRODUCT_NAME));
    }

    #[test]
    fn unusable_bindings_are_rejected_instead_of_cleared() {
        let mut value = SettingsOptions::default().encode_transfer().unwrap();
        value["keys"] = json!({ BindingId::Chat.name(): u16::MAX - 1 });
        assert_eq!(
            SettingsOptions::decode_transfer(&value),
            Err(TransferError::Bindings)
        );
    }

    #[test]
    fn preferences_too_large_to_save_are_rejected() {
        let mut options = SettingsOptions::default();
        options.toggle_catalog_pin(&"x".repeat(64 * 1024));
        assert_eq!(
            SettingsOptions::decode_transfer(&options.encode_transfer().unwrap()),
            Err(TransferError::TooLarge)
        );
    }

    #[test]
    fn an_import_that_outgrows_the_save_limit_with_local_state_is_rejected() {
        let limit = MAX_SETTINGS_BYTES as usize;
        let mut imported = SettingsOptions::default();
        imported.toggle_catalog_pin("x");
        let size = serde_json::to_vec(&imported).unwrap().len();
        let mut imported = SettingsOptions::default();
        imported.toggle_catalog_pin(&"x".repeat(limit - size + 1));
        assert_eq!(serde_json::to_vec(&imported).unwrap().len(), limit);
        let checked =
            SettingsOptions::decode_transfer(&imported.encode_transfer().unwrap()).unwrap();

        let mut current = SettingsOptions::default();
        current.toggle_favorite(SettingId::Gamma);
        assert_eq!(checked.clone().prepare_import(&current), Ok(()));
        current.graphics_api_revision = 10;
        assert_eq!(
            checked.clone().prepare_import(&current),
            Err(TransferError::TooLarge)
        );
    }

    #[test]
    fn a_file_cannot_change_whether_updates_install_on_quit() {
        let option = SettingId::InstallUpdatesOnQuit;
        for (local, foreign) in [(None, 1), (Some(0), 1), (Some(1), 0)] {
            let mut current = SettingsOptions::default();
            if let Some(local) = local {
                current.values.insert(option.name().into(), local);
            }
            let mut imported = customized();
            imported.values.insert(option.name().into(), foreign);
            imported.prepare_import(&current).unwrap();
            assert_eq!(
                imported.option_preference(option.index()),
                current.option_preference(option.index())
            );
            assert_eq!(imported.value(SettingId::Gamma), 70);
        }
    }

    #[test]
    fn the_local_graphics_revision_advances_only_for_a_different_choice() {
        let api = SettingId::GraphicsApi.index();
        let mut current = SettingsOptions::default();
        current.set(api, 0);
        current.graphics_api_revision = 5;
        for (choice, foreign, expected) in [(Some(0), 9, 5), (Some(1), 5, 6), (None, 2, 6)] {
            let mut imported = SettingsOptions::default();
            if let Some(choice) = choice {
                imported.set(api, choice);
            }
            imported.graphics_api_revision = foreign;
            imported.adopt_runtime_state(&current);
            assert_eq!(imported.graphics_api_revision(), expected, "{choice:?}");
        }
        current.graphics_api_revision = u64::MAX;
        let mut imported = SettingsOptions::default();
        imported.adopt_runtime_state(&current);
        assert_eq!(imported.graphics_api_revision(), 0);
    }

    #[test]
    fn local_pins_and_session_state_stay_with_the_install() {
        let mut current = SettingsOptions::default();
        current.toggle_favorite(SettingId::GuiScale);
        current.set(SettingId::Gamma.index(), 20);
        current.key_labels.insert(30, "Q".into());
        current.render_resolution_default = Some(75);
        let mut imported = customized();
        imported.toggle_favorite(SettingId::Gamma);
        imported.adopt_runtime_state(&current);
        assert!(imported.favorite(SettingId::GuiScale));
        assert!(!imported.favorite(SettingId::Gamma));
        assert_eq!(imported.key_labels, current.key_labels);
        assert_eq!(imported.render_resolution_default, Some(75));
        assert_eq!(
            imported.anti_aliasing_support,
            current.anti_aliasing_support
        );
        assert_eq!(imported.value(SettingId::Gamma), 70);
        assert_eq!(imported.macro_command(0), "/spawn");
    }
}
