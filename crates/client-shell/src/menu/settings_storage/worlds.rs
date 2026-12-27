//! Matches Storage rows to the local-world catalog and forwards delete requests.

use std::{collections::HashMap, ffi::OsStr, sync::Arc};
use {
    crate::{local_worlds::LocalWorlds, menu::MenuRuntime},
    launcher::{
        local_worlds::{
            form::game_mode_label,
            model::{Input, Screen},
            world::World,
        },
        menu::{
            MenuDialog, MenuScreen,
            settings_storage::{StorageItem, StorageView},
            worlds_tab::world_card,
        },
    },
};

impl MenuRuntime {
    /// Resolves a storage directory against the core's catalog instead of deleting files directly.
    pub(in crate::menu::settings_storage) fn request_storage_world_delete(&mut self) {
        let id = self
            .preferences
            .storage
            .selected_world
            .and_then(|index| self.preferences.storage.worlds.get(index))
            .and_then(|item| item.path.file_name())
            .map(|id| id.to_string_lossy().into_owned());
        Arc::make_mut(&mut self.preferences.storage).world_request = id;
    }

    /// Loads world names from the core catalog and forwards a pending delete into its native prompt.
    pub(in crate::menu) fn sync_storage_worlds(&mut self, worlds: &mut LocalWorlds) {
        sync_world_rows(&mut self.preferences.storage, worlds.menu().worlds());
        if self.preferences.storage.world_request.is_none() {
            return;
        }
        let Some(id) = Arc::make_mut(&mut self.preferences.storage)
            .world_request
            .take()
        else {
            return;
        };
        let index = worlds
            .menu()
            .worlds()
            .iter()
            .position(|world| world.id == id);
        if let Some(index) = index.filter(|_| worlds.menu().screen() == Screen::List) {
            worlds.input(Input::BeginEdit(index));
            worlds.input(Input::RequestDelete);
            Arc::make_mut(&mut self.preferences.storage).return_from_world = true;
            self.nav.screen = MenuScreen::Play;
        } else {
            Arc::make_mut(&mut self.preferences.storage).error = Some("This world is not available in the local world catalog. Reopen Storage after the world list loads.".into());
            self.nav.dialog = Some(MenuDialog::StorageError);
        }
    }

    /// Returns to Storage once the core's edit/delete flow returns to its list.
    pub(in crate::menu) fn finish_storage_world(&mut self, screen: Screen) {
        if self.preferences.storage.return_from_world && screen == Screen::List {
            Arc::make_mut(&mut self.preferences.storage).return_from_world = false;
            self.nav.screen = MenuScreen::Settings;
            self.refresh_storage();
        }
    }
}

/// The catalog fields that trigger a Storage refresh.
fn metadata(world: &World) -> (&str, &str, i64) {
    (
        &world.name,
        game_mode_label(world.game_mode),
        world.last_played_unix.max(world.created_unix),
    )
}

/// Refreshes matching rows in inventory order without copying an unchanged view.
fn sync_world_rows(storage: &mut Arc<StorageView>, worlds: &[World]) {
    if storage.worlds.is_empty() || worlds.is_empty() {
        return;
    }
    // Any differing duplicate triggers a refresh, but the first match supplies the card.
    let mut by_id: HashMap<_, (&World, bool)> = HashMap::with_capacity(worlds.len());
    for world in worlds {
        by_id
            .entry(OsStr::new(&world.id))
            .and_modify(|(first, conflict)| *conflict |= metadata(first) != metadata(world))
            .or_insert((world, false));
    }
    let lookup = |item: &StorageItem| by_id.get(item.path.file_name()?);
    let changed = storage.worlds.iter().any(|item| {
        lookup(item).is_some_and(|&(world, conflict)| {
            let (name, game_type, last_played) = metadata(world);
            conflict
                || item.name != name
                || item.game_type != game_type
                || item.last_played != last_played
        })
    });
    if !changed {
        return;
    }
    for item in &mut Arc::make_mut(storage).worlds {
        if let Some(&(world, _)) = lookup(item) {
            let card = world_card(world);
            item.name = card.name;
            item.date = card.date;
            item.game_type = card.game_mode;
            item.last_played = world.last_played_unix.max(world.created_unix);
        }
    }
}
