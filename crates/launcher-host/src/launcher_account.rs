//! [`AccountControl`] over the core's launcher control endpoint. Workers poll
//! auth/events often, catalogs and Home/public feeds rarely. Profile has an
//! independent worker woken by opening, retry and account changes, so it never
//! waits on unrelated feeds. Server pings have their own worker too, since a dead
//! server takes seconds. Sign-out requests queue to the events worker.

use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use bridge::{
    self, Account, AuthState as CoreAuth, ConnectProgress, ConnectStage, FeaturedServer, Friend,
    Home, Message, MessageEvent, Profile, Realm, ServerPing,
};
use crossbeam_channel::{Receiver, Sender, bounded};

use super::account_control::{
    AccountControl, AccountEvent, RealmLeaveResponse, RealmMembershipResponse,
};
use launcher::menu::view::{
    ButtonArt, InboxItem, JoinStage, MenuGameCard, MenuHome, MenuProfile, ServerDetails,
    ServerTrustPrompt,
};
use launcher::menu::{
    auth::AuthState,
    view::{MenuFriendCard, MenuLanCard, MenuRealmCard, MenuServerCard},
};

mod artwork;
mod cinnabar_players;
mod directory;
mod feeds;
mod shared_players;
mod website_link;
pub use directory::Played;
use feeds::{CatalogSchedule, CoreFeeds, catalog_round};
pub use shared_players::SharedPlayerUpdates;
mod invites;
mod lan_worlds;
mod message_reports;
mod pings;
pub mod profile_worker;
mod realm_leave;
mod realm_membership;

#[cfg(all(test, unix))]
mod presence_polling_tests;
#[cfg(all(test, unix))]
mod profile_polling_tests;

/// How often auth state and events refresh.
const EVENT_INTERVAL: Duration = Duration::from_secs(1);
/// How often events refresh while a join is under way, so its progress bar moves smoothly.
const JOIN_EVENT_INTERVAL: Duration = Duration::from_millis(250);
/// How often the catalog lists refresh while a menu is open (they can take tens of seconds).
const CATALOG_INTERVAL: Duration = Duration::from_secs(30);
/// How often the screen feeds are read; the core answers from its catalog cache
/// and refreshes upstream on its own schedule, so this only picks up fresh data.
const FEED_INTERVAL: Duration = Duration::from_secs(30);
/// How soon a feed that failed is asked again.
const FEED_RETRY: Duration = Duration::from_secs(15);
/// The longest one feed waits for its artwork downloads, as the core bounded a refresh.
pub const ARTWORK_BUDGET: Duration = Duration::from_secs(40);

#[derive(Default)]
struct Snapshot {
    auth_generation: u64,
    catalogs: CatalogSchedule,
    /// Wakes featured details when their count subscription changes.
    feed_wake: Option<Sender<()>>,
    /// Wakes Home independently when its account identity changes.
    home_wake: Option<Sender<()>>,
    /// Wakes Profile independently when its account identity changes.
    profile_wake: Option<Sender<()>>,
    xbox_presence: bridge::XboxPresenceState,
    /// The Cinnabar API identity and visibility the events worker keeps the core configured with.
    cinnabar_api: Option<bridge::CinnabarApiConfig>,
    directory: directory::DirectoryState,
    shared_players: shared_players::Exchange,
    /// Roster identifiers the API reports as Cinnabar players; replaced whole on change.
    cinnabar_players: Arc<std::collections::HashSet<String>>,
    cinnabar_contributors: Arc<std::collections::HashSet<String>>,
    cinnabar_unverified: Arc<std::collections::HashSet<String>>,
    /// The `(session, revision)` roster last sent to the lookup worker.
    cinnabar_roster_key: Option<(u64, u64)>,
    account: Option<Account>,
    realms: Option<Vec<Realm>>,
    /// Prevents a catalog request started before acceptance from removing the new membership.
    realm_catalog_revision: u64,
    friends: Option<Vec<Friend>>,
    /// Delivered once per fetch.
    featured: Option<Vec<FeaturedServer>>,
    player_counts_visible: bool,
    profile: Option<Result<Profile, ()>>,
    ping_targets: Arc<[String]>,
    pings: Option<Vec<ServerPing>>,
    /// The Worlds tab shows, so the LAN worker lists the local network.
    lan_visible: bool,
    /// Wakes the LAN worker when the tab appears.
    lan_wake: Option<Sender<()>>,
    /// Delivered once per listing.
    lan_worlds: Option<Vec<bridge::LanWorld>>,
    home: Option<Home>,
    events: Vec<AccountEvent>,
    last_disconnect: Option<u64>,
    connect: Option<ConnectProgress>,
    server_trust: Option<bridge::ServerTrustPrompt>,
    /// The prompt last answered, hidden until the core withdraws it.
    answered_trust: Option<u64>,
    /// The menu is connecting, so the events worker polls faster.
    joining: bool,
    /// The invite screen's friends list, delivered once per request.
    people: Option<Result<Vec<bridge::Person>, ()>>,
    realm_membership: Option<RealmMembershipResponse>,
    realm_leave: Option<RealmLeaveResponse>,
}

