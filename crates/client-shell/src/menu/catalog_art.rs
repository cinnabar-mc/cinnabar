//! Publishes catalog artwork from the host worker into the menu.
use super::{MenuCatalog, MenuRuntime};
use launcher::menu::view::{CatalogServer, MenuServerCard};
use launcher_host::catalog_art::{CatalogArt, apply, start};
use std::sync::Arc;

impl MenuRuntime {
    /// The catalog's cards, with a worker caching their thumbnails beside the catalog file.
    pub(super) fn catalog_cards(&mut self, servers: Vec<CatalogServer>) -> Vec<MenuServerCard> {
        let wanted: Vec<(String, String)> = servers
            .iter()
            .filter(|server| !server.image_url.is_empty())
            .map(|server| (server.address.clone(), server.image_url.clone()))
            .collect();
        self.catalog.catalog_art = (!wanted.is_empty())
            .then(|| start(self.catalog.catalog.artwork_dir(), wanted))
            .flatten();
        servers.into_iter().map(Into::into).collect()
    }

    /// Fills each card whose thumbnail finished caching.
    pub(super) fn poll_catalog_art(&mut self) {
        self.catalog.poll_avatars();
        let Some(paths) = self.catalog.catalog_art.as_ref().and_then(|art| art.poll()) else {
            return;
        };
        self.catalog.catalog_art = None;
        apply(&mut self.catalog.featured, &paths);
    }
}

#[derive(Debug, Default)]
pub(super) struct SavedAvatars {
    pending: Vec<(String, String)>,
    worker: Option<CatalogArt>,
}

impl MenuCatalog {
    /// Queues only the first advertised avatar, independently of later status changes.
    pub(super) fn apply_ping(&mut self, ping: bridge::ServerPing) {
        if let Some(url) = ping.avatar_url
            && !self.feeds.server_avatars.contains_key(&ping.address)
            && self
                .servers
                .iter()
                .any(|server| server.address == ping.address)
        {
            Arc::make_mut(&mut self.feeds.server_avatars).insert(ping.address.clone(), None);
            self.avatars.pending.push((ping.address.clone(), url));
        }
        self.feeds.pings.insert(
            ping.address,
            launcher::menu::PingInfo {
                motd: ping.motd,
                online: ping.online,
                players: ping.players,
                max_players: ping.max_players,
                ping_ms: ping.ping_ms,
            },
        );
    }

    /// Drops removed addresses and any downloads still waiting for the worker.
    pub(super) fn retain_saved_avatars(&mut self) {
        if self.feeds.server_avatars.is_empty() {
            return;
        }
        let saved: std::collections::HashSet<_> = self.servers.iter().map(|s| &s.address).collect();
        Arc::make_mut(&mut self.feeds.server_avatars).retain(|address, _| saved.contains(address));
        self.avatars
            .pending
            .retain(|(address, _)| saved.contains(address));
    }

    /// Publishes completed paths for retained addresses and starts at most one batch at a time.
    fn poll_avatars(&mut self) {
        if let Some(worker) = &self.avatars.worker {
            let Some(paths) = worker.poll() else {
                return;
            };
            self.avatars.worker = None;
            self.apply_avatars(paths);
        }
        if !self.avatars.pending.is_empty() {
            self.avatars.worker = start(
                self.catalog.artwork_dir(),
                std::mem::take(&mut self.avatars.pending),
            );
        }
    }

    /// Ignores a download that completed after its saved address was removed.
    fn apply_avatars(&mut self, paths: Vec<(String, String)>) {
        let avatars = Arc::make_mut(&mut self.feeds.server_avatars);
        for (address, path) in paths {
            if let Some(slot) = avatars.get_mut(&address) {
                *slot = Some(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_avatar_survives_changed_urls_and_offline_pings_until_removed() {
        let mut menu = MenuRuntime::new(true, 2, "Fixture".into());
        let catalog = &mut menu.catalog;
        let address = "saved.test";
        catalog.servers = vec![launcher::menu::SavedServer {
            address: address.into(),
            name: "Saved".into(),
            favorite: false,
            last_joined_unix: 0,
        }]
        .into();
        let ping = |url: &str| bridge::ServerPing {
            address: address.into(),
            avatar_url: Some(url.into()),
            online: true,
            ..Default::default()
        };
        let first = "https://example.test/one.png";
        let second = "https://example.test/two.png";
        catalog.apply_ping(ping(first));
        catalog.apply_ping(ping(second));
        assert_eq!(
            std::mem::take(&mut catalog.avatars.pending),
            [(address.into(), first.into())]
        );
        catalog.apply_avatars(vec![(address.into(), "cached.img".into())]);
        catalog.apply_ping(ping(second));
        catalog.apply_ping(bridge::ServerPing {
            address: address.into(),
            ..Default::default()
        });
        assert!(!catalog.feeds.pings[address].online);
        assert_eq!(
            catalog.feeds.server_avatars[address].as_deref(),
            Some("cached.img")
        );
        assert!(catalog.avatars.pending.is_empty());

        catalog.servers.clear();
        catalog.retain_saved_avatars();
        catalog.apply_avatars(vec![(address.into(), "late.img".into())]);
        catalog.apply_ping(ping(second));
        assert!(catalog.feeds.server_avatars.is_empty());
        assert!(catalog.avatars.pending.is_empty());
    }
}
