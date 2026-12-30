//! Independent Home and featured workers, plus concurrent account catalog requests.

use std::{collections::HashSet, path::Path, sync::Mutex, time::Instant};

use bridge::{self, BridgeError, FeaturedServer, Friend, Home, Realm};
use crossbeam_channel::{Receiver, Sender};
use launcher::menu::{social::FeedStatus, view::MenuFriendCard};

use super::artwork::{self, FeedArt};
use super::{
    CATALOG_INTERVAL, CoreAuth, FEED_INTERVAL, FEED_RETRY, Snapshot, publish_account, settle,
};

/// The launcher requests the menu workers make: the core in production, fakes in tests.
pub(super) trait FeedSource {
    async fn home(&self) -> Result<Home, BridgeError>;
    async fn featured(
        &self,
        include_player_counts: bool,
    ) -> Result<Vec<FeaturedServer>, BridgeError>;
    async fn realms(&self) -> Result<Vec<Realm>, BridgeError>;
    async fn friends(&self) -> Result<Vec<Friend>, BridgeError>;
}

/// The core's feeds; with `art`, Home and featured artwork already on disk is filled in and the
/// rest is queued, so a slow image host never delays a publish.
pub(super) struct CoreFeeds<'a> {
    pub(super) socket_dir: &'a Path,
    pub(super) art: Option<&'a FeedArt>,
}

impl FeedSource for CoreFeeds<'_> {
    async fn home(&self) -> Result<Home, BridgeError> {
        let mut home = bridge::home(self.socket_dir).await?;
        if let Some(art) = self.art {
            art.fill_cached(artwork::home_slots(&mut home));
        }
        Ok(home)
    }
    async fn featured(
        &self,
        include_player_counts: bool,
    ) -> Result<Vec<FeaturedServer>, BridgeError> {
        let mut servers = if include_player_counts {
            bridge::list_featured_servers_with_counts(self.socket_dir).await
        } else {
            bridge::list_featured_servers(self.socket_dir).await
        }?;
        if let Some(art) = self.art {
            art.fill_cached(artwork::featured_slots(&mut servers));
        }
        Ok(servers)
    }
    async fn realms(&self) -> Result<Vec<Realm>, BridgeError> {
        bridge::list_realms(self.socket_dir).await
    }
    async fn friends(&self) -> Result<Vec<Friend>, BridgeError> {
        bridge::list_friends(self.socket_dir).await
    }
}

/// Polls featured data independently so opening details never waits for Home or its reports.
pub(super) fn poll_featured(
    socket_dir: &Path,
    artwork_dir: &Path,
    wake: Sender<()>,
    shared: &Mutex<Snapshot>,
    stop: &Receiver<()>,
    changes: &Receiver<()>,
) {
    let Some(runtime) = super::runtime() else {
        return;
    };
    let art = FeedArt::start(artwork::feed_images(artwork_dir), wake);
    let feeds = CoreFeeds {
        socket_dir,
        art: Some(&art),
    };
    loop {
        while changes.try_recv().is_ok() {}
        let failed = runtime.block_on(featured_round(&feeds, shared));
        if !wait_changes(
            stop,
            changes,
            if failed { FEED_RETRY } else { FEED_INTERVAL },
        ) {
            return;
        }
    }
}

/// Polls Home and reports its impressions without blocking other screen feeds.
pub(super) fn poll_home(
    socket_dir: &Path,
    artwork_dir: &Path,
    wake: Sender<()>,
    shared: &Mutex<Snapshot>,
    stop: &Receiver<()>,
    changes: &Receiver<()>,
) {
    let Some(runtime) = super::runtime() else {
        return;
    };
    let mut reported = HashSet::new();
    let art = FeedArt::start(artwork::feed_images(artwork_dir), wake);
    let feeds = CoreFeeds {
        socket_dir,
        art: Some(&art),
    };
    loop {
        while changes.try_recv().is_ok() {}
        let (home, failed) = runtime.block_on(home_round(&feeds, shared));
        if let Some(home) = home {
            super::report_impressions(&runtime, socket_dir, &home, &mut reported);
        }
        if !wait_changes(
            stop,
            changes,
            if failed { FEED_RETRY } else { FEED_INTERVAL },
        ) {
            return;
        }
    }
}

