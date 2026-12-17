//! Bounded settings loading and atomic replacement keep incomplete writes out of the store.

pub mod writer;

use super::{
    SettingId,
    favorites::{Favorite, Favorites},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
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

/// Accepts legacy inline lists and pending individual edits from a failed save.
pub(super) fn deserialize_favorites<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Favorites, D::Error> {
    use serde::Deserialize;
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Inline {
        Empty(()),
        List(BTreeSet<String>),
        Choices(BTreeMap<String, Favorite>),
    }
    Ok(match Inline::deserialize(deserializer)? {
        Inline::Empty(()) => BTreeMap::new(),
        Inline::List(names) => names
            .into_iter()
            .map(|name| (name, Favorite::Pin))
            .collect(),
        Inline::Choices(choices) => choices,
    }
    .into())
}

impl SettingsOptions {
    /// Import and restore operations do not own the player's navigation preferences.
    pub fn retain_favorites_from(&mut self, current: &Self) {
        self.favorites.clone_from(&current.favorites);
    }

    /// Only the launcher's own config directory can contain its earlier adjacent pin list.
    pub fn load_user_profile(layout: &crate::install_layout::InstallLayout) -> Self {
        Self::load_profile(&layout.user_config_root.join(SETTINGS_FILE), true)
    }

    /// Loads known settings and rejects malformed values without losing defaults.
    pub fn load(path: &Path) -> Self {
        Self::load_profile(path, false)
    }

    fn load_profile(path: &Path, import_legacy: bool) -> Self {
        let settings = read_document(path)
            .ok()
            .and_then(|bytes| Self::decode(&bytes))
            .unwrap_or_default();
        if let Ok((_, mut favorites)) = read_favorites(path) {
            let mut source = Favorite::Stored;
            if import_legacy
                && path.is_file()
                && favorites.is_none()
                && let Ok(bytes) = read_document(&path.with_added_extension("favorites.json"))
                && let Ok(names) = serde_json::from_slice(&bytes)
            {
                favorites = Some(names);
                source = Favorite::Pin;
            }
            if let Some(names) = favorites {
                let mut choices = settings.favorites.choices();
                if source == Favorite::Stored {
                    choices.clear();
                }
                for name in names {
                    if SettingId::from_name(&name).is_some() {
                        choices.entry(name).or_insert(source);
                    }
                }
            }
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
        saved
            .favorites
            .choices()
            .retain(|name, _| SettingId::from_name(name).is_some());
        let mut validated = Self {
            favorites: std::mem::take(&mut saved.favorites),
            ..Self::default()
        };
        for (index, option) in SETTINGS_OPTIONS.iter().enumerate() {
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

    /// Saves edits back to the profile this snapshot came from.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        self.save_profile(path)?;
        let choices = self.favorites.choices().clone();
        if choices.is_empty() {
            return Ok(());
        }
        write_favorites(path, |stored, missing| {
            let mut changed = false;
            for (name, choice) in choices {
                changed |= match choice {
                    Favorite::Stored if !missing => false,
                    Favorite::Stored | Favorite::Pin => stored.insert(name),
                    Favorite::Unpin => stored.remove(&name),
                };
            }
            changed
        })?;
        self.favorites.acknowledge();
        Ok(())
    }

    /// Writes a complete copy to another profile without consuming the source's pending edits.
    pub fn save_copy(&self, path: &Path) -> io::Result<()> {
        self.save_profile(path)?;
        write_favorites(path, |stored, _| {
            let names = self.favorites.names();
            if *stored == names {
                return false;
            }
            *stored = names;
            true
        })
    }

    fn save_profile(&self, path: &Path) -> io::Result<()> {
        let mut profile = self.clone();
        profile.favorites = Default::default();
        let mut bytes = serde_json::to_vec_pretty(&profile).map_err(io::Error::other)?;
        if bytes.len() as u64 > MAX_SETTINGS_BYTES {
            bytes = serde_json::to_vec(&profile).map_err(io::Error::other)?;
        }
        if bytes.len() as u64 > MAX_SETTINGS_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        replace(path, &bytes)
    }
}

/// Serializes edits to the latest saved list across clients.
fn write_favorites(
    path: &Path,
    edit: impl FnOnce(&mut BTreeSet<String>, bool) -> bool,
) -> io::Result<()> {
    let _lease = crate::accounts::lease(&path.with_file_name(".cinnabar-favorites.lock"))?;
    let (destination, stored) = read_favorites(path)?;
    let exists = stored.is_some();
    let mut stored = stored.unwrap_or_default();
    if !edit(&mut stored, !exists) && exists {
        return Ok(());
    }
    let bytes = serde_json::to_vec(&stored).map_err(io::Error::other)?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let write = |file: &Path| {
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        replace(file, &bytes)
    };
    let recovery = recovery_path(path);
    match write(&destination) {
        Err(_) if destination != recovery => write(&recovery),
        result => result,
    }
}

fn favorites_path(path: &Path) -> PathBuf {
    path.with_file_name(".cinnabar-favorites")
        .join(path.file_name().unwrap_or_default())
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

fn recovery_path(path: &Path) -> PathBuf {
    path.with_file_name(".cinnabar-favorites-recovery")
        .join(path.file_name().unwrap_or_default())
}

/// A recovery write supersedes the primary list without changing that file.
fn read_favorites(path: &Path) -> io::Result<(PathBuf, Option<BTreeSet<String>>)> {
    let recovery = recovery_path(path);
    match read_document(&recovery) {
        Ok(bytes) => {
            let pins = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            return Ok((recovery, Some(pins)));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let primary = favorites_path(path);
    match read_document(&primary) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(pins) => Ok((primary, Some(pins))),
            Err(_) => Ok((recovery, None)),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok((primary, None)),
        Err(error) => Err(error),
    }
}

/// Gives each concurrent writer its own sibling file.
fn temporary_path(path: &Path) -> PathBuf {
    path.with_added_extension(format!(
        "{}.{:?}.tmp",
        std::process::id(),
        std::thread::current().id()
    ))
}

/// Publishes a complete document by replacing its sibling temporary file.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = temporary_path(path);
    let mut file = fs::File::create_new(&temporary)?;
    let written = file.write_all(bytes);
    drop(file);
    if let Err(error) = written.and_then(|()| fs::rename(&temporary, path)) {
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
        loaded.toggle_favorite(SettingId::GuiScale);
        loaded.save(&path).unwrap();
        assert!(SettingsOptions::load(&path).favorite(SettingId::GuiScale));
        assert_eq!(fs::read(&pins).unwrap(), b"invalid");
        let (recovery, _) = read_favorites(&path).unwrap();
        assert_ne!(recovery, pins);
        fs::remove_file(recovery).unwrap();
        fs::remove_file(&pins).unwrap();
        fs::create_dir(&pins).unwrap();
        assert!(options.save(&path).is_err());
        let saved = SettingsOptions::load(&path);
        assert_eq!(saved.value(SettingId::Gamma), 70);
        fs::remove_dir(&pins).unwrap();
        options.save(&path).unwrap();
        assert!(SettingsOptions::load(&path).favorite(SettingId::Gamma));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn favorites_keep_newer_names_when_older_clients_edit_known_pins() {
        let root = crate::test_support::scratch("favorite-newer-name").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        fs::create_dir_all(pins.parent().unwrap()).unwrap();
        fs::write(&pins, br#"["future_setting"]"#).unwrap();
        for pinned in [true, false] {
            let mut options = SettingsOptions::load(&path);
            options.toggle_favorite(SettingId::Gamma);
            options.save(&path).unwrap();
            assert_eq!(
                SettingsOptions::load(&path).favorite(SettingId::Gamma),
                pinned
            );
            let stored: BTreeSet<String> =
                serde_json::from_slice(&fs::read(&pins).unwrap()).unwrap();
            assert!(stored.contains("future_setting"));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn saving_a_pin_preserves_an_unrelated_sibling_document() {
        let root = crate::test_support::scratch("favorite-sibling").user_config_root;
        fs::create_dir_all(&root).unwrap();
        let path = root.join("profile.json");
        let sibling = root.join("profile.json.favorites.json");
        let document = br#"{"items":["server"]}"#;
        fs::write(&sibling, document).unwrap();
        let mut settings = SettingsOptions::load(&path);
        settings.toggle_favorite(SettingId::Gamma);
        settings.save(&path).unwrap();
        assert_eq!(fs::read(&sibling).unwrap(), document);
        fs::write(&path, b"{}").unwrap();
        assert!(SettingsOptions::load(&path).favorite(SettingId::Gamma));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn removing_the_last_pin_retries_a_failed_read_without_losing_other_edits() {
        let root = crate::test_support::scratch("favorite-retry").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        let mut settings = SettingsOptions::default();
        settings.toggle_favorite(SettingId::GuiScale);
        settings.save(&path).unwrap();
        let mut loaded = SettingsOptions::load(&path);
        loaded.toggle_favorite(SettingId::GuiScale);
        loaded.set(SettingId::Gamma.index(), 79);
        let saved = root.join("saved");
        fs::rename(&pins, &saved).unwrap();
        fs::create_dir(&pins).unwrap();
        assert!(loaded.save(&path).is_err());
        assert_eq!(SettingsOptions::load(&path).value(SettingId::Gamma), 79);
        fs::remove_dir(&pins).unwrap();
        fs::rename(saved, pins).unwrap();
        loaded.save(&path).unwrap();
        assert!(!SettingsOptions::load(&path).favorite(SettingId::GuiScale));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn custom_profile_leaves_adjacent_string_lists_alone() {
        let root = crate::test_support::scratch("favorite-unrelated-list").user_config_root;
        fs::create_dir_all(&root).unwrap();
        let path = root.join("profile.json");
        let sibling = root.join("profile.json.cinnabar-favorites.json");
        let original = br#"["gamma","other"]"#;
        fs::write(&sibling, original).unwrap();
        let mut settings = SettingsOptions::load(&path);
        settings.toggle_favorite(SettingId::GuiScale);
        settings.save(&path).unwrap();
        assert_eq!(fs::read(&sibling).unwrap(), original);
        assert!(!settings.favorite(SettingId::Gamma));
        fs::write(&path, b"{}").unwrap();
        assert!(SettingsOptions::load(&path).favorite(SettingId::GuiScale));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_pin_replacement_keeps_the_latest_choice_on_restart() {
        let root = crate::test_support::scratch("favorite-busy").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        let mut settings = SettingsOptions::default();
        settings.toggle_favorite(SettingId::Gamma);
        settings.save(&path).unwrap();
        let busy = temporary_path(&pins);
        fs::create_dir(&busy).unwrap();
        settings.toggle_favorite(SettingId::Gamma);
        settings.save(&path).unwrap();
        fs::remove_dir(busy).unwrap();
        assert!(!SettingsOptions::load(&path).favorite(SettingId::Gamma));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn saving_after_an_unreadable_start_does_not_remove_pins() {
        let root = crate::test_support::scratch("favorite-unavailable").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        fs::create_dir_all(&pins).unwrap();
        fs::write(&path, b"{}").unwrap();
        let mut settings = SettingsOptions::load(&path);
        fs::remove_dir(&pins).unwrap();
        fs::write(&pins, br#"["gamma"]"#).unwrap();
        settings.set(SettingId::Gamma.index(), 76);
        settings.save(&path).unwrap();
        assert!(SettingsOptions::load(&path).favorite(SettingId::Gamma));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_pin_document_survives_alongside_new_downgrade_safe_pins() {
        let root = crate::test_support::scratch("favorite-invalid").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        fs::create_dir_all(pins.parent().unwrap()).unwrap();
        fs::write(&pins, b"invalid").unwrap();
        let mut settings = SettingsOptions::load(&path);
        settings.toggle_favorite(SettingId::Gamma);
        settings.save(&path).unwrap();
        fs::write(&path, b"{}").unwrap();
        assert_eq!(fs::read(&pins).unwrap(), b"invalid");
        assert!(SettingsOptions::load(&path).favorite(SettingId::Gamma));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn custom_settings_filename_does_not_claim_a_neighboring_list() {
        let root = crate::test_support::scratch("custom-settings").user_config_root;
        fs::create_dir_all(&root).unwrap();
        let path = root.join(SETTINGS_FILE);
        let sibling = path.with_added_extension("favorites.json");
        let original = br#"["gamma","other"]"#;
        fs::write(&sibling, original).unwrap();
        let mut settings = SettingsOptions::load(&path);
        settings.toggle_favorite(SettingId::Gamma);
        settings.save(&path).unwrap();
        assert_eq!(fs::read(&sibling).unwrap(), original);
        assert!(SettingsOptions::load(&path).favorite(SettingId::Gamma));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unrelated_saves_preserve_another_clients_pin_edits() {
        let root = crate::test_support::scratch("favorite-snapshot").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let mut first = SettingsOptions::default();
        first.toggle_favorite(SettingId::Gamma);
        first.save(&path).unwrap();
        let mut second = SettingsOptions::load(&path);
        first.toggle_favorite(SettingId::GuiScale);
        first.save(&path).unwrap();
        second.set(SettingId::MainVolume.index(), 45);
        second.save(&path).unwrap();
        assert!(SettingsOptions::load(&path).favorite(SettingId::GuiScale));
        first.toggle_favorite(SettingId::Gamma);
        first.save(&path).unwrap();
        second.set(SettingId::MainVolume.index(), 55);
        second.save(&path).unwrap();
        let loaded = SettingsOptions::load(&path);
        assert!(!loaded.favorite(SettingId::Gamma));
        assert!(loaded.favorite(SettingId::GuiScale));
        assert_eq!(loaded.value(SettingId::MainVolume), 55);
        let copy = root.join("copy.json");
        loaded.save_copy(&copy).unwrap();
        assert!(SettingsOptions::load(&copy).favorite(SettingId::GuiScale));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pin_after_unreadable_start_keeps_existing_pins() {
        let root = crate::test_support::scratch("favorite-startup").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        fs::create_dir_all(&pins).unwrap();
        let mut settings = SettingsOptions::load(&path);
        settings.toggle_favorite(SettingId::GuiScale);
        fs::remove_dir(&pins).unwrap();
        fs::write(&pins, br#"["gamma"]"#).unwrap();
        settings.save(&path).unwrap();
        let loaded = SettingsOptions::load(&path);
        assert!(loaded.favorite(SettingId::Gamma));
        assert!(loaded.favorite(SettingId::GuiScale));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn replacement_never_truncates_another_writers_temporary_file() {
        let root = crate::test_support::scratch("favorite-writers").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        fs::create_dir_all(pins.parent().unwrap()).unwrap();
        let busy = temporary_path(&pins);
        let original = br#"["gamma"]"#;
        fs::write(&busy, original).unwrap();
        let mut settings = SettingsOptions::default();
        settings.toggle_favorite(SettingId::GuiScale);
        std::thread::scope(|scope| {
            scope
                .spawn(|| settings.save(&path))
                .join()
                .unwrap()
                .unwrap();
        });
        assert_eq!(fs::read(&busy).unwrap(), original);
        settings.toggle_favorite(SettingId::Gamma);
        settings.save(&path).unwrap();
        assert_eq!(fs::read(&busy).unwrap(), original);
        assert!(SettingsOptions::load(&path).favorite(SettingId::Gamma));
        assert!(SettingsOptions::load(&path).favorite(SettingId::GuiScale));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_saved_pin_is_not_replayed_after_another_client_removes_it() {
        let root = crate::test_support::scratch("favorite-ack").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let mut first = SettingsOptions::default();
        first.toggle_favorite(SettingId::Gamma);
        let mut next_frame = first.clone();
        first.save(&path).unwrap();
        let mut second = SettingsOptions::load(&path);
        second.toggle_favorite(SettingId::Gamma);
        second.save(&path).unwrap();
        for client in [&mut first, &mut next_frame] {
            client.set(SettingId::MainVolume.index(), 42);
            client.save(&path).unwrap();
            assert!(!SettingsOptions::load(&path).favorite(SettingId::Gamma));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_pin_storage_cannot_make_a_full_profile_unreadable() {
        let root = crate::test_support::scratch("favorite-limit").user_config_root;
        let path = root.join(SETTINGS_FILE);
        fs::create_dir_all(favorites_path(&path)).unwrap();
        let mut settings = SettingsOptions::default();
        settings.set(SettingId::Gamma.index(), 79);
        settings.toggle_catalog_pin("x");
        let size = serde_json::to_vec_pretty(&settings).unwrap().len();
        settings.toggle_catalog_pin("x");
        settings.toggle_catalog_pin(&"x".repeat(MAX_SETTINGS_BYTES as usize - size + 1));
        assert_eq!(
            serde_json::to_vec_pretty(&settings).unwrap().len(),
            MAX_SETTINGS_BYTES as usize
        );
        settings.toggle_favorite(SettingId::GuiScale);
        assert!(settings.save(&path).is_err());
        assert_eq!(SettingsOptions::load(&path).value(SettingId::Gamma), 79);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn simultaneous_pin_edits_both_survive() {
        let root = crate::test_support::scratch("favorite-parallel").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        fs::create_dir_all(pins.parent().unwrap()).unwrap();
        let ids = [
            SettingId::Gamma,
            SettingId::GuiScale,
            SettingId::MainVolume,
            SettingId::FieldOfView,
        ];
        let start = std::sync::Barrier::new(ids.len());
        std::thread::scope(|scope| {
            for id in ids {
                let (path, start) = (&path, &start);
                scope.spawn(move || {
                    let mut options = SettingsOptions::load(path);
                    options.toggle_favorite(id);
                    start.wait();
                    options.save(path).unwrap();
                });
            }
        });
        let loaded = SettingsOptions::load(&path);
        for id in ids {
            assert!(loaded.favorite(id), "{id:?}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn replacing_a_backup_copies_the_loaded_pins() {
        let root = crate::test_support::scratch("favorite-replace-copy").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let copy = root.join("backup.json");
        let mut options = SettingsOptions::default();
        options.toggle_favorite(SettingId::Gamma);
        options.save(&path).unwrap();
        let mut previous = SettingsOptions::default();
        previous.toggle_favorite(SettingId::GuiScale);
        previous.save(&copy).unwrap();
        SettingsOptions::load(&path).save_copy(&copy).unwrap();
        let loaded = SettingsOptions::load(&copy);
        assert!(loaded.favorite(SettingId::Gamma));
        assert!(!loaded.favorite(SettingId::GuiScale));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_backup_does_not_acknowledge_the_originals_edits() {
        let root = crate::test_support::scratch("favorite-copy-ack").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let mut options = SettingsOptions::default();
        options.toggle_favorite(SettingId::Gamma);
        options.save(&path).unwrap();
        let mut loaded = SettingsOptions::load(&path);
        loaded.toggle_favorite(SettingId::GuiScale);
        loaded.toggle_favorite(SettingId::Gamma);
        loaded.clone().save_copy(&root.join("backup.json")).unwrap();
        loaded.save(&path).unwrap();
        let saved = SettingsOptions::load(&path);
        assert!(saved.favorite(SettingId::GuiScale));
        assert!(!saved.favorite(SettingId::Gamma));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restoring_a_valid_primary_preserves_recovery_pins() {
        let root = crate::test_support::scratch("favorite-recover-primary").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        fs::create_dir_all(pins.parent().unwrap()).unwrap();
        fs::write(&pins, b"invalid").unwrap();
        let mut settings = SettingsOptions::load(&path);
        settings.toggle_favorite(SettingId::GuiScale);
        settings.save(&path).unwrap();
        fs::write(&pins, br#"["gamma"]"#).unwrap();
        let mut restored = SettingsOptions::load(&path);
        assert!(restored.favorite(SettingId::GuiScale));
        restored.toggle_favorite(SettingId::GuiScale);
        restored.save(&path).unwrap();
        assert!(!SettingsOptions::load(&path).favorite(SettingId::GuiScale));
        assert_eq!(fs::read(&pins).unwrap(), br#"["gamma"]"#);
        assert_eq!(fs::read(recovery_path(&path)).unwrap(), b"[]");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_does_not_replay_stored_pins_over_another_clients_removal() {
        let root = crate::test_support::scratch("favorite-stale-inline").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        let mut options = SettingsOptions::default();
        options.toggle_favorite(SettingId::Gamma);
        options.save(&path).unwrap();
        let mut stale = SettingsOptions::load(&path);
        options.toggle_favorite(SettingId::Gamma);
        options.save(&path).unwrap();
        let saved = root.join("saved");
        fs::rename(&pins, &saved).unwrap();
        fs::create_dir(&pins).unwrap();
        stale.set(SettingId::MainVolume.index(), 45);
        assert!(stale.save(&path).is_err());
        fs::remove_dir(&pins).unwrap();
        fs::rename(saved, pins).unwrap();
        let loaded = SettingsOptions::load(&path);
        assert!(!loaded.favorite(SettingId::Gamma));
        loaded.save(&path).unwrap();
        assert!(!SettingsOptions::load(&path).favorite(SettingId::Gamma));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_authoritative_list_overrides_an_interrupted_inline_save() {
        let root = crate::test_support::scratch("favorite-stale-pending").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        fs::create_dir_all(pins.parent().unwrap()).unwrap();
        fs::write(
            &path,
            br#"{"favorites":{"gamma":"Pin","gui_scale":"Unpin"}}"#,
        )
        .unwrap();
        fs::write(&pins, br#"["gui_scale"]"#).unwrap();
        let loaded = SettingsOptions::load(&path);
        assert!(!loaded.favorite(SettingId::Gamma));
        assert!(loaded.favorite(SettingId::GuiScale));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_oversized_replacement_leaves_the_previous_backup_usable() {
        let root = crate::test_support::scratch("favorite-copy-limit").user_config_root;
        let path = root.join("backup.json");
        let mut original = SettingsOptions::default();
        original.toggle_favorite(SettingId::Gamma);
        original.save(&path).unwrap();
        let mut replacement = SettingsOptions::default();
        replacement.toggle_favorite(SettingId::GuiScale);
        replacement.toggle_catalog_pin(&"x".repeat(MAX_SETTINGS_BYTES as usize));
        assert!(replacement.save_copy(&path).is_err());
        let saved = SettingsOptions::load(&path);
        assert!(saved.favorite(SettingId::Gamma));
        assert!(!saved.favorite(SettingId::GuiScale));
        fs::remove_dir_all(root).unwrap();
    }
}