impl Snapshot {
    /// Retires values tied to the old account before accepting responses for another identity.
    fn retire_account_data(&mut self) {
        self.shared_players = shared_players::Exchange::default();
        self.auth_generation = self.auth_generation.wrapping_add(1);
        self.realms = None;
        self.friends = None;
        self.featured = None;
        self.profile = None;
        self.people = None;
        self.realm_membership = None;
        self.realm_leave = None;
        self.home = None;
        self.catalogs.wake();
        if let Some(wake) = &self.profile_wake {
            let _ = wake.try_send(());
        }
        if let Some(wake) = &self.feed_wake {
            let _ = wake.try_send(());
        }
        if let Some(wake) = &self.home_wake {
            let _ = wake.try_send(());
        }
    }

    /// Advances the identity boundary when the core changes account or sign-in state.
    fn set_account(&mut self, account: Account) {
        if self.account.as_ref().is_none_or(|old| {
            old.state != account.state
                || old.gamertag != account.gamertag
                || old.xuid != account.xuid
        }) {
            self.retire_account_data();
        }
        self.account = Some(account);
    }
}

/// The menu's link to a running core's launcher control endpoint.
pub struct LauncherAccount {
    snapshot: Arc<Mutex<Snapshot>>,
    sign_out: Sender<()>,
    profile_refresh: Sender<()>,
    message_reports: Sender<MessageEvent>,
    invites: Sender<invites::Request>,
    realm_membership: tokio::sync::mpsc::UnboundedSender<realm_membership::Request>,
    realm_leave: tokio::sync::mpsc::UnboundedSender<realm_leave::Request>,
    cinnabar_rosters: Sender<cinnabar_players::Roster>,
    /// Dropping it stops the catalog and feed workers.
    _alive: Sender<()>,
    socket_dir: PathBuf,
}

