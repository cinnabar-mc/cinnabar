//! Saved-server drafts and persistence feedback.

use super::MenuRuntime;
use launcher::menu::{
    server_list::{ServerGroup, ServerRow},
    view::SavedServer,
};

impl MenuRuntime {
    /// Builds the endpoint while keeping a typed port or NetherNet target intact.
    pub(super) fn draft_endpoint(&self) -> String {
        let host = self.text.address.as_str().trim();
        let port = self.text.port.as_str().trim();
        let own_port = launcher::menu::is_nethernet_target(host)
            || host.contains("]:")
            || host.split_once(':').is_some_and(|(_, rest)| {
                !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
            });
        match (
            own_port || host.is_empty(),
            port.is_empty(),
            host.contains(':'),
        ) {
            (true, _, _) | (_, true, _) => host.to_owned(),
            (false, false, true) => format!("[{host}]:{port}"),
            (false, false, false) => format!("{host}:{port}"),
        }
    }

    /// Saves and selects a nonempty draft, returning whether it was accepted.
    pub(super) fn save_draft(&mut self) -> bool {
        let name = self.text.name.as_str().trim();
        let endpoint = self.draft_endpoint();
        let address = endpoint.trim();
        if name.is_empty() || address.is_empty() {
            self.message = Some("Enter a server name and address.".to_owned());
            return false;
        }
        let server = SavedServer {
            name: name.to_owned(),
            address: address.to_owned(),
            favorite: false,
            last_joined_unix: 0,
        };
        let saved = if let Some(index) = self
            .text
            .editing
            .filter(|&index| index < self.catalog.servers.len())
        {
            let existing = &mut self.catalog.servers[index];
            existing.name = server.name;
            existing.address = server.address;
            index
        } else if let Some(index) = self
            .catalog
            .servers
            .iter()
            .position(|existing| existing.address.eq_ignore_ascii_case(&server.address))
        {
            let existing = &mut self.catalog.servers[index];
            *existing = SavedServer {
                favorite: existing.favorite,
                last_joined_unix: existing.last_joined_unix,
                ..server
            };
            index
        } else {
            self.catalog.servers.push(server);
            self.catalog.servers.len() - 1
        };
        // The server just saved replaces whichever one was selected before.
        self.catalog
            .feeds
            .select(ServerRow::new(ServerGroup::Saved, saved));
        self.catalog.retain_saved_avatars();
        if let Some(external) = &mut self.external {
            external.preferences_dirty = true;
            return true;
        }
        if let Err(error) = self.catalog.saves.save(&self.catalog.servers) {
            self.message = Some(format!("Could not save server: {error}"));
            return false;
        }
        true
    }

    /// Queues the list for writing; a schema refusal leaves only the log.
    pub(super) fn save_servers(&mut self) {
        self.catalog.retain_saved_avatars();
        if let Some(external) = &mut self.external {
            external.preferences_dirty = true;
            return;
        }
        if let Err(error) = self.catalog.saves.save(&self.catalog.servers) {
            bevy::log::warn!("saved servers not written: {error:#}");
        }
    }

    /// Surfaces a saved-server write that failed on the worker.
    pub fn poll_saves(&mut self) {
        if let Some(error) = self.catalog.saves.take_error() {
            self.message = Some(format!("Could not save servers: {error}"));
        }
    }
}
