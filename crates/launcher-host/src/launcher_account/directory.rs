//! Loads the public server directory for the Servers tab, and matches the server being played
//! against it so that only a listed server's ID ever reaches the core.

use std::{
    io::Read,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bridge::CinnabarApiConfig;
use crossbeam_channel::{Receiver, Sender};
use launcher::menu::server_directory::ServerDirectory;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};

use super::{
    Snapshot,
    artwork::{self, FeedArt},
    feeds::wait_changes,
    publish, runtime,
};
use crate::cosmetics::{api_client, bounded, write_atomic};

/// Picks up changes for signed-out players, who get no notice, and after a missed notice.
const REFRESH_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// The API's edge cache lifetime, which is also the wait it asks for after a failure.
const RETRY_INTERVAL: Duration = Duration::from_secs(60);
/// Fetches spent waiting for the edge to serve an announced revision.
const CATCH_UP_FETCHES: u32 = 3;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Escaping at most doubles a JSON body when it is stored as a string beside its tag.
const MAX_CACHE_BYTES: u64 = 2 * MAX_BODY_BYTES as u64 + 4096;

/// Where the player is, kept on this device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Played<'a> {
    pub address: &'a str,
    /// The player joined from a partner row.
    pub placed: bool,
    /// False while still connecting, including between two servers of one network.
    pub in_world: bool,
}

/// The published directory, the newest announcement and the current destination.
#[derive(Default)]
pub(super) struct DirectoryState {
    directory: Arc<ServerDirectory>,
    /// The menu has not taken `directory` yet.
    unread: bool,
    pub(super) wake: Option<Sender<()>>,
    announced: u64,
    played: Option<(String, bool, bool)>,
    /// The listing whose play is in progress, which ends when the destination is withdrawn.
    playing: Option<String>,
    /// Wakes the worker that reports play.
    report: Option<Sender<()>>,
}

impl DirectoryState {
    /// A state that wakes `report` when what may be reported changes.
    pub(super) fn reporting(report: Sender<()>) -> Self {
        Self {
            report: Some(report),
            ..Self::default()
        }
    }

    /// Replaces the directory with the one in `body`.
    #[cfg(test)]
    pub(super) fn list(&mut self, body: &str) {
        self.directory = Arc::new(ServerDirectory::parse(body.as_bytes()).unwrap());
    }

    /// The newest directory, delivered once per change.
    pub(super) fn take(&mut self) -> Option<Arc<ServerDirectory>> {
        std::mem::take(&mut self.unread).then(|| Arc::clone(&self.directory))
    }

    /// Wakes the worker for a revision the API announced; zero means none yet.
    pub(super) fn announce(&mut self, revision: u64) {
        if self.announced == revision {
            return;
        }
        self.announced = revision;
        if let Some(wake) = &self.wake {
            let _ = wake.try_send(());
        }
    }

    /// Records where the player is. A change is reported at once, so an opt-out never waits.
    pub(super) fn set_played(&mut self, played: Option<Played<'_>>) {
        let current = self
            .played
            .as_ref()
            .map(|(address, placed, in_world)| Played {
                address,
                placed: *placed,
                in_world: *in_world,
            });
        if current != played {
            self.played =
                played.map(|played| (played.address.to_owned(), played.placed, played.in_world));
            if self.played.is_none() {
                self.playing = None;
            }
            if let Some(report) = &self.report {
                let _ = report.try_send(());
            }
        }
    }

    /// `config` naming the listed server being played, if any. A destination becomes something
    /// that is sent only here, and only a directory ID can come out. Connecting continues the play
    /// in progress, so changing servers within one network does not end it, but never starts one.
    pub(super) fn describe(&mut self, mut config: CinnabarApiConfig) -> CinnabarApiConfig {
        let listed = self
            .played
            .as_ref()
            .and_then(|(address, placed, in_world)| {
                let server = self.directory.find(address)?;
                let continues = self.playing.as_ref() == Some(&server.id);
                (*in_world || continues).then(|| (server.id.clone(), *placed))
            });
        self.playing = listed.as_ref().map(|(id, _)| id.clone());
        (config.server, config.placed) = listed.unwrap_or_default();
        config
    }
}

/// The last good response, stored whole so its tag can never describe another body.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
struct Cached {
    etag: Option<String>,
    body: String,
}

impl Cached {
    fn load(path: &Path) -> Option<(Self, ServerDirectory)> {
        let mut bytes = Vec::new();
        let file = std::fs::File::open(path).ok()?;
        file.take(MAX_CACHE_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_CACHE_BYTES {
            return None;
        }
        let cached: Self = serde_json::from_slice(&bytes).ok()?;
        if cached.body.len() > MAX_BODY_BYTES {
            return None;
        }
        let directory = ServerDirectory::parse(cached.body.as_bytes()).ok()?;
        Some((cached, directory))
    }
}

/// When to ask the API again.
struct Schedule {
    next: Instant,
    /// The announcement last acted on.
    followed: u64,
    catch_up: u32,
}

impl Schedule {
    fn new(now: Instant) -> Self {
        Self {
            next: now,
            followed: 0,
            catch_up: 0,
        }
    }