impl LauncherAccount {
    /// Start polling the control endpoint under `socket_dir`, caching artwork under `artwork`;
    /// the workers stop when this is dropped. Events, the slow catalog and the screen feeds
    /// each poll on their own worker, publishing every answer as it arrives. The public server
    /// directory loads only with a file to cache it in, `servers`.
    pub fn new(socket_dir: PathBuf, artwork: PathBuf, servers: Option<PathBuf>) -> Self {
        let (catalog_wake, catalog_changes) = bounded(1);
        let (feed_wake, feed_changes) = bounded(1);
        let (home_wake, home_changes) = bounded(1);
        let (profile_refresh, profile_requests) = bounded(1);
        let (lan_wake, lan_changes) = bounded(1);
        let (report, reports) = bounded(1);
        let snapshot = Arc::new(Mutex::new(Snapshot {
            directory: directory::DirectoryState::reporting(report),
            lan_wake: Some(lan_wake),
            catalogs: CatalogSchedule::new(catalog_wake),
            feed_wake: Some(feed_wake.clone()),
            home_wake: Some(home_wake.clone()),
            profile_wake: Some(profile_refresh.clone()),
            ..Default::default()
        }));
        let (sign_out, requests) = bounded(1);
        let (alive, stop) = bounded(0);
        let message_reports = message_reports::start(socket_dir.clone(), stop.clone());
        let invites = invites::start(
            socket_dir.clone(),
            artwork.clone(),
            Arc::clone(&snapshot),
            stop.clone(),
        );
        let realm_membership = realm_membership::start(socket_dir.clone(), Arc::clone(&snapshot));
        let realm_leave = realm_leave::start(socket_dir.clone(), Arc::clone(&snapshot));
        let cinnabar_rosters = cinnabar_players::start(socket_dir.clone(), Arc::clone(&snapshot));
        let shared = Arc::clone(&snapshot);
        let dir = socket_dir.clone();
        thread::spawn(move || poll_events(&dir, &shared, &requests, &reports));
        let (shared, dir, until) = (Arc::clone(&snapshot), socket_dir.clone(), stop.clone());
        thread::spawn(move || pings::poll(&dir, &shared, &until));
        let (shared, dir, until) = (Arc::clone(&snapshot), socket_dir.clone(), stop.clone());
        thread::spawn(move || poll_catalog(&dir, &shared, &until, &catalog_changes));
        let (shared, dir, until) = (Arc::clone(&snapshot), socket_dir.clone(), stop.clone());
        let (art, wake) = (artwork.clone(), feed_wake.clone());
        thread::spawn(move || {
            feeds::poll_featured(&dir, &art, wake, &shared, &until, &feed_changes)
        });
        let (shared, dir, until) = (Arc::clone(&snapshot), socket_dir.clone(), stop.clone());
        let (art, wake) = (artwork.clone(), home_wake.clone());
        thread::spawn(move || feeds::poll_home(&dir, &art, wake, &shared, &until, &home_changes));
        let _ = shared_players::start(socket_dir.clone(), Arc::clone(&snapshot), stop.clone());
        let (shared, dir, until) = (Arc::clone(&snapshot), socket_dir.clone(), stop.clone());
        thread::spawn(move || lan_worlds::poll(&dir, &shared, &until, &lan_changes));
        if let Some(cache) = servers {
            let (wake, changes) = bounded(1);
            publish(&snapshot, |snapshot| {
                snapshot.directory.wake = Some(wake.clone())
            });
            let (shared, art, until) = (Arc::clone(&snapshot), artwork.clone(), stop.clone());
            thread::spawn(move || directory::poll(&cache, &art, wake, &shared, &until, &changes));
        }
        let (shared, dir) = (Arc::clone(&snapshot), socket_dir.clone());
        thread::spawn(move || {
            profile_worker::poll(&dir, &artwork, &shared, &stop, &profile_requests)
        });
        Self {
            snapshot,
            sign_out,
            profile_refresh,
            message_reports,
            invites,
            realm_membership,
            realm_leave,
            cinnabar_rosters,
            _alive: alive,
            socket_dir,
        }
    }

    /// Publishes the newest committed world activity for the control worker.
    pub fn set_xbox_presence(&self, state: bridge::XboxPresenceState) {
        publish(&self.snapshot, |snapshot| snapshot.xbox_presence = state);
    }

    /// Keeps the core's Cinnabar API connection on `channel`, showing this player when `visible`.
    pub fn set_cinnabar_api(&self, channel: update_manifest::channel::Channel, visible: bool) {
        self.with(|snapshot| {
            if snapshot
                .cinnabar_api
                .as_ref()
                .is_some_and(|config| config.channel == channel.name() && config.visible == visible)
            {
                return;
            }
            snapshot.cinnabar_api = Some(bridge::CinnabarApiConfig {
                client_version: env!("CARGO_PKG_VERSION").to_owned(),
                client_build: update_manifest::build_number(),
                channel: channel.name().to_owned(),
                visible,
                server: String::new(),
                placed: false,
            });
        });
    }

    /// Reports play on `played` if the directory lists it; the address stays in this process.
    pub fn set_played_server(&self, played: Option<Played<'_>>) {
        self.with(|snapshot| snapshot.directory.set_played(played));
    }

    /// Asks which of the server roster's identities are Cinnabar players when `(session, revision)` is new;
    /// answers are cached per session.
    pub fn set_cinnabar_roster(
        &self,
        session: u64,
        revision: u64,
        identities: impl IntoIterator<Item = String>,
    ) {
        let key = Some((session, revision));
        let changed = self.with(|snapshot| {
            let previous = std::mem::replace(&mut snapshot.cinnabar_roster_key, key);
            if previous.map(|key| key.0) != Some(session) {
                snapshot.cinnabar_players = Arc::default();
                snapshot.cinnabar_contributors = Arc::default();
                snapshot.cinnabar_unverified = Arc::default();
            }
            previous != key
        });
        if changed {
            let identities: Vec<String> = identities.into_iter().collect();
            tracing::debug!(players = identities.len(), "Cinnabar roster submitted");
            if self
                .cinnabar_rosters
                .send(cinnabar_players::Roster {
                    session,
                    identities,
                })
                .is_err()
            {
                tracing::debug!("Cinnabar roster worker stopped");
            }
        }
    }

