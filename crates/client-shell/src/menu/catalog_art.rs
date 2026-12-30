//! Publishes catalog artwork from the host worker into the menu.
use super::{MenuCatalog, MenuRuntime};
use launcher::menu::view::{CatalogServer, MenuServerCard};
use launcher_host::{
    catalog_art::{CatalogArt, accepts_avatar_url, apply, start},
    remote_images::{MAX_IN_FLIGHT, RETRY_AFTER},
};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Instant};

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
        if self.catalog.avatars.worker.is_some() || !self.catalog.avatars.pending.is_empty() {
            self.catalog
                .poll_avatars(Instant::now(), || self.layout.launcher_artwork_dir());
        }
        let Some(paths) = self.catalog.catalog_art.as_ref().and_then(|art| art.poll()) else {
            return;
        };
        self.catalog.catalog_art = None;
        apply(&mut self.catalog.featured, &paths);
    }
}

#[derive(Debug, Default)]
pub(super) struct SavedAvatars {
    pending: HashMap<String, PendingAvatar>,
    worker: Option<CatalogArt>,
}

#[derive(Debug)]
struct PendingAvatar {
    url: String,
    attempt: Attempt,
}

#[derive(Debug)]
enum Attempt {
    Ready,
    InFlight,
    RetryAt(Instant),
}

impl SavedAvatars {
    /// Takes only as many due URLs as can download at once, new ones first and then the oldest
    /// failures, so slow servers can't keep the others waiting.
    fn next_batch(&mut self, now: Instant) -> Vec<(String, String)> {
        let mut due: Vec<_> = self
            .pending
            .iter_mut()
            .filter_map(|(address, avatar)| match avatar.attempt {
                Attempt::Ready => Some((None, address, avatar)),
                Attempt::RetryAt(at) if now >= at => Some((Some(at), address, avatar)),
                _ => None,
            })
            .collect();
        due.sort_by_key(|(retry_at, ..)| *retry_at);
        due.into_iter()
            .take(MAX_IN_FLIGHT)
            .map(|(_, address, avatar)| {
                avatar.attempt = Attempt::InFlight;
                (address.clone(), avatar.url.clone())
            })
            .collect()
    }
}

