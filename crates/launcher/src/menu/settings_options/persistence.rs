//! Bounded settings loading and atomic replacement keep incomplete writes out of the store.

pub mod writer;

use super::SettingId;
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

use super::{ANIMATIONS_OPTION, SETTINGS_OPTIONS, SettingsOptions};

const MAX_SETTINGS_BYTES: u64 = 64 * 1024;
pub const SETTINGS_FILE: &str = "settings.json";
/// Version written with the current settings format.
pub const SETTINGS_SCHEMA: u32 = 2;

/// Files without a version predate the removal of the saved GL choice.
pub(super) fn legacy_schema() -> u32 {
    1
}

impl SettingsOptions {
    /// Loads known settings and rejects malformed values without losing defaults.
    pub fn load(path: &Path) -> Self {
        let mut bytes = Vec::new();
        let Ok(file) = fs::File::open(path) else {
            return Self::default();
        };
        if file
            .take(MAX_SETTINGS_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > MAX_SETTINGS_BYTES
        {
            return Self::default();
        }
        Self::decode(&bytes).unwrap_or_default()
    }

    /// Parses and validates stored values against the current option registry.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut saved: Self = serde_json::from_slice(bytes).ok()?;
        if saved.schema < 2
            && let Some(choice) = saved.values.get_mut(SettingId::GraphicsApi.name())
        {
            // The old GL slot is Auto; Metal moves down after removing that slot.
            *choice = match *choice {
                3 => 0,
                4 => 3,
                choice => choice,
            };
        }
        if let Some(toggle) = saved.values.remove("java_animations") {
            saved
                .values
                .entry(ANIMATIONS_OPTION.name.to_owned())
                .or_insert(1 - toggle.clamp(0, 1));
        }
        let mut validated = Self::default();
        for (index, option) in SETTINGS_OPTIONS.iter().enumerate() {
            if saved.favorite(option.id) {
                validated.toggle_favorite(option.id);
            }
            if matches!(option.kind, super::SettingKind::Host) {
                continue;
            }
            if let Some(value) = saved.values.get(option.name) {
                if matches!(option.id, SettingId::MaxFramerate | SettingId::GraphicsApi)
                    && !(option.min..=option.max).contains(value)
                {
                    // Clamping would pick one FPS or a graphics API the user never chose.
                    continue;
                }
                if option.id == SettingId::RenderDistance && *value == 4 {
                    // Preserve the old minimum when the user explicitly saved it.
                    validated.values.insert(option.name.to_owned(), *value);
                    continue;
                }
                validated.set(index, *value);
                validated
                    .values
                    .insert(option.name.to_owned(), validated.get(index));
            }
        }
        if let Some(language) = saved.language() {
            validated.set_language(language);
        }
        for slot in 0..super::COMMAND_MACRO_COUNT {
            validated.set_macro_command(slot, saved.macro_command(slot));
        }
        validated.graphics_api_revision = saved.graphics_api_revision;
        validated.keys = saved.keys;
        validated.server_list = saved.server_list;
        validated.set_touch_layout(saved.touch_layout);
        if let Some(slots) = saved.emote_slots {
            validated.set_emote_slots(slots);
        }
        if !validated.stored_bindings_valid() {
            validated.keys.clear();
        }
        Some(validated)
    }

    /// Replaces the file only after a complete JSON document has been written.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&temporary, bytes)?;
        if let Err(error) = fs::rename(&temporary, path) {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        Ok(())
    }
}