    /// Whether to fetch now: a refresh is due, or the API announced something new.
    fn due(&mut self, now: Instant, announced: u64) -> bool {
        if announced != self.followed {
            self.followed = announced;
            self.catch_up = CATCH_UP_FETCHES;
            return true;
        }
        now >= self.next
    }

    /// Plans the next fetch after one left `revision` loaded, or failed.
    fn fetched(&mut self, now: Instant, revision: Option<u64>) {
        let behind = revision.is_some_and(|revision| revision < self.followed) && self.catch_up > 0;
        self.catch_up = self.catch_up.saturating_sub(1);
        self.next = now
            + if behind || revision.is_none() {
                RETRY_INTERVAL
            } else {
                REFRESH_INTERVAL
            };
    }
}

/// Keeps the directory fresh until the link is gone. The menu never waits for it: the cached copy
/// shows first, and an outage leaves the last good one in place.
pub(super) fn poll(
    cache: &Path,
    artwork_dir: &Path,
    wake: Sender<()>,
    shared: &Mutex<Snapshot>,
    stop: &Receiver<()>,
    changes: &Receiver<()>,
) {
    let (Some(runtime), Ok(client)) = (runtime(), api_client()) else {
        return;
    };
    let art = FeedArt::start(artwork::feed_images(artwork_dir), wake);
    let (mut cached, mut directory) = Cached::load(cache).unzip();
    let mut schedule = Schedule::new(Instant::now());
    let mut failed = false;
    loop {
        while changes.try_recv().is_ok() {}
        publish_directory(shared, directory.as_ref(), &art);
        let announced = shared
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .directory
            .announced;
        if schedule.due(Instant::now(), announced) {
            let fetched = runtime.block_on(fetch(
                &client,
                bridge::contract::CINNABAR_API_BASE_URL,
                cached.as_ref(),
            ));
            match fetched {
                Ok(None) => failed = false,
                Ok(Some((response, latest))) => {
                    failed = false;
                    if latest.skipped > 0 {
                        tracing::warn!(
                            entries = latest.skipped,
                            "server directory entries skipped"
                        );
                    }
                    if let Err(error) = store(cache, &response) {
                        tracing::warn!(%error, "server directory not cached");
                    }
                    (cached, directory) = (Some(response), Some(latest));
                    publish_directory(shared, directory.as_ref(), &art);
                }
                Err(error) => {
                    if !std::mem::replace(&mut failed, true) {
                        tracing::warn!(%error, "server directory unavailable; keeping the last one");
                    }
                }
            }
            let revision = directory.as_ref().map(|directory| directory.revision);
            schedule.fetched(Instant::now(), revision.filter(|_| !failed));
        }
        let interval = schedule.next.saturating_duration_since(Instant::now());
        if !wait_changes(stop, changes, interval) {
            return;
        }
    }
}

/// Hands the menu `directory` with the artwork already on disk, if that differs from what it has.
fn publish_directory(shared: &Mutex<Snapshot>, directory: Option<&ServerDirectory>, art: &FeedArt) {
    let Some(mut directory) = directory.cloned() else {
        return;
    };
    art.fill_cached(directory.artwork().collect());
    publish(shared, |snapshot| {
        if *snapshot.directory.directory != directory {
            snapshot.directory.directory = Arc::new(directory);
            snapshot.directory.unread = true;
        }
    });
}

fn store(path: &Path, cached: &Cached) -> Result<(), String> {
    let bytes = serde_json::to_vec(cached).map_err(|error| error.to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    write_atomic(path, &bytes)
}

/// Asks for the directory, or `None` when `cached` is still current.
async fn fetch(
    client: &Client,
    origin: &str,
    cached: Option<&Cached>,
) -> Result<Option<(Cached, ServerDirectory)>, String> {
    let mut request = client.get(format!("{origin}/v1/servers"));
    if let Some(etag) = cached.and_then(|cached| cached.etag.as_deref()) {
        request = request.header("If-None-Match", etag);
    }
    let response = request.send().await.map_err(|error| error.to_string())?;
    if response.status() == StatusCode::NOT_MODIFIED {
        return Ok(None);
    }
    let etag = response
        .headers()
        .get("etag")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let body = bounded(response, MAX_BODY_BYTES).await?;
    let body = String::from_utf8(body).map_err(|error| error.to_string())?;
    let directory = ServerDirectory::parse(body.as_bytes()).map_err(|error| error.to_string())?;
    Ok(Some((Cached { etag, body }, directory)))
}

#[cfg(test)]
pub(super) mod tests;