impl MenuCatalog {
    /// Queues only the first advertised avatar, independently of later status changes. A pong for
    /// a server no list holds any more is late and ignored.
    pub(super) fn apply_ping(&mut self, ping: bridge::ServerPing) {
        if !self
            .listed_addresses()
            .any(|address| address == ping.address)
        {
            return;
        }
        if let Some(url) = ping.avatar_url
            && !self.feeds.server_avatars.contains_key(&ping.address)
            && self
                .servers
                .iter()
                .any(|server| server.address == ping.address)
            && accepts_avatar_url(&url)
        {
            Arc::make_mut(&mut self.feeds.server_avatars).insert(ping.address.clone(), None);
            self.avatars.pending.insert(
                ping.address.clone(),
                PendingAvatar {
                    url,
                    attempt: Attempt::Ready,
                },
            );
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
            .retain(|address, _| saved.contains(address));
    }

    /// Publishes completed paths for retained addresses and starts at most one batch at a time.
    fn poll_avatars(&mut self, now: Instant, artwork_dir: impl FnOnce() -> PathBuf) {
        if let Some(worker) = &self.avatars.worker {
            let Some(paths) = worker.poll() else {
                return;
            };
            self.avatars.worker = None;
            self.apply_avatars(paths, now);
        }
        let wanted = self.avatars.next_batch(now);
        if !wanted.is_empty() {
            self.avatars.worker = start(artwork_dir(), wanted);
            if self.avatars.worker.is_none() {
                self.apply_avatars(Vec::new(), now);
            }
        }
    }

    /// Applies results only to entries in this batch and reschedules incomplete downloads.
    fn apply_avatars(&mut self, paths: Vec<(String, String)>, now: Instant) {
        for (address, path) in paths {
            if self
                .avatars
                .pending
                .get(&address)
                .is_some_and(|avatar| matches!(avatar.attempt, Attempt::InFlight))
            {
                self.avatars.pending.remove(&address);
                Arc::make_mut(&mut self.feeds.server_avatars).insert(address, Some(path));
            }
        }
        for avatar in self.avatars.pending.values_mut() {
            if matches!(avatar.attempt, Attempt::InFlight) {
                avatar.attempt = Attempt::RetryAt(now + RETRY_AFTER);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDRESS: &str = "saved.test";
    const FIRST: &str = "https://example.test/one.png";
    const SECOND: &str = "https://example.test/two.png";

    fn saved_menu() -> MenuRuntime {
        let mut menu = MenuRuntime::new(true, 2, "Fixture".into());
        menu.catalog.servers = vec![launcher::menu::SavedServer {
            address: ADDRESS.into(),
            name: "Saved".into(),
            favorite: false,
            last_joined_unix: 0,
        }]
        .into();
        menu
    }

    fn ping(url: &str) -> bridge::ServerPing {
        bridge::ServerPing {
            address: ADDRESS.into(),
            avatar_url: Some(url.into()),
            online: true,
            ..Default::default()
        }
    }

    fn seed_launcher_art(menu: &MenuRuntime, url: &str) -> String {
        use sha2::{Digest, Sha256};
        let directory = menu.layout.launcher_artwork_dir();
        let path = directory.join(format!("{:x}.img", Sha256::digest(url)));
        std::fs::create_dir_all(directory).unwrap();
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn saved_avatar_reuses_live_launcher_artwork() {
        let mut menu = saved_menu();
        let cached = seed_launcher_art(&menu, FIRST);
        menu.catalog.apply_ping(ping(FIRST));
        test_time::eventually("cached artwork from the launcher directory", || {
            menu.poll_catalog_art();
            menu.catalog.feeds.server_avatars[ADDRESS].as_deref() == Some(cached.as_str())
        });
    }

    #[test]
    fn invalid_pongs_do_not_reserve_a_saved_avatar() {
        let mut menu = saved_menu();
        let cached = seed_launcher_art(&menu, FIRST);
        let oversized = format!(
            "{FIRST}{}",
            "a".repeat(bridge::contract::MAX_SERVER_AVATAR_URL_BYTES)
        );
        for invalid in [
            "http://example.test/logo.png",
            "https://",
            "https:example.test/logo.png",
            " /logo.png",
            "https://example.test/%zz",
            &oversized,
        ] {
            menu.catalog.apply_ping(ping(invalid));
            assert!(!menu.catalog.feeds.server_avatars.contains_key(ADDRESS));
            assert!(menu.catalog.feeds.pings[ADDRESS].online);
        }
        menu.catalog.apply_ping(ping(FIRST));
        test_time::eventually("the first valid avatar", || {
            menu.poll_catalog_art();
            menu.catalog.feeds.server_avatars[ADDRESS].as_deref() == Some(cached.as_str())
        });
    }

    #[test]
    fn removed_avatar_cannot_fill_a_readded_address() {
        let mut menu = saved_menu();
        let server = menu.catalog.servers[0].clone();
        let old = seed_launcher_art(&menu, FIRST);
        let new = seed_launcher_art(&menu, SECOND);
        menu.catalog.apply_ping(ping(FIRST));
        menu.poll_catalog_art();
        menu.activate(launcher::menu::MenuAction::ConfirmRemoveSaved(0));
        assert!(!menu.catalog.feeds.server_avatars.contains_key(ADDRESS));
        menu.catalog.servers.push(server);
        menu.catalog.apply_ping(ping(SECOND));
        test_time::eventually("the re-added server's artwork", || {
            menu.poll_catalog_art();
            let shown = menu.catalog.feeds.server_avatars[ADDRESS].as_deref();
            assert_ne!(shown, Some(old.as_str()));
            shown == Some(new.as_str())
        });
    }

    #[test]
    fn saved_avatar_retries_the_first_url_after_a_failed_download() {
        let mut menu = saved_menu();
        let now = Instant::now();
        menu.catalog.apply_ping(ping(FIRST));
        menu.catalog
            .avatars
            .pending
            .get_mut(ADDRESS)
            .unwrap()
            .attempt = Attempt::InFlight;
        menu.catalog.apply_avatars(Vec::new(), now);
        menu.catalog.apply_ping(ping(SECOND));
        let cached = seed_launcher_art(&menu, FIRST);
        let directory = menu.layout.launcher_artwork_dir();
        menu.catalog
            .poll_avatars(now, || panic!("retry is cooling down"));
        test_time::eventually("the original URL after the cooldown", || {
            menu.catalog
                .poll_avatars(now + RETRY_AFTER, || directory.clone());
            menu.catalog.feeds.server_avatars[ADDRESS].as_deref() == Some(cached.as_str())
        });
    }

    #[test]
    fn failing_downloads_do_not_starve_other_saved_avatars() {
        let mut menu = saved_menu();
        let catalog = &mut menu.catalog;
        let mut now = Instant::now();
        for index in 0..MAX_IN_FLIGHT * 2 + 1 {
            catalog.avatars.pending.insert(
                format!("s{index}.test"),
                PendingAvatar {
                    url: FIRST.into(),
                    attempt: Attempt::Ready,
                },
            );
        }
        let mut tried = std::collections::HashSet::new();
        for _ in 0..3 {
            let batch = catalog.avatars.next_batch(now);
            assert_eq!(batch.len(), MAX_IN_FLIGHT);
            tried.extend(batch.into_iter().map(|(address, _)| address));
            catalog.apply_avatars(Vec::new(), now);
            now += RETRY_AFTER;
        }
        assert_eq!(tried.len(), MAX_IN_FLIGHT * 2 + 1);
    }

    #[test]
    fn saved_avatar_survives_changed_urls_and_offline_pings_until_removed() {
        let mut menu = saved_menu();
        let cached = seed_launcher_art(&menu, FIRST);
        menu.catalog.apply_ping(bridge::ServerPing {
            online: false,
            ..ping(FIRST)
        });
        assert!(!menu.catalog.feeds.pings[ADDRESS].online);
        menu.catalog.apply_ping(ping(SECOND));
        test_time::eventually("the first advertised avatar", || {
            menu.poll_catalog_art();
            menu.catalog.feeds.server_avatars[ADDRESS].as_deref() == Some(cached.as_str())
        });
        let catalog = &mut menu.catalog;
        let address = ADDRESS;
        catalog.apply_ping(ping(SECOND));
        catalog.apply_ping(bridge::ServerPing {
            address: address.into(),
            ..Default::default()
        });
        assert!(!catalog.feeds.pings[address].online);
        assert_eq!(
            catalog.feeds.server_avatars[address].as_deref(),
            Some(cached.as_str())
        );
        assert!(catalog.avatars.pending.is_empty());

        catalog.servers.clear();
        catalog.retain_saved_avatars();
        catalog.apply_avatars(vec![(address.into(), "late.img".into())], Instant::now());
        catalog.apply_ping(ping(SECOND));
        assert!(catalog.feeds.server_avatars.is_empty());
        assert!(catalog.avatars.pending.is_empty());
    }
}
