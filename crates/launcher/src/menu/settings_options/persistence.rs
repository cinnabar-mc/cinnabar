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

pub(super) const MAX_SETTINGS_BYTES: u64 = 64 * 1024;
pub const SETTINGS_FILE: &str = "settings.json";
/// Version written with the current settings format.
pub const SETTINGS_SCHEMA: u32 = 3;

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
        let path = layout.user_config_root.join(SETTINGS_FILE);
        let adjacent = path
            .is_file()
            .then(|| read_document(&path.with_added_extension("favorites.json")).ok())
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self::load_profile(&path, adjacent)
    }

    /// Loads known settings and rejects malformed values without losing defaults.
    pub fn load(path: &Path) -> Self {
        Self::load_profile(path, BTreeSet::new())
    }

    fn load_profile(path: &Path, mut adjacent: BTreeSet<String>) -> Self {
        let mut settings = read_document(path)
            .ok()
            .and_then(|bytes| Self::decode(&bytes))
            .unwrap_or_default();
        settings.favorites = if let Some(names) = persisted_favorites(path) {
            favorites_from_names(names, Favorite::Stored)
        } else {
            for (name, choice) in settings.favorites.choices() {
                if choice == Favorite::Unpin {
                    adjacent.remove(name);
                } else {
                    adjacent.insert(name.to_owned());
                }
            }
            favorites_from_names(adjacent, Favorite::Legacy)
        };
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
        if saved.schema < 3 {
            saved.keep_platform_render_resolution();
        }
        if let Some(toggle) = saved.values.remove("java_animations") {
            saved
                .values
                .entry(ANIMATIONS_OPTION.name.to_owned())
                .or_insert(1 - toggle.clamp(0, 1));
        }
        saved.favorites.retain_known();
        let mut validated = Self {
            favorites: std::mem::take(&mut saved.favorites),
            ..Self::default()
        };
        for (index, option) in SETTINGS_OPTIONS.iter().enumerate() {
            if matches!(option.kind, super::SettingKind::Host) {
                continue;
            }
            if let Some(value) = saved.values.get(option.name) {
                if matches!(
                    option.id,
                    SettingId::MaxFramerate | SettingId::GraphicsApi | SettingId::FarTerrain
                ) && !(option.min..=option.max).contains(value)
                {
                    // Clamping would pick one FPS, a graphics API or a far mode the user never chose.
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

    /// Saves edits to the open profile. To back it up, copy the profile and Favorites directories.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut profile = self.clone();
        profile.favorites = Default::default();
        let bytes = profile_bytes(&profile)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        let lease = crate::accounts::lease(&path.with_file_name(".cinnabar-favorites.lock"));
        let inline = read_document(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|mut document| document.as_object_mut()?.remove("favorites"));
        let legacy = inline
            .as_ref()
            .and_then(|value| deserialize_favorites(value).ok())
            .unwrap_or_default();
        let pins = lease
            .as_ref()
            .map_err(|error| io::Error::new(error.kind(), error.to_string()))
            .and_then(|_| self.save_favorites(path, &legacy));
        if let (true, Some(inline)) = (pins.is_err(), inline) {
            let mut document = serde_json::to_value(&profile).map_err(io::Error::other)?;
            document["favorites"] = inline;
            replace(path, &profile_bytes(&document)?)?;
        } else {
            replace(path, &bytes)?;
        }
        pins
    }

    fn save_favorites(&self, path: &Path, inline: &Favorites) -> io::Result<()> {
        let choices = self.favorites.choices();
        let names = inline.names();
        let dirty = self
            .favorites
            .choices()
            .any(|(_, choice)| choice != Favorite::Stored);
        if !dirty && names.is_empty() {
            return Ok(());
        }
        let (destination, saved) = read_favorites(path)?;
        let missing = saved.is_none();
        let migrate_legacy = missing && (destination == favorites_path(path) || !names.is_empty());
        let mut updated = saved.unwrap_or(names);
        let mut changed = migrate_legacy && !updated.is_empty();
        for (name, choice) in choices {
            changed |= match choice {
                Favorite::Stored => false,
                Favorite::Legacy if !migrate_legacy => false,
                Favorite::Pin | Favorite::Legacy => updated.insert(name.to_owned()),
                Favorite::Unpin => updated.remove(name) || missing,
            };
        }
        if changed {
            write_favorites(path, &destination, &updated)?;
        }
        self.favorites.acknowledge();
        Ok(())
    }
}

fn favorites_from_names(names: BTreeSet<String>, value: Favorite) -> Favorites {
    let choices: BTreeMap<_, _> = names
        .into_iter()
        .filter(|name| value == Favorite::Legacy || SettingId::from_name(name).is_some())
        .map(|name| (name, value))
        .collect();
    choices.into()
}

/// Encodes a profile within the size the reader accepts, compactly only when it must.
pub(super) fn profile_bytes(profile: &impl serde::Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(profile).map_err(io::Error::other)?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        bytes = serde_json::to_vec(profile).map_err(io::Error::other)?;
    }
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

fn write_favorites(path: &Path, destination: &Path, stored: &BTreeSet<String>) -> io::Result<()> {
    let bytes = serde_json::to_vec(stored).map_err(io::Error::other)?;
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
    match write(destination) {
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

fn persisted_favorites(path: &Path) -> Option<BTreeSet<String>> {
    read_favorites(path)
        .map(|(_, names)| names)
        .unwrap_or_else(|_| {
            read_document(&favorites_path(path))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        })
}

/// A recovery write supersedes the primary list without changing that file.
fn read_favorites(path: &Path) -> io::Result<(PathBuf, Option<BTreeSet<String>>)> {
    let recovery = recovery_path(path);
    match read_document(&recovery) {
        Ok(bytes) => {
            if let Ok(pins) = serde_json::from_slice(&bytes) {
                return Ok((recovery, Some(pins)));
            }
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::InvalidData
                    | io::ErrorKind::IsADirectory
                    | io::ErrorKind::NotADirectory
            ) || fs::metadata(&recovery).is_ok_and(|entry| entry.is_dir()) => {}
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
        stale.save(&path).unwrap();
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
        let stale = SettingsOptions::load(&path);
        assert!(stale.favorite(SettingId::Gamma));
        fs::write(&pins, br#"["gui_scale"]"#).unwrap();
        let loaded = SettingsOptions::load(&path);
        assert!(!loaded.favorite(SettingId::Gamma));
        assert!(loaded.favorite(SettingId::GuiScale));
        stale.save(&path).unwrap();
        let saved = SettingsOptions::load(&path);
        assert!(!saved.favorite(SettingId::Gamma));
        assert!(saved.favorite(SettingId::GuiScale));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn blocked_legacy_migration_keeps_inline_pins_until_restart() {
        let root = crate::test_support::scratch("favorite-blocked-migration").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        fs::create_dir_all(&pins).unwrap();
        fs::write(&path, br#"{"favorites":["gamma"]}"#).unwrap();
        let mut settings = SettingsOptions::load(&path);
        settings.set(SettingId::MainVolume.index(), 45);
        assert!(settings.save(&path).is_err());
        assert!(SettingsOptions::load(&path).favorite(SettingId::Gamma));
        assert_eq!(
            SettingsOptions::load(&path).value(SettingId::MainVolume),
            45
        );
        fs::remove_dir(&pins).unwrap();
        SettingsOptions::load(&path).save(&path).unwrap();
        assert!(SettingsOptions::load(&path).favorite(SettingId::Gamma));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_ordinary_save_does_not_restore_a_stale_pin_through_recovery() {
        let root = crate::test_support::scratch("favorite-broken-after-removal").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        let mut settings = SettingsOptions::default();
        settings.toggle_favorite(SettingId::Gamma);
        settings.save(&path).unwrap();
        let mut stale = SettingsOptions::load(&path);
        settings.toggle_favorite(SettingId::Gamma);
        settings.save(&path).unwrap();
        fs::write(&pins, b"invalid").unwrap();
        stale.set(SettingId::MainVolume.index(), 45);
        stale.save(&path).unwrap();
        assert!(!recovery_path(&path).exists());
        fs::write(&pins, b"[]").unwrap();
        assert!(!SettingsOptions::load(&path).favorite(SettingId::Gamma));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_corrupt_recovery_list_does_not_hide_a_repaired_primary() {
        let root = crate::test_support::scratch("favorite-corrupt-recovery").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        let recovery = recovery_path(&path);
        fs::create_dir_all(pins.parent().unwrap()).unwrap();
        fs::create_dir_all(recovery.parent().unwrap()).unwrap();
        fs::write(&pins, br#"["gamma"]"#).unwrap();
        fs::write(&recovery, b"invalid").unwrap();
        assert!(SettingsOptions::load(&path).favorite(SettingId::Gamma));
        fs::write(&recovery, vec![b' '; MAX_SETTINGS_BYTES as usize + 1]).unwrap();
        assert!(SettingsOptions::load(&path).favorite(SettingId::Gamma));
        fs::remove_file(&recovery).unwrap();
        fs::create_dir(&recovery).unwrap();
        let mut settings = SettingsOptions::load(&path);
        assert!(settings.favorite(SettingId::Gamma));
        settings.toggle_favorite(SettingId::GuiScale);
        settings.save(&path).unwrap();
        assert!(SettingsOptions::load(&path).favorite(SettingId::GuiScale));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn queued_pin_edit_shares_acknowledgments_for_unchanged_pins() {
        let root = crate::test_support::scratch("favorite-queued-ack").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let mut first = SettingsOptions::default();
        first.toggle_favorite(SettingId::Gamma);
        let mut queued = first.clone();
        queued.toggle_favorite(SettingId::GuiScale);
        first.save(&path).unwrap();
        let mut other = SettingsOptions::load(&path);
        other.toggle_favorite(SettingId::Gamma);
        other.save(&path).unwrap();
        queued.save(&path).unwrap();
        let loaded = SettingsOptions::load(&path);
        assert!(!loaded.favorite(SettingId::Gamma));
        assert!(loaded.favorite(SettingId::GuiScale));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn launcher_shows_the_adjacent_list_if_migration_is_blocked() {
        let layout = crate::test_support::scratch("favorite-adjacent-blocked");
        let path = layout.user_config_root.join(SETTINGS_FILE);
        fs::create_dir_all(path.with_file_name(".cinnabar-favorites.lock")).unwrap();
        fs::write(&path, b"{}").unwrap();
        fs::write(path.with_added_extension("favorites.json"), br#"["gamma"]"#).unwrap();
        assert!(SettingsOptions::load_user_profile(&layout).favorite(SettingId::Gamma));
        assert!(!favorites_path(&path).exists());
        fs::remove_dir_all(layout.user_config_root).unwrap();
    }

    #[test]
    fn launcher_migrates_legacy_sources_together_on_the_first_edit() {
        let layout = crate::test_support::scratch("favorite-migrate-both");
        let path = layout.user_config_root.join(SETTINGS_FILE);
        let lock = path.with_file_name(".cinnabar-favorites.lock");
        fs::create_dir_all(&lock).unwrap();
        fs::write(&path, br#"{"favorites":["gamma"]}"#).unwrap();
        fs::write(
            path.with_added_extension("favorites.json"),
            br#"["gui_scale","main_volume","future_setting"]"#,
        )
        .unwrap();
        let mut settings = SettingsOptions::load_user_profile(&layout);
        assert!(settings.favorite(SettingId::Gamma));
        assert!(settings.favorite(SettingId::GuiScale));
        assert!(settings.favorite(SettingId::MainVolume));
        fs::remove_dir(lock).unwrap();
        settings.toggle_favorite(SettingId::GuiScale);
        settings.save(&path).unwrap();
        let loaded = SettingsOptions::load_user_profile(&layout);
        assert!(loaded.favorite(SettingId::Gamma));
        assert!(!loaded.favorite(SettingId::GuiScale));
        assert!(loaded.favorite(SettingId::MainVolume));
        let saved = persisted_favorites(&path).unwrap();
        assert!(saved.contains("future_setting"));
        fs::remove_dir_all(layout.user_config_root).unwrap();
    }

    #[test]
    fn a_stale_legacy_snapshot_does_not_create_a_recovery_list() {
        let root = crate::test_support::scratch("favorite-legacy-after-removal").user_config_root;
        let path = root.join(SETTINGS_FILE);
        fs::create_dir_all(&root).unwrap();
        fs::write(&path, br#"{"favorites":["gamma"]}"#).unwrap();
        let mut stale = SettingsOptions::load(&path);
        let mut current = SettingsOptions::load(&path);
        current.toggle_favorite(SettingId::Gamma);
        current.save(&path).unwrap();
        let pins = favorites_path(&path);
        fs::write(&pins, b"invalid").unwrap();
        stale.set(SettingId::MainVolume.index(), 45);
        stale.save(&path).unwrap();
        assert!(!recovery_path(&path).exists());
        fs::write(&pins, b"[]").unwrap();
        let saved = SettingsOptions::load(&path);
        assert!(!saved.favorite(SettingId::Gamma));
        assert_eq!(saved.value(SettingId::MainVolume), 45);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_primary_allows_inline_pins_to_migrate_to_recovery() {
        let root = crate::test_support::scratch("favorite-inline-to-recovery").user_config_root;
        let path = root.join(SETTINGS_FILE);
        let pins = favorites_path(&path);
        fs::create_dir_all(pins.parent().unwrap()).unwrap();
        fs::write(&path, br#"{"favorites":["gamma"]}"#).unwrap();
        fs::write(&pins, b"invalid").unwrap();
        let mut settings = SettingsOptions::load(&path);
        settings.toggle_favorite(SettingId::GuiScale);
        settings.save(&path).unwrap();
        let saved = SettingsOptions::load(&path);
        assert!(saved.favorite(SettingId::Gamma));
        assert!(saved.favorite(SettingId::GuiScale));
        assert_eq!(fs::read(&pins).unwrap(), b"invalid");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn blocked_migration_keeps_a_near_limit_inline_list_in_its_original_format() {
        let root = crate::test_support::scratch("favorite-inline-limit").user_config_root;
        let path = root.join(SETTINGS_FILE);
        fs::create_dir_all(favorites_path(&path)).unwrap();
        let mut settings = SettingsOptions::default();
        settings.set(SettingId::MainVolume.index(), 45);
        settings.toggle_catalog_pin("x");
        let mut document = serde_json::to_value(&settings).unwrap();
        document["favorites"] = serde_json::json!(["gamma"]);
        let size = serde_json::to_vec(&document).unwrap().len();
        settings.toggle_catalog_pin("x");
        settings.toggle_catalog_pin(&"x".repeat(MAX_SETTINGS_BYTES as usize - size + 1));
        let mut document = serde_json::to_value(&settings).unwrap();
        document["favorites"] = serde_json::json!(["gamma"]);
        let bytes = serde_json::to_vec(&document).unwrap();
        assert_eq!(bytes.len(), MAX_SETTINGS_BYTES as usize);
        fs::write(&path, bytes).unwrap();
        let mut loaded = SettingsOptions::load(&path);
        loaded.set(SettingId::MainVolume.index(), 48);
        assert!(loaded.save(&path).is_err());
        let mut saved = SettingsOptions::load(&path);
        assert!(saved.favorite(SettingId::Gamma));
        assert_eq!(saved.value(SettingId::MainVolume), 48);
        saved.set(SettingId::MainVolume.index(), 100);
        assert!(saved.save(&path).is_err());
        let intact = SettingsOptions::load(&path);
        assert!(intact.favorite(SettingId::Gamma));
        assert_eq!(intact.value(SettingId::MainVolume), 48);
        fs::remove_dir_all(root).unwrap();
    }
}
