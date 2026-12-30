//! Moves preferences between installs without the state that belongs to one of them.

use super::{
    SETTINGS_SCHEMA, SettingId, SettingsOptions, command_macros::MACRO_KEY_PREFIX,
    persistence::profile_bytes,
};
use serde::Deserialize;
use serde_json::{Map, Value};

/// Files cannot grant consent, change update policy or arm local commands.
const LOCAL_OPTIONS: &[SettingId] = &[
    SettingId::AutoUpdateEnabled,
    SettingId::InstallUpdatesOnQuit,
    SettingId::UpdateChannel,
    SettingId::ModUpdateChecks,
    SettingId::ModAutoUpdate,
    SettingId::RecordNetworkSession,
    SettingId::RecordReplays,
    SettingId::VerboseLogging,
    SettingId::CinnabarVisible,
    SettingId::CinnabarBadges,
    SettingId::CountServerPlay,
    SettingId::DiscordPresence,
    SettingId::DiscordServerDetails,
    SettingId::DiscordPartySize,
    SettingId::DiscordAllowJoins,
    SettingId::DiscordTimestamp,
    SettingId::MacroModifier,
];

/// Apply the same exclusions to outgoing files and untrusted input before validation.
fn strip_local_fields(fields: &mut Map<String, Value>) {
    fields.remove("gyro_bias");
    fields.remove("favorites");
    fields.remove("command_macros");
    if let Some(list) = fields.get_mut("server_list").and_then(Value::as_object_mut) {
        list.remove("pinned_catalog");
    }
    if let Some(keys) = fields.get_mut("keys").and_then(Value::as_object_mut) {
        keys.retain(|name, _| !name.starts_with(MACRO_KEY_PREFIX));
    }
    if let Some(values) = fields.get_mut("values").and_then(Value::as_object_mut) {
        for option in LOCAL_OPTIONS {
            values.remove(option.name());
        }
    }
}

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
            gyro_bias,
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
            touch_profiles: _,
            detected_hardware,
            platform,
        } = current;
        self.gyro_bias = *gyro_bias;
        self.retain_favorites_from(current);
        self.graphics_api_revision = graphics_api_revision.wrapping_add(u64::from(api_changed));
        self.anti_aliasing_support.clone_from(anti_aliasing_support);
        self.render_distance_defaults
            .clone_from(render_distance_defaults);
        self.render_resolution_default
            .clone_from(render_resolution_default);
        self.key_labels.clone_from(key_labels);
        // An opt-out outlives every backup and file, including one saved before it.
        if current.value(SettingId::CountServerPlay) == 0 {
            self.set(SettingId::CountServerPlay.index(), 0);
        }
        self.detected_hardware.clone_from(detected_hardware);
        self.platform = *platform;
    }

    /// Restores local choices, including untouched defaults, before checking the final size.
    pub fn prepare_import(&mut self, current: &Self) -> Result<(), TransferError> {
        self.adopt_runtime_state(current);
        self.server_list
            .pinned_catalog
            .clone_from(&current.server_list.pinned_catalog);
        self.command_macros.clone_from(&current.command_macros);
        self.keys
            .retain(|name, _| !name.starts_with(MACRO_KEY_PREFIX));
        for (name, &code) in &current.keys {
            if name.starts_with(MACRO_KEY_PREFIX) {
                self.keys.insert(name.clone(), code);
            }
        }
        for option in LOCAL_OPTIONS {
            let stored = current
                .option_preference(option.index())
                .expect("registered option");
            self.restore_option_preference(stored);
        }
        // Only navigation favorites live outside the profile.
        let mut profile = self.clone();
        profile.favorites = Default::default();
        profile_bytes(&profile).map_err(|_| TransferError::TooLarge)?;
        Ok(())
    }

    /// Only portable preferences belong in a shared file.
    pub fn encode_transfer(&self) -> serde_json::Result<Value> {
        let mut value = serde_json::to_value(self)?;
        if let Some(fields) = value.as_object_mut() {
            strip_local_fields(fields);
        }
        Ok(value)
    }

    /// Requires a versioned profile and uses the saved settings migrations for older choices.
    pub fn decode_transfer(value: &Value) -> Result<Self, TransferError> {
        let mut fields = value.as_object().ok_or(TransferError::Malformed)?.clone();
        match fields.get("schema").and_then(Value::as_u64) {
            None | Some(0) => return Err(TransferError::Malformed),
            Some(schema) if schema > u64::from(SETTINGS_SCHEMA) => {
                return Err(TransferError::Newer);
            }
            Some(_) => {}
        }
        if !fields.get("values").is_some_and(Value::is_object)
            || !fields.get("keys").is_some_and(Value::is_object)
        {
            return Err(TransferError::Malformed);
        }
        strip_local_fields(&mut fields);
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
    use crate::menu::server_list::{ServerGroup, ServerListAction};
    use crate::menu::settings_options::{
        BindingId, FRAME_RATE_UNLIMITED, MAX_FIXED_FRAME_RATE, SETTINGS_OPTIONS,
        control_bindings::{UNBOUND_CONTROL, encode_control},
        macro_modifier::MacroModifier,
        persistence::MAX_SETTINGS_BYTES,
    };
    use semantic_input::PhysicalControl;
    use serde_json::json;

    /// Preferences touching each kind of transferred field.
    fn customized() -> SettingsOptions {
        let mut options = SettingsOptions::default();
        options.set(SettingId::Gamma.index(), 70);
        options.set(SettingId::GraphicsApi.index(), 0);
        options.set_language("de_DE");
        options.apply_server_list(ServerListAction::Toggle(ServerGroup::Featured));
        options
            .keys
            .insert(BindingId::Chat.name().into(), UNBOUND_CONTROL);
        options
    }

    #[test]
    fn gyro_tuning_travels_but_calibration_belongs_to_the_device() {
        let mut source = SettingsOptions::default();
        source.set(SettingId::GyroSensitivity.index(), 350);
        source.set_gyro_bias([0.02; 3]);
        let mut local = SettingsOptions::default();
        local.set_gyro_bias([0.01; 3]);
        let value = source.encode_transfer().unwrap();
        assert!(value.get("gyro_bias").is_none());
        let mut imported = SettingsOptions::decode_transfer(&value).unwrap();
        imported.prepare_import(&local).unwrap();
        assert_eq!(imported.gyro().bias_rad_s, local.gyro().bias_rad_s);
        assert_eq!(imported.gyro().sensitivity, source.gyro().sensitivity);
    }

    #[test]
    fn only_portable_preferences_round_trip() {
        let mut options = customized();
        options.toggle_favorite(SettingId::Gamma);
        options.toggle_catalog_pin("play.example.test");
        options.set_macro_command(0, "/login private");
        options.remap_macro(0, PhysicalControl::KeyboardUsage(4));
        options.set(SettingId::MacroModifier.index(), MacroModifier::None as i32);
        let value = options.encode_transfer().unwrap();
        assert!(value.get("favorites").is_none());
        assert!(value.get("command_macros").is_none());
        assert!(value["server_list"].get("pinned_catalog").is_none());
        assert_eq!(
            value["keys"],
            json!({ BindingId::Chat.name(): UNBOUND_CONTROL })
        );
        assert!(!value.to_string().contains("private"));
        assert!(!value.to_string().contains("play.example.test"));
        assert_eq!(
            SettingsOptions::decode_transfer(&value).unwrap(),
            customized()
        );
    }

    #[test]
    fn touch_layout_slots_travel_with_the_active_layout() {
        use crate::menu::settings_options::touch_layout::TouchProfile;

        let mut options = SettingsOptions::default();
        assert!(options.switch_touch_profile(TouchProfile::Bridging));
        let value = options.encode_transfer().unwrap();
        assert_eq!(SettingsOptions::decode_transfer(&value).unwrap(), options);
    }

    #[test]
    fn injected_pins_and_commands_cannot_change_local_commands_or_their_triggers() {
        let mut local = SettingsOptions::default();
        local.toggle_favorite(SettingId::GuiScale);
        local.toggle_catalog_pin("local.example.test");
        local.set_macro_command(0, "/home");
        local.remap_macro(0, PhysicalControl::KeyboardUsage(5));
        local.set(
            SettingId::MacroModifier.index(),
            MacroModifier::Control as i32,
        );
        let mut foreign = customized();
        foreign.toggle_favorite(SettingId::Gamma);
        foreign.toggle_catalog_pin("foreign.example.test");
        foreign.set_macro_command(0, "/spawn");
        foreign.remap_macro(0, PhysicalControl::KeyboardUsage(4));
        foreign.set(SettingId::MacroModifier.index(), MacroModifier::None as i32);
        let injected = serde_json::to_value(&foreign).unwrap();
        let mut malformed = injected.clone();
        malformed["favorites"] = json!(7);
        malformed["server_list"]["pinned_catalog"] = json!(7);
        malformed["command_macros"] = json!(7);
        for value in [injected, malformed, foreign.encode_transfer().unwrap()] {
            let mut imported = SettingsOptions::decode_transfer(&value).unwrap();
            assert_eq!(imported, customized());
            imported.prepare_import(&local).unwrap();
            assert!(imported.favorite(SettingId::GuiScale));
            assert!(!imported.favorite(SettingId::Gamma));
            assert!(imported.server_list().collapsed(ServerGroup::Featured));
            assert_eq!(
                imported.server_list.pinned_catalog,
                local.server_list.pinned_catalog
            );
            assert_eq!(imported.macro_command(0), "/home");
            assert_eq!(imported.macro_modifier(), MacroModifier::Control);
            assert_eq!(imported.macro_control(0), local.macro_control(0));
            assert_eq!(
                imported.match_macro(PhysicalControl::KeyboardUsage(4)),
                None
            );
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
            json!({ "values": {}, "keys": {} }),
            json!({ "schema": 0, "values": {}, "keys": {} }),
            json!({ "schema": "3", "values": {}, "keys": {} }),
            json!({ "schema": SETTINGS_SCHEMA, "values": [], "keys": {} }),
            json!({ "schema": SETTINGS_SCHEMA, "values": { "gamma": "bright" }, "keys": {} }),
            json!({ "schema": SETTINGS_SCHEMA, "values": {}, "keys": 4 }),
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
    fn transfers_use_profile_migrations_and_reject_left_click_for_menu_cancel() {
        let mut value = customized().encode_transfer().unwrap();
        let cap = SettingId::MaxFramerate;
        value["values"][cap.name()] = json!(MAX_FIXED_FRAME_RATE);
        value["keys"][BindingId::MenuCancel.name()] =
            json!(encode_control(PhysicalControl::MouseButton(1)).unwrap());
        for (schema, expected) in [
            (SETTINGS_SCHEMA, MAX_FIXED_FRAME_RATE),
            (3, FRAME_RATE_UNLIMITED),
        ] {
            value["schema"] = json!(schema);
            let decoded = SettingsOptions::decode_transfer(&value).unwrap();
            assert_eq!(decoded.value(cap), expected);
            assert!(!decoded.keys.contains_key(BindingId::MenuCancel.name()));
            assert_eq!(decoded.keys[BindingId::Chat.name()], UNBOUND_CONTROL);
        }
    }

    #[test]
    fn preferences_too_large_to_save_are_rejected() {
        let mut options = SettingsOptions::default();
        options
            .keys
            .insert("x".repeat(MAX_SETTINGS_BYTES as usize), UNBOUND_CONTROL);
        assert_eq!(
            SettingsOptions::decode_transfer(&options.encode_transfer().unwrap()),
            Err(TransferError::TooLarge)
        );
    }

    #[test]
    fn an_import_that_outgrows_the_save_limit_with_local_state_is_rejected() {
        let limit = MAX_SETTINGS_BYTES as usize;
        let mut local = SettingsOptions::default();
        local.toggle_catalog_pin("x");
        let size = serde_json::to_vec(&local).unwrap().len();
        local.toggle_catalog_pin("x");
        local.toggle_catalog_pin(&"x".repeat(limit - size + 1));
        assert_eq!(serde_json::to_vec(&local).unwrap().len(), limit);
        local.toggle_favorite(SettingId::Gamma);
        assert_eq!(SettingsOptions::default().prepare_import(&local), Ok(()));
        assert_eq!(
            customized().prepare_import(&local),
            Err(TransferError::TooLarge)
        );
    }

    #[test]
    fn explicit_and_omitted_values_keep_local_privacy_diagnostics_and_update_policy() {
        for (local, foreign) in [(None, 1), (Some(0), 1), (Some(1), 0)] {
            let mut current = SettingsOptions::default();
            let mut source = customized();
            for option in LOCAL_OPTIONS {
                if let Some(local) = local {
                    current.set(option.index(), local);
                }
                source.set(option.index(), foreign);
            }
            let exported = source.encode_transfer().unwrap();
            assert_eq!(exported, customized().encode_transfer().unwrap());
            for value in [exported, serde_json::to_value(&source).unwrap()] {
                let mut imported = SettingsOptions::decode_transfer(&value).unwrap();
                imported.prepare_import(&current).unwrap();
                assert_eq!(imported.update_preferences(), current.update_preferences());
                for option in LOCAL_OPTIONS {
                    assert_eq!(
                        imported.option_preference(option.index()),
                        current.option_preference(option.index()),
                        "{option:?}"
                    );
                }
                assert_eq!(imported.value(SettingId::Gamma), 70);
            }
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
    }
}