    /// Roster identifiers the API reports as Cinnabar players; the `Arc` changes only with the set.
    pub fn cinnabar_players(&self) -> Arc<std::collections::HashSet<String>> {
        self.with(|snapshot| Arc::clone(&snapshot.cinnabar_players))
    }

    /// The reported players' XUIDs and UUIDs that belong to contributors.
    pub fn cinnabar_contributors(&self) -> Arc<std::collections::HashSet<String>> {
        self.with(|snapshot| Arc::clone(&snapshot.cinnabar_contributors))
    }

    /// The reported players' XUIDs and UUIDs whose build did not prove release CI made it.
    pub fn cinnabar_unverified(&self) -> Arc<std::collections::HashSet<String>> {
        self.with(|snapshot| Arc::clone(&snapshot.cinnabar_unverified))
    }

    /// The control endpoint directory this link polls.
    pub fn socket_dir(&self) -> &std::path::Path {
        &self.socket_dir
    }

    fn with<T>(&self, read: impl FnOnce(&mut Snapshot) -> T) -> T {
        let mut snapshot = self
            .snapshot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        read(&mut snapshot)
    }
}

fn runtime() -> Option<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()
}

fn publish(shared: &Mutex<Snapshot>, write: impl FnOnce(&mut Snapshot)) {
    write(&mut shared.lock().unwrap_or_else(|poison| poison.into_inner()));
}

/// Captures the identity boundary before an account-dependent request starts.
fn auth_generation(shared: &Mutex<Snapshot>) -> u64 {
    shared
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .auth_generation
}

/// Publishes a worker response under the identity that requested it.
fn publish_account(shared: &Mutex<Snapshot>, generation: u64, write: impl FnOnce(&mut Snapshot)) {
    let mut snapshot = shared.lock().unwrap_or_else(|poison| poison.into_inner());
    if snapshot.auth_generation == generation {
        write(&mut snapshot);
    }
}

/// Waits `interval`; `false` once the link is gone.
fn wait(stop: &Receiver<()>, interval: Duration) -> bool {
    !matches!(
        stop.recv_timeout(interval),
        Err(crossbeam_channel::RecvTimeoutError::Disconnected)
    )
}

/// Waits for the next catalog poll, an identity change, or the link being dropped.
fn wait_catalog(stop: &Receiver<()>, changes: &Receiver<()>) -> bool {
    crossbeam_channel::select! {
        recv(stop) -> _ => false,
        recv(changes) -> result => result.is_ok(),
        default(CATALOG_INTERVAL) => true,
    }
}