/// Publishes Home under its requesting account and returns it for impression reporting.
async fn home_round(source: &impl FeedSource, shared: &Mutex<Snapshot>) -> (Option<Home>, bool) {
    let generation = super::auth_generation(shared);
    let mut failed = false;
    let home = settle("home", source.home().await, &mut failed);
    if let Some(home) = &home {
        publish_account(shared, generation, |snapshot| {
            snapshot.home = Some(home.clone())
        });
    }
    (home, failed)
}

/// Publishes featured details without allowing an older layout read to erase visible counts.
async fn featured_round(source: &impl FeedSource, shared: &Mutex<Snapshot>) -> bool {
    let (generation, include_player_counts) = {
        let snapshot = shared.lock().unwrap_or_else(|poison| poison.into_inner());
        (snapshot.auth_generation, snapshot.player_counts_visible)
    };
    let mut failed = false;
    if let Some(featured) = settle(
        "featured servers",
        source.featured(include_player_counts).await,
        &mut failed,
    ) {
        publish_account(shared, generation, |snapshot| {
            if include_player_counts || !snapshot.player_counts_visible {
                snapshot.featured = Some(featured);
            }
        });
    }
    failed
}

/// Wakes the feed worker for a screen/account change, its next read, or shutdown.
pub(super) fn wait_changes(
    stop: &crossbeam_channel::Receiver<()>,
    changes: &crossbeam_channel::Receiver<()>,
    interval: std::time::Duration,
) -> bool {
    crossbeam_channel::select! {
        recv(stop) -> _ => false,
        recv(changes) -> result => result.is_ok(),
        default(interval) => true,
    }
}

/// When the catalog worker lists Realms and friends. The core sends every request upstream, so the
/// lists stay fresh only while a menu is open.
#[derive(Default)]
pub(super) struct CatalogSchedule {
    waker: Option<Sender<()>>,
    shown: bool,
    requested: Option<Instant>,
}

impl CatalogSchedule {
    pub(super) fn new(waker: Sender<()>) -> Self {
        Self {
            waker: Some(waker),
            ..Self::default()
        }
    }

    /// Ends the worker's wait early. A queued wake already covers the newest snapshot, so this
    /// never blocks a frame.
    pub(super) fn wake(&self) {
        if let Some(waker) = &self.waker {
            let _ = waker.try_send(());
        }
    }

    /// Records whether a menu is open; opening one wakes the worker if the lists are due again.
    pub(super) fn show(&mut self, shown: bool, now: Instant) {
        let opened = shown && !self.shown;
        self.shown = shown;
        let due = self
            .requested
            .is_none_or(|last| now.saturating_duration_since(last) >= CATALOG_INTERVAL);
        if opened && due {
            self.wake();
        }
    }

    /// Whether a round may start at `now`, recording it if so.
    pub(super) fn begin(&mut self, now: Instant) -> bool {
        if self.shown {
            self.requested = Some(now);
        }
        self.shown
    }
}

/// Lists Realms and friends' worlds while a menu is open and the account is signed in.
pub(super) fn poll_catalog(
    socket_dir: &Path,
    shared: &Mutex<Snapshot>,
    stop: &Receiver<()>,
    changes: &Receiver<()>,
) {
    let Some(runtime) = super::runtime() else {
        return;
    };
    loop {
        // Adopt all changes already present before starting this account's requests.
        while changes.try_recv().is_ok() {}
        let generation = {
            let mut snapshot = shared.lock().unwrap_or_else(|poison| poison.into_inner());
            let signed_in = snapshot
                .account
                .as_ref()
                .is_some_and(|account| account.state == CoreAuth::SignedIn);
            (signed_in && snapshot.catalogs.begin(Instant::now()))
                .then_some(snapshot.auth_generation)
        };
        if let Some(generation) = generation {
            let feeds = CoreFeeds {
                socket_dir,
                art: None,
            };
            runtime.block_on(catalog_round(&feeds, shared, generation));
        }
        if !wait_catalog(stop, changes) {
            return;
        }
    }
}

