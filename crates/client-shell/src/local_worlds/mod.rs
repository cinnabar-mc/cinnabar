//! Local single-player worlds run by the launcher.
//!
//! [`WorldsMenu`] is a pure screen model; [`LocalWorlds`] wires it to the world manager and tells
//! the attached core where the open world is. The menu module embeds it by calling `attach`,
//! `input`, `menu` and `take_ready`.

mod client;
#[cfg(feature = "developer-control")]
mod control;

use launcher::local_worlds::model;
#[cfg(test)]
mod settings_storage_flow_tests;

use std::{collections::HashMap, io, ops::DerefMut, path::PathBuf, sync::Arc};

use launcher::install_layout::InstallLayout;
use launcher_host::local_worlds::{Host, LocalTerrain, Manager};

use bevy::{
    prelude::{App, IntoScheduleConfigs, Plugin, ResMut, Resource, Update},
    window::WindowFocused,
};

use launcher::local_worlds::world::WorldThumbnail;
use launcher::menu::{LocalWorldCard, MenuList, worlds_tab::world_card};
use model::{Effect, Event, Input, Screen, WorldsMenu};

use crate::{menu::MenuRuntime, ui_resources::UiRuntimeResource};
use client::WorldsClient;

/// Shown for an import with no attached worker; one cut off by a detach never publishes.
const IMPORT_UNAVAILABLE: &str = "Local worlds are not ready; try the import again in a moment.";
/// Shown for an export with no attached worker; one cut off by a detach never saves its file.
const EXPORT_UNAVAILABLE: &str = "Local worlds are not ready; try the export again in a moment.";

/// Menu model plus the world manager and the worker that serves it.
#[derive(Resource)]
pub struct LocalWorlds {
    menu: WorldsMenu,
    /// Opened on the first attach and kept across core restarts.
    manager: Option<Manager>,
    client: Option<WorldsClient>,
    /// Saved worlds' menu thumbnails by id, read as the list arrives.
    thumbnails: HashMap<String, WorldThumbnail>,
    /// The Play list we last filled, valid until a model edit or thumbnail change.
    published_cards: Option<MenuList<LocalWorldCard>>,
    /// The signed-in account, kept for a manager attached later.
    host: Host,
}

/// The install's world manager and catalog survive joining and leaving individual sessions.
impl session_scope::ProcessScoped for LocalWorlds {}

impl Default for LocalWorlds {
    fn default() -> Self {
        Self {
            menu: WorldsMenu::default(),
            manager: None,
            client: None,
            thumbnails: HashMap::new(),
            published_cards: None,
            host: Host::SignedOut,
        }
    }
}

/// Asks the open world's server to save and stop as the client exits.
impl Drop for LocalWorlds {
    fn drop(&mut self) {
        self.detach();
    }
}

impl LocalWorlds {
    /// Opens the install's worlds, routes the core at `socket_dir` to the open one and requests
    /// the world list.
    pub fn attach(&mut self, socket_dir: PathBuf, layout: &InstallLayout) -> io::Result<()> {
        let manager = match &self.manager {
            Some(manager) => manager.clone(),
            None => {
                let manager = launcher_host::local_worlds::open(layout)
                    .map_err(|error| io::Error::other(error.to_string()))?;
                manager.set_host(self.host.clone());
                self.manager = Some(manager.clone());
                manager
            }
        };
        if let Some(previous) = self.client.take() {
            previous.revoke();
        }
        self.client = Some(WorldsClient::spawn(manager, socket_dir)?);
        let effects = self.attachment_effects();
        self.dispatch(effects);
        Ok(())
    }

    /// Resets the attached menu and requests its initial data from the worker.
    fn attachment_effects(&mut self) -> Vec<Effect> {
        let menu = self.menu_mut();
        *menu = WorldsMenu::default();
        let mut effects = menu.update(Input::Refresh);
        effects.push(Effect::LoadPrefs);
        effects
    }

    /// Drops the worker and closes the open world, whose route left with the old core.
    pub fn detach(&mut self) {
        // Revoked first, so a request the worker already took cannot reopen the world.
        if let Some(client) = &self.client {
            client.revoke();
        }
        // A finished import or export keeps its answer. Any other is dropped, so a world that just
        // opened is not joined after it closes below.
        if self.menu.screen() == Screen::Importing || self.menu.exporting() {
            self.pump();
        }
        self.client = None;
        self.end_transfer();
        if let Some(manager) = &self.manager {
            manager.close();
        }
    }

    /// Names the account that later world starts make their operator.
    pub fn set_host(&mut self, host: Host) {
        if self.host == host {
            return;
        }
        if let Some(manager) = &self.manager {
            manager.set_host(host.clone());
        }
        self.host = host;
    }

    /// Supplies the spawned host's login name for commands targeting that player.
    pub fn set_player_name(&self, name: &str) {
        if let Some(manager) = &self.manager {
            manager.set_player_name(name);
        }
    }