/// Polls until `requests`, which asks for a sign-out, closes. `reports` ends a wait early.
fn poll_events(
    socket_dir: &std::path::Path,
    shared: &Mutex<Snapshot>,
    requests: &Receiver<()>,
    reports: &Receiver<()>,
) {
    let Some(runtime) = runtime() else {
        return;
    };
    let mut sent_presence = None;
    let mut presence_failed = false;
    let mut sent_cinnabar = None;
    let mut seen_release = None;
    loop {
        let joining = shared
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .joining;
        let interval = if joining {
            JOIN_EVENT_INTERVAL
        } else {
            EVENT_INTERVAL
        };
        crossbeam_channel::select! {
            recv(requests) -> request => match request {
                Ok(()) => {
                    let _ = runtime.block_on(bridge::sign_out(socket_dir));
                }
                Err(_) => return,
            },
            recv(reports) -> _ => {}
            default(interval) => {}
        }
        let presence = shared
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .xbox_presence
            .clone();
        if sent_presence.as_ref() != Some(&presence) {
            let sent = runtime.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(2),
                    bridge::report_xbox_presence(socket_dir, &presence),
                )
                .await
            });
            if matches!(sent, Ok(Ok(()))) {
                sent_presence = Some(presence);
                presence_failed = false;
            } else if !presence_failed {
                tracing::warn!("Xbox presence control unavailable; retrying");
                presence_failed = true;
            }
        }
        let cinnabar = {
            let mut snapshot = shared.lock().unwrap_or_else(|poison| poison.into_inner());
            let config = snapshot.cinnabar_api.clone();
            config.map(|config| snapshot.directory.describe(config))
        };
        if let Some(config) = &cinnabar
            && sent_cinnabar.as_ref() != Some(config)
        {
            let sent = runtime.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(2),
                    bridge::configure_cinnabar_api(socket_dir, config),
                )
                .await
            });
            // A lost reply leaves unknown what the core holds, so the next state is always sent.
            sent_cinnabar = matches!(sent, Ok(Ok(()))).then(|| config.clone());
        }
        let generation = auth_generation(shared);
        if let Ok(events) = runtime.block_on(bridge::poll_events(socket_dir)) {
            if let Some(release) = new_release(&mut seen_release, events.cinnabar_release.as_ref())
            {
                crate::lifecycle::update::release_published(release);
            }
            publish(shared, |snapshot| {
                snapshot
                    .directory
                    .announce(events.cinnabar_servers_revision);
                if let Some(disconnect) = events.disconnect
                    && snapshot.last_disconnect != Some(disconnect.sequence)
                {
                    // The first poll only records the standing disconnect.
                    if snapshot.last_disconnect.is_some() {
                        // An empty message reads as vanilla's no-reason line.
                        let reason = disconnect.message.trim().to_owned();
                        snapshot.events.push(AccountEvent::Disconnected { reason });
                    }
                    snapshot.last_disconnect = Some(disconnect.sequence);
                }
                snapshot.last_disconnect.get_or_insert(0);
                snapshot.connect = events.connect;
                snapshot.server_trust = events.server_trust;
            });
            publish_account(shared, generation, |snapshot| {
                snapshot.set_account(events.auth);
            });
        }
    }
}

/// The announced release when its identity differs from the last one seen.
fn new_release<'a>(
    seen: &mut Option<bridge::CinnabarRelease>,
    latest: Option<&'a bridge::CinnabarRelease>,
) -> Option<&'a bridge::CinnabarRelease> {
    let latest = latest?;
    if seen.as_ref() == Some(latest) {
        return None;
    }
    *seen = Some(latest.clone());
    Some(latest)
}

fn poll_catalog(
    socket_dir: &std::path::Path,
    shared: &Mutex<Snapshot>,
    stop: &Receiver<()>,
    changes: &Receiver<()>,
) {
    let Some(runtime) = runtime() else {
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

/// A feed's value, or `None` after logging which feed failed; the core logs the
/// upstream cause, redacted.
fn settle<T, E: std::fmt::Display>(
    feed: &str,
    result: Result<T, E>,
    failed: &mut bool,
) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            *failed = true;
            tracing::warn!(feed, %error, "launcher feed failed; retrying soon");
            None
        }
    }
}

/// Button-art surfaces the start screen shows, reported once per message instance.
const SHOWN_SURFACES: [&str; 1] = [bridge::contract::MESSAGE_SURFACE_PLAY_BUTTON];

fn report_impressions(
    runtime: &tokio::runtime::Runtime,
    socket_dir: &std::path::Path,
    home: &Home,
    reported: &mut HashSet<String>,
) {
    for message in &home.messages {
        if !SHOWN_SURFACES.contains(&message.surface.as_str())
            || !reported.insert(message.instance_id.clone())
        {
            continue;
        }
        let event = MessageEvent {
            event_type: bridge::contract::MESSAGE_EVENT_IMPRESSION.to_owned(),
            instance_id: message.instance_id.clone(),
            report_id: message.report_id.clone(),
            button_id: String::new(),
        };
        let _ = runtime.block_on(bridge::report_message_event(socket_dir, &event));
    }
}