/// Waits for the next catalog poll, an identity change, or the link being dropped.
pub(super) fn wait_catalog(stop: &Receiver<()>, changes: &Receiver<()>) -> bool {
    crossbeam_channel::select! {
        recv(stop) -> _ => false,
        recv(changes) -> result => result.is_ok(),
        default(CATALOG_INTERVAL) => true,
    }
}

/// Requests the account's Realms and friends together; each publishes as soon as it arrives,
/// and a failed list keeps its last value.
pub(super) async fn catalog_round(
    source: &impl FeedSource,
    shared: &Mutex<Snapshot>,
    generation: u64,
) {
    let revision = shared
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .realm_catalog_revision;
    tokio::join!(
        async {
            if let Ok(realms) = source.realms().await {
                publish_account(shared, generation, |snapshot| {
                    if snapshot.realm_catalog_revision == revision {
                        snapshot.realms = Some(realms);
                    }
                });
            }
        },
        async {
            let friends = source.friends().await;
            if let Err(error) = &friends {
                let reason = failure_reason(error);
                tracing::warn!(reason, "friends' worlds unavailable");
            }
            publish_account(shared, generation, |snapshot| match friends {
                Ok(friends) => {
                    snapshot.friends = Some(friends);
                    snapshot.friends_status = FeedStatus::Ready;
                }
                Err(_) => snapshot.friends_status = FeedStatus::Failed,
            });
        },
    );
}

/// Why a request failed, without the local paths other errors carry; the core redacts its own.
pub(super) fn failure_reason(error: &BridgeError) -> &str {
    match error {
        BridgeError::ControlRpc { message, .. } => message,
        _ => "no valid reply from the launcher core",
    }
}

