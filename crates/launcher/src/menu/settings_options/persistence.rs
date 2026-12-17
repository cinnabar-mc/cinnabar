//! Bounded settings loading and atomic replacement keep incomplete writes out of the store.

pub mod writer;

use super::SettingId;
use std::{
    collections::BTreeSet,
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
        let mut settings = read_document(path)
            .ok()
            .and_then(|bytes| Self::decode(&bytes))
            .unwrap_or_default();
        if let Ok(favorites) = read_favorites(path) {
            settings.favorites = favorites;
        }
        settings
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
        let mut ordinary;
        let settings = if self.favorites.is_empty() {
            self
        } else {
            ordinary = self.clone();
            ordinary.favorites.clear();
            &ordinary
        };
        let bytes = serde_json::to_vec_pretty(settings).map_err(io::Error::other)?;
        match read_favorites(path) {
            Ok(stored) if stored == self.favorites => {}
            Err(_) if self.favorites.is_empty() => {}
            _ => {
                let pins = serde_json::to_vec(&self.favorites).map_err(io::Error::other)?;
                replace(&favorites_path(path), &pins)?;
            }
        }
        replace(path, &bytes)
    }
}

/// Older clients rewrite the main document without unknown fields.
fn favorites_path(path: &Path) -> std::path::PathBuf {
    path.with_added_extension("favorites.json")
}

/// Reads one settings document within the same limit as the main file.
fn read_document(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_SETTINGS_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

/// Only recognized names can populate the favorites view.
fn read_favorites(path: &Path) -> io::Result<BTreeSet<String>> {
    let bytes = read_document(&favorites_path(path))?;
    let mut favorites: BTreeSet<String> = serde_json::from_slice(&bytes)?;
    favorites.retain(|name| SettingId::from_name(name).is_some());
    Ok(favorites)
}

/// Publishes a complete document by replacing its sibling temporary file.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = path.with_added_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temporary, bytes)?;
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod persistence_tests {
    use super::*;
    use crate::menu::settings_options::SettingsGroup;
    use std::fs;

    #[test]
    fn favorites_survive_an_older_settings_save_and_removing_the_last_star() {
        let root = crate::test_support::scratch("favorite-downgrade").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let mut options = SettingsOptions::default();
        options.toggle_favorite(SettingId::GuiScale);
        options.reset_group(SettingsGroup::Video);
        options.save(&path).unwrap();
        let mut legacy = serde_json::to_value(SettingsOptions::default()).unwrap();
        legacy["values"][SettingId::Gamma.name()] = 80.into();
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let mut loaded = SettingsOptions::load(&path);
        assert_eq!(loaded.value(SettingId::Gamma), 80);
        assert!(loaded.favorite(SettingId::GuiScale));
        loaded.toggle_favorite(SettingId::GuiScale);
        loaded.save(&path).unwrap();
        assert!(!SettingsOptions::load(&path).favorite(SettingId::GuiScale));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn favorites_migrate_and_bad_favorites_leave_ordinary_settings_usable() {
        let root = crate::test_support::scratch("favorite-migration").user_config_root;
        let path = root.join(SETTINGS_FILE);
        fs::create_dir_all(&root).unwrap();
        fs::write(&path, br#"{"favorites":["gamma"]}"#).unwrap();
        let mut options = SettingsOptions::load(&path);
        assert!(options.favorite(SettingId::Gamma));
        options.set(SettingId::Gamma.index(), 70);
        options.save(&path).unwrap();
        let pins = favorites_path(&path);
        assert!(SettingsOptions::load(&path).favorite(SettingId::Gamma));
        fs::write(&pins, b"invalid").unwrap();
        let mut loaded = SettingsOptions::load(&path);
        assert_eq!(loaded.value(SettingId::Gamma), 70);
        loaded.set(SettingId::Gamma.index(), 80);
        loaded.save(&path).unwrap();
        assert_eq!(fs::read(&pins).unwrap(), b"invalid");
        assert_eq!(SettingsOptions::load(&path).value(SettingId::Gamma), 80);
        fs::remove_file(&pins).unwrap();
        fs::create_dir(&pins).unwrap();
        assert!(options.save(&path).is_err());
        assert_eq!(SettingsOptions::load(&path).value(SettingId::Gamma), 80);
        fs::remove_dir_all(root).unwrap();
    }
}