/// The start screen's view of the core's home feed.
pub fn menu_home(home: &Home) -> MenuHome {
    let art = |surface: &str| {
        home.messages
            .iter()
            .find(|message| message.surface == surface)
            .map(button_art)
    };
    MenuHome {
        play_art: art(bridge::contract::MESSAGE_SURFACE_PLAY_BUTTON),
        inbox_unread: home
            .inbox
            .categories
            .iter()
            .filter(|category| launcher::menu::inbox::category_index(&category.kind).is_some())
            .fold(0_u32, |total, category| {
                total.saturating_add(category.unread)
            }),
        inbox_counts: home
            .inbox
            .categories
            .iter()
            .filter_map(|category| {
                Some((
                    launcher::menu::inbox::category_index(&category.kind)?,
                    category.unread,
                ))
            })
            .collect(),
        realm_invites: home.realm_invites,
        persona_head: home.persona_head.path.clone(),
        inbox: home
            .messages
            .iter()
            .filter(|message| {
                message.surface == bridge::contract::MESSAGE_SURFACE_INBOX_MESSAGE
                    && launcher::menu::inbox::category_index(&message.category).is_some()
            })
            .map(|message| InboxItem {
                instance_id: message.instance_id.clone(),
                report_id: message.report_id.clone(),
                received: message.received.clone(),
                source: message.sender.clone(),
                header: message.header.clone(),
                body: message.body.clone(),
                category: message.category.clone(),
                unread: !message
                    .status
                    .eq_ignore_ascii_case(bridge::contract::MESSAGE_STATUS_READ),
            })
            .collect(),
    }
}

/// Sorts a tile's images into the button's layers by their ids (hover, foreground).
fn button_art(message: &Message) -> ButtonArt {
    let mut art = ButtonArt {
        banner: message.banner.clone(),
        colors: message.colors.clone(),
        ..ButtonArt::default()
    };
    for image in message.images.iter().filter(|image| !image.path.is_empty()) {
        let id = image.id.to_ascii_lowercase();
        if id.contains(bridge::contract::MESSAGE_ART_BANNER) {
            art.banner_texture = image.path.clone();
            continue;
        }
        let hover = id.contains(bridge::contract::MESSAGE_ART_HOVER);
        let foreground = id.contains(bridge::contract::MESSAGE_ART_FORE)
            || id.contains(bridge::contract::MESSAGE_ART_FG);
        let slot = match (hover, foreground) {
            (true, true) => &mut art.hover_foreground,
            (true, false) => &mut art.hover_background,
            (false, true) => &mut art.default_foreground,
            (false, false) => &mut art.default_background,
        };
        if slot.is_empty() {
            *slot = image.path.clone();
        }
    }
    art
}

/// The core's account state as the menu's sign-in state; an offline core
/// knows nothing about the account, so the auth supervisor's state stands.
fn auth_state(account: &Account) -> Option<AuthState> {
    Some(match account.state {
        CoreAuth::Offline => return None,
        CoreAuth::SignedOut => AuthState::SignedOut,
        CoreAuth::AwaitingCode => AuthState::AwaitingCode {
            uri: account.verification_uri.clone().unwrap_or_default(),
            code: account.user_code.clone().unwrap_or_default(),
        },
        CoreAuth::SignedIn => AuthState::Authenticated,
        CoreAuth::Failed => AuthState::Failed(account.reason.clone().unwrap_or_default()),
    })
}

fn join_stage(progress: &ConnectProgress) -> JoinStage {
    match progress.stage {
        ConnectStage::Realm => JoinStage::Realm,
        ConnectStage::Idle | ConnectStage::Connecting => JoinStage::Connecting,
        ConnectStage::Packs => JoinStage::Packs {
            done: progress.packs_done,
            total: progress.packs_total,
            received_bytes: progress.received_bytes,
            total_bytes: progress.total_bytes,
        },
    }
}