/// The menu's card for a friend's joinable world.
pub(super) fn friend_card(friend: &Friend) -> MenuFriendCard {
    let members = if friend.max_members > 0 {
        format!("{}/{} players", friend.members, friend.max_members)
    } else {
        format!("{} players", friend.members)
    };
    MenuFriendCard {
        gamertag: friend.gamertag.clone(),
        world_name: friend.world_name.clone(),
        members,
        xuid: friend.xuid.clone(),
        max_members: friend.max_members,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::Future,
        pin::pin,
        sync::atomic::{AtomicUsize, Ordering},
        task::{Context, Poll, Waker},
    };

    use tokio::sync::Notify;

    use super::*;

    /// Each request counts its start, then waits until its own gate is released.
    #[derive(Default)]
    struct GatedFeeds {
        started: AtomicUsize,
        counted: AtomicUsize,
        home: Notify,
        featured: Notify,
        realms: Notify,
        friends: Notify,
        fail: bool,
    }

    impl GatedFeeds {
        async fn answer<T: Default>(&self, gate: &Notify) -> Result<T, BridgeError> {
            self.started.fetch_add(1, Ordering::SeqCst);
            gate.notified().await;
            if self.fail {
                Err(BridgeError::ControlClosed)
            } else {
                Ok(T::default())
            }
        }
    }

    impl FeedSource for GatedFeeds {
        async fn home(&self) -> Result<Home, BridgeError> {
            self.answer(&self.home).await
        }
        async fn featured(
            &self,
            include_player_counts: bool,
        ) -> Result<Vec<FeaturedServer>, BridgeError> {
            if include_player_counts {
                self.counted.fetch_add(1, Ordering::SeqCst);
            }
            self.answer(&self.featured).await
        }
        async fn realms(&self) -> Result<Vec<Realm>, BridgeError> {
            self.answer(&self.realms).await
        }
        async fn friends(&self) -> Result<Vec<Friend>, BridgeError> {
            self.answer(&self.friends).await
        }
    }

    fn poll<F: Future>(future: std::pin::Pin<&mut F>) -> Poll<F::Output> {
        future.poll(&mut Context::from_waker(Waker::noop()))
    }

    fn published(shared: &Mutex<Snapshot>) -> [bool; 4] {
        let snapshot = shared.lock().unwrap();
        [
            snapshot.home.is_some(),
            snapshot.featured.is_some(),
            snapshot.realms.is_some(),
            snapshot.friends.is_some(),
        ]
    }

    #[test]
    fn featured_reloads_while_home_waits_and_each_feed_publishes_on_arrival() {
        let feeds = GatedFeeds::default();
        let shared = Mutex::new(Snapshot::default());
        let mut home = pin!(home_round(&feeds, &shared));
        let mut featured = pin!(featured_round(&feeds, &shared));
        assert!(poll(home.as_mut()).is_pending());
        assert!(poll(featured.as_mut()).is_pending());
        assert_eq!(feeds.started.load(Ordering::SeqCst), 2);
        assert_eq!(feeds.counted.load(Ordering::SeqCst), 0);

        feeds.featured.notify_one();
        assert_eq!(poll(featured.as_mut()), Poll::Ready(false));
        assert_eq!(published(&shared), [false, true, false, false]);
        shared.lock().unwrap().player_counts_visible = true;
        let mut counted = pin!(featured_round(&feeds, &shared));
        assert!(poll(counted.as_mut()).is_pending());
        assert_eq!(feeds.counted.load(Ordering::SeqCst), 1);
        feeds.featured.notify_one();
        assert_eq!(poll(counted.as_mut()), Poll::Ready(false));
        assert!(poll(home.as_mut()).is_pending());
        feeds.home.notify_one();
        let Poll::Ready((value, failed)) = poll(home.as_mut()) else {
            panic!("Home outlived its answer");
        };
        assert!(value.is_some() && !failed);

        let mut catalog = pin!(catalog_round(&feeds, &shared, 0));
        assert!(poll(catalog.as_mut()).is_pending());
        assert_eq!(feeds.started.load(Ordering::SeqCst), 5);
        feeds.friends.notify_one();
        assert!(poll(catalog.as_mut()).is_pending());
        assert_eq!(published(&shared), [true, true, false, true]);
        feeds.realms.notify_one();
        assert!(poll(catalog.as_mut()).is_ready());
        assert_eq!(published(&shared), [true; 4]);
    }

    #[test]
    fn a_failed_feed_reports_failure_without_publishing() {
        let feeds = GatedFeeds {
            fail: true,
            ..Default::default()
        };
        let shared = Mutex::new(Snapshot::default());
        let mut home = pin!(home_round(&feeds, &shared));
        let mut featured = pin!(featured_round(&feeds, &shared));
        assert!(poll(home.as_mut()).is_pending());
        assert!(poll(featured.as_mut()).is_pending());
        feeds.home.notify_one();
        feeds.featured.notify_one();
        let Poll::Ready((value, failed)) = poll(home.as_mut()) else {
            panic!("Home outlived its answer");
        };
        assert!(value.is_none() && failed);
        assert_eq!(poll(featured.as_mut()), Poll::Ready(true));
        assert_eq!(published(&shared), [false; 4]);
    }

    #[test]
    fn visible_details_request_counts_and_old_account_answers_are_discarded() {
        let feeds = GatedFeeds::default();
        let shared = Mutex::new(Snapshot {
            player_counts_visible: true,
            ..Default::default()
        });
        let mut home = pin!(home_round(&feeds, &shared));
        let mut featured = pin!(featured_round(&feeds, &shared));
        assert!(poll(home.as_mut()).is_pending());
        assert!(poll(featured.as_mut()).is_pending());
        assert_eq!(feeds.counted.load(Ordering::SeqCst), 1);
        shared.lock().unwrap().retire_account_data();
        feeds.home.notify_one();
        feeds.featured.notify_one();
        assert!(poll(home.as_mut()).is_ready());
        assert!(poll(featured.as_mut()).is_ready());
        assert_eq!(published(&shared), [false; 4]);
    }

    #[test]
    fn uncounted_reply_cannot_erase_counts_after_details_open() {
        let feeds = GatedFeeds::default();
        let previous = vec![FeaturedServer {
            player_count: Some(12_345),
            ..Default::default()
        }];
        let shared = Mutex::new(Snapshot {
            featured: Some(previous.clone()),
            ..Default::default()
        });
        let mut featured = pin!(featured_round(&feeds, &shared));
        assert!(poll(featured.as_mut()).is_pending());
        shared.lock().unwrap().player_counts_visible = true;
        feeds.featured.notify_one();
        assert_eq!(poll(featured.as_mut()), Poll::Ready(false));
        assert_eq!(shared.lock().unwrap().featured, Some(previous));
    }

    #[test]
    fn realm_membership_rejects_a_catalog_reply_started_before_acceptance() {
        let feeds = GatedFeeds::default();
        let shared = Mutex::new(Snapshot::default());
        let mut catalog = pin!(catalog_round(&feeds, &shared, 0));
        assert!(poll(catalog.as_mut()).is_pending());
        {
            let mut snapshot = shared.lock().unwrap();
            snapshot.realm_catalog_revision += 1;
            snapshot.realms = Some(vec![
                serde_json::from_value(serde_json::json!({
                    "name": "Accepted Realm", "state": "OPEN", "target": "realm_id/7"
                }))
                .unwrap(),
            ]);
        }
        feeds.realms.notify_one();
        feeds.friends.notify_one();
        assert!(poll(catalog.as_mut()).is_ready());
        let snapshot = shared.lock().unwrap();
        assert_eq!(snapshot.realms.as_ref().unwrap()[0].target, "realm_id/7");
    }

    /// The Social drawer keeps joinable worlds listed through an outage and says it failed.
    #[test]
    fn a_failed_friends_request_keeps_the_last_worlds_until_an_answer_replaces_them() {
        let world: Friend = serde_json::from_value(serde_json::json!({
            "gamertag": "River", "world_name": "Arena", "xuid": "1",
            "members": 1, "max_members": 8
        }))
        .unwrap();
        let shared = Mutex::new(Snapshot::default());
        shared.lock().unwrap().friends = Some(vec![world.clone()]);
        let round = |fail, generation| {
            let feeds = GatedFeeds {
                fail,
                ..Default::default()
            };
            feeds.realms.notify_one();
            feeds.friends.notify_one();
            assert!(poll(pin!(catalog_round(&feeds, &shared, generation))).is_ready());
            let snapshot = shared.lock().unwrap();
            (snapshot.friends_status, snapshot.friends.clone())
        };
        assert_eq!(round(true, 0), (FeedStatus::Failed, Some(vec![world])));
        assert_eq!(round(false, 0), (FeedStatus::Ready, Some(Vec::new())));
        shared.lock().unwrap().retire_account_data();
        assert_eq!(round(true, 0), (FeedStatus::Loading, None));
    }

    #[test]
    fn a_logged_failure_leaves_out_local_paths() {
        let error = BridgeError::InvalidEndpoint {
            path: "/home/player/control.sock".into(),
            reason: "not private".into(),
        };
        assert!(!failure_reason(&error).contains("player"));
        let refused = BridgeError::ControlRpc {
            code: -32000,
            message: "Service unavailable".into(),
        };
        assert_eq!(failure_reason(&refused), "Service unavailable");
    }

    /// Play must not poll account services, and opening menus often must not add requests.
    #[test]
    fn catalogs_are_requested_only_for_an_open_menu_and_at_most_once_an_interval() {
        let (waker, wakes) = crossbeam_channel::bounded(1);
        let mut catalogs = CatalogSchedule::new(waker);
        let start = Instant::now();
        assert!(!catalogs.begin(start), "no menu is open yet");
        catalogs.show(true, start);
        assert!(wakes.try_recv().is_ok(), "the first menu lists at once");
        assert!(catalogs.begin(start));

        catalogs.show(false, start);
        let due = start + CATALOG_INTERVAL;
        assert!(!catalogs.begin(due), "every menu is closed");
        catalogs.show(true, due - std::time::Duration::from_millis(1));
        assert!(wakes.try_recv().is_err(), "the lists are still fresh");
        catalogs.show(false, due);
        catalogs.show(true, due);
        assert!(wakes.try_recv().is_ok());
        catalogs.show(true, due);
        assert!(wakes.try_recv().is_err(), "an open menu wakes only once");
    }

    #[test]
    fn feed_changes_wake_immediately_and_shutdown_stops_waiting() {
        let (alive, stop) = crossbeam_channel::bounded(0);
        let (wake, changes) = crossbeam_channel::bounded(1);
        wake.try_send(()).unwrap();
        assert!(wait_changes(&stop, &changes, super::super::FEED_INTERVAL));
        drop(alive);
        assert!(!wait_changes(&stop, &changes, super::super::FEED_INTERVAL));
    }
}