    /// Tells the spawned host once in chat that the open world's server was upgraded, waiting while
    /// a menu covers chat. Borrows `runtime` mutably only to add the line.
    pub fn announce_update(
        &self,
        menu: &MenuRuntime,
        runtime: &mut impl DerefMut<Target = UiRuntimeResource>,
        now_millis: u64,
    ) {
        if !menu.is_visible()
            && let Some(notice) = self.manager.as_ref().and_then(Manager::take_update_notice)
        {
            runtime.push_local_chat_line(notice.into(), now_millis);
        }
    }

    /// Access to the open world's blocks, once worlds are attached.
    pub fn local_terrain(&self) -> Option<&LocalTerrain> {
        self.manager.as_ref().map(Manager::local_terrain)
    }

    pub fn menu(&self) -> &WorldsMenu {
        &self.menu
    }

    /// Inputs and replies can both change saved worlds, including optimistic settings edits.
    fn menu_mut(&mut self) -> &mut WorldsMenu {
        self.published_cards = None;
        &mut self.menu
    }

    /// Rebuilds Play cards if the catalog or the destination changed. Returns whether it ran.
    pub(crate) fn sync_cards(&mut self, cards: &mut MenuList<LocalWorldCard>) -> bool {
        if self
            .published_cards
            .as_ref()
            .is_some_and(|published| published.shares_storage(cards))
        {
            return false;
        }
        cards.replace(
            self.menu
                .worlds()
                .iter()
                .map(|world| LocalWorldCard {
                    thumbnail: self.thumbnail(&world.id),
                    ..world_card(world)
                })
                .collect(),
        );
        self.published_cards = Some(cards.clone());
        true
    }

    pub fn input(&mut self, input: Input) {
        let effects = self.menu_mut().update(input);
        self.dispatch(effects);
        if self.client.is_none() {
            self.end_transfer();
        }
    }

    /// Fails an import or export no worker will answer, so neither holds the menu for good.
    fn end_transfer(&mut self) {
        let event = if self.menu.screen() == Screen::Importing {
            Event::Imported {
                worlds: Vec::new(),
                errors: vec![IMPORT_UNAVAILABLE.to_owned()],
            }
        } else if self.menu.exporting() {
            Event::Failed(EXPORT_UNAVAILABLE.to_owned())
        } else {
            return;
        };
        let effects = self.menu_mut().apply(event);
        self.dispatch(effects);
    }

    /// Applies finished world requests; call once per frame.
    pub fn pump(&mut self) {
        let Some(client) = &self.client else { return };
        for reply in client.drain() {
            for (id, thumbnail) in reply.thumbnails {
                self.thumbnails.entry(id).or_insert(thumbnail);
            }
            if let Event::Deleted(id) = &reply.event {
                self.thumbnails.remove(id);
            }
            let effects = self.menu_mut().apply(reply.event);
            self.dispatch(effects);
        }
    }

    /// World `id`'s menu thumbnail, once one was captured.
    #[must_use]
    pub fn thumbnail(&self, id: &str) -> Option<WorldThumbnail> {
        self.thumbnails.get(id).cloned()
    }

    /// Keeps `image` as world `id`'s thumbnail and saves it beside the world.
    pub fn save_thumbnail(&mut self, id: &str, image: Vec<u8>) {
        self.published_cards = None;
        let image = Arc::from(image);
        if let Some(client) = &self.client {
            client.save_thumbnail(id.to_owned(), Arc::clone(&image));
        }
        self.thumbnails
            .insert(id.to_owned(), WorldThumbnail::new(id, image));
    }

    /// Takes the id of a world that finished opening; the caller then joins the session endpoint.
    pub fn take_ready(&mut self) -> Option<String> {
        self.menu.take_ready()
    }

    /// Leaves the local world and asks its server to save and stop.
    pub fn leave_world(&mut self) {
        // Keep the current cards interactive while the server saves.
        self.dispatch(vec![Effect::Leave, Effect::List]);
    }

    fn dispatch(&self, effects: Vec<Effect>) {
        for effect in effects {
            if let Effect::OpenUrl(url) = effect {
                launcher_host::desktop::open_url(url);
            } else if let Some(client) = &self.client {
                client.send(effect);
            }
        }
    }
}

fn pump_local_worlds(mut worlds: ResMut<LocalWorlds>) {
    worlds.pump();
}

/// Registers [`LocalWorlds`] (inert until attached) and its per-frame systems.
pub struct LocalWorldsPlugin;

impl Plugin for LocalWorldsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<WindowFocused>()
            .init_resource::<LocalWorlds>()
            .add_systems(
                Update,
                // The menu reads this frame's worker events.
                pump_local_worlds.before(client_state::ClientFrameSet::UiAuthority),
            );
    }
}

#[cfg(test)]
impl LocalWorlds {
    /// Delivers a core event without a core, dropping the effects it would send back.
    pub(crate) fn apply(&mut self, event: model::Event) {
        self.menu_mut().apply(event);
    }
}

#[cfg(test)]
mod tests;