fn friend_card(friend: &Friend) -> MenuFriendCard {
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

impl AccountControl for LauncherAccount {
    fn set_player_counts_visible(&mut self, visible: bool) {
        self.with(|snapshot| {
            if snapshot.player_counts_visible != visible {
                snapshot.player_counts_visible = visible;
                if let Some(wake) = &snapshot.feed_wake {
                    let _ = wake.try_send(());
                }
            }
        });
    }

    fn account_status(&mut self) -> Option<AuthState> {
        self.with(|snapshot| snapshot.account.as_ref().and_then(auth_state))
    }

    fn account_xuid(&mut self) -> Option<String> {
        self.with(|snapshot| {
            let account = snapshot.account.as_ref()?;
            let xuid = account.xuid.as_ref().filter(|xuid| !xuid.is_empty())?;
            (account.state == CoreAuth::SignedIn).then(|| xuid.clone())
        })
    }

    fn link_website(
        &mut self,
        generation: u64,
        xuid: String,
        code: String,
    ) -> Option<Receiver<bridge::WebsiteLinkStatus>> {
        let shared = Arc::clone(&self.snapshot);
        let dir = self.socket_dir.clone();
        let (send, receive) = bounded(1);
        // No permanent worker or retry queue. Only an explicit submit starts a control call.
        thread::Builder::new()
            .name("website-link".into())
            .spawn(move || {
                let Some(runtime) = runtime() else { return };
                if auth_generation(&shared) != generation {
                    return;
                }
                let result = runtime.block_on(async {
                    tokio::time::timeout(
                        Duration::from_secs(15),
                        website_link::submit(&dir, &xuid, &code),
                    )
                    .await
                });
                if let Ok(Some(status)) = result
                    && auth_generation(&shared) == generation
                {
                    let _ = send.send(status);
                }
            })
            .ok()?;
        Some(receive)
    }

    fn join_stage(&mut self) -> Option<JoinStage> {
        self.with(|snapshot| snapshot.connect.as_ref().map(join_stage))
    }

    fn set_joining(&mut self, joining: bool) {
        self.with(|snapshot| snapshot.joining = joining);
    }

    fn server_trust(&mut self) -> Option<ServerTrustPrompt> {
        self.with(|snapshot| {
            let prompt = snapshot.server_trust.as_ref()?;
            (snapshot.answered_trust != Some(prompt.id)).then(|| ServerTrustPrompt {
                id: prompt.id,
                url: prompt.url.clone(),
                from_session_core: false,
            })
        })
    }

    fn answer_server_trust(&mut self, id: u64, trusted: bool) {
        self.with(|snapshot| snapshot.answered_trust = Some(id));
        let snapshot = Arc::clone(&self.snapshot);
        super::server_trust::send(self.socket_dir.clone(), id, trusted, move || {
            let mut snapshot = snapshot.lock().unwrap_or_else(|poison| poison.into_inner());
            if snapshot.answered_trust == Some(id) {
                snapshot.answered_trust = None;
            }
        });
    }

    fn account_generation(&mut self) -> Option<u64> {
        Some(self.with(|snapshot| snapshot.auth_generation))
    }

    fn realms(&mut self) -> Option<Vec<MenuRealmCard>> {
        self.with(|snapshot| {
            snapshot
                .realms
                .as_ref()
                .map(|realms| realms.iter().map(realm_membership::realm_card).collect())
        })
    }

    fn friends(&mut self) -> Option<Vec<MenuFriendCard>> {
        self.with(|snapshot| {
            snapshot
                .friends
                .as_ref()
                .map(|friends| friends.iter().map(friend_card).collect())
        })
    }

    fn set_lan_worlds_visible(&mut self, visible: bool) {
        self.with(|snapshot| {
            if snapshot.lan_visible == visible {
                return;
            }
            snapshot.lan_visible = visible;
            snapshot.lan_worlds = None;
            if let (true, Some(wake)) = (visible, &snapshot.lan_wake) {
                let _ = wake.try_send(());
            }
        });
    }

    fn lan_worlds(&mut self) -> Option<Vec<MenuLanCard>> {
        let worlds = self.with(|snapshot| snapshot.lan_worlds.take())?;
        Some(worlds.iter().map(lan_worlds::lan_card).collect())
    }

    fn sign_out(&mut self) -> bool {
        let queued = self.sign_out.try_send(()).is_ok();
        if queued {
            // The signed-in lists and status are stale from here on.
            self.with(|snapshot| {
                snapshot.retire_account_data();
                snapshot.account = None;
            });
        }
        queued
    }

    fn poll_event(&mut self) -> Option<AccountEvent> {
        self.with(|snapshot| (!snapshot.events.is_empty()).then(|| snapshot.events.remove(0)))
    }

    fn featured(&mut self) -> Option<Vec<(MenuServerCard, ServerDetails)>> {
        let servers = self.with(|snapshot| snapshot.featured.take())?;
        Some(servers.iter().map(featured_card).collect())
    }

    fn server_directory(
        &mut self,
    ) -> Option<Arc<launcher::menu::server_directory::ServerDirectory>> {
        self.with(|snapshot| snapshot.directory.take())
    }

    /// Queues an inbox action on the dedicated reporting worker.
    fn report_message(&mut self, event: MessageEvent) {
        let _ = self.message_reports.send(event);
    }

    fn home(&mut self) -> Option<MenuHome> {
        self.with(|snapshot| snapshot.home.take())
            .map(|home| menu_home(&home))
    }

    fn set_catalogs_shown(&mut self, shown: bool) {
        self.with(|snapshot| snapshot.catalogs.show(shown, Instant::now()));
    }

    fn set_ping_targets(&mut self, targets: Arc<[String]>) {
        self.with(|snapshot| snapshot.ping_targets = targets);
    }

    fn pings(&mut self) -> Option<Vec<ServerPing>> {
        self.with(|snapshot| snapshot.pings.take())
    }

    /// Wakes only Profile when opened or retried, without replaying Home impressions.
    fn refresh_profile(&mut self) {
        if matches!(
            self.profile_refresh.try_send(()),
            Err(crossbeam_channel::TrySendError::Disconnected(_))
        ) {
            self.with(|snapshot| snapshot.profile = Some(Err(())));
            profile_worker::log_unavailable("worker_unavailable");
        }
    }

    fn profile(&mut self) -> Option<MenuProfile> {
        let profile = self.with(|snapshot| snapshot.profile.take())?;
        let Ok(profile) = profile else {
            return Some(MenuProfile::unavailable());
        };
        Some(MenuProfile {
            loaded: true,
            unavailable: false,
            xuid: profile.xuid,
            statistics_loaded: true,
            statistics_error: profile.statistics.is_none(),
            achievements_loaded: true,
            achievements_error: profile.achievements.is_none(),
            achievements: profile.achievements,
            gamertag: profile.gamertag,
            picture_path: profile.gamerpic.path,
            avatar_path: profile.avatar.path,
            avatar_loaded: true,
            avatar_error: profile.avatar_error,
            featured_screenshot_path: profile.featured_screenshot.path,
            featured_screenshot_loaded: true,
            featured_screenshot_error: profile.featured_screenshot_error,
            real_name: profile.real_name,
            presence: profile.presence_text,
            gamerscore: profile.gamerscore,
            friends: profile.friends,
            followers: profile.followers,
            statistics: profile.statistics,
        })
    }

    fn request_realm_membership(&mut self, ticket: u64, code: String, accept: bool) -> bool {
        self.request_realm_membership_control(ticket, code, accept)
    }
    fn cancel_realm_membership(&mut self) {
        self.cancel_realm_membership_control();
    }
    fn realm_membership(&mut self) -> Option<RealmMembershipResponse> {
        self.realm_membership_control()
    }
    fn request_realm_leave(&mut self, ticket: u64, realm_id: u32) -> bool {
        self.request_realm_leave_control(ticket, realm_id)
    }
    fn realm_leave(&mut self) -> Option<RealmLeaveResponse> {
        self.realm_leave_control()
    }

    fn request_people(&mut self) {
        let _ = self.invites.send(invites::Request::People);
    }

    fn people(&mut self) -> Option<Result<Vec<launcher::menu::invite::Friend>, ()>> {
        let people = self.with(|snapshot| snapshot.people.take())?;
        Some(people.map(|people| people.into_iter().map(Into::into).collect()))
    }

    fn send_invites(&mut self, xuids: Vec<String>) {
        let _ = self.invites.send(invites::Request::Send(xuids));
    }
}

/// Splits the core's featured entry into its menu card and selected details.
fn featured_card(server: &FeaturedServer) -> (MenuServerCard, ServerDetails) {
    let card = MenuServerCard {
        name: server.name.clone(),
        address: server.address.clone(),
        caption: server.caption.clone(),
        image_path: server.logo.path.clone(),
        icon: None,
    };
    let details = ServerDetails {
        group: server.group.clone(),
        player_count: server.player_count,
        description: server.description.clone(),
        banner: server.background.path.clone(),
        news_title: server.news_title.clone(),
        news: server.news.clone(),
        screenshots: server
            .screenshots
            .iter()
            .filter(|shot| !shot.path.is_empty())
            .map(|shot| shot.path.clone())
            .collect(),
        games: server
            .games
            .iter()
            .map(|game| MenuGameCard {
                title: game.title.clone(),
                subtitle: game.subtitle.clone(),
                description: game.description.clone(),
                image_path: game.image.path.clone(),
            })
            .collect(),
        logo_url: server.logo.url.clone(),
    };
    (card, details)
}

#[cfg(test)]
mod tests;
