//! The Discord client: queued activity updates, join subscriptions, invites and join requests.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::thread::JoinHandle;

use crossbeam_channel::{Receiver, Sender};

use crate::{PresenceSettings, Publication, State, Target, ipc, unix_seconds};

/// A Discord user asking to join the player's game from their card.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JoinRequest {
    pub user_id: u64,
    /// The requester's Discord username.
    pub name: String,
}

/// Queues only changes; the IPC worker coalesces updates and applies Discord's rate limit.
pub struct Presence {
    connection: Arc<AtomicU64>,
    commands: Option<Sender<ipc::WorkerMessage>>,
    worker: Option<JoinHandle<()>>,
    joins: Receiver<String>,
    requests: Receiver<JoinRequest>,
    joins_enabled: Arc<AtomicBool>,
    publication: Publication,
    /// Launch time, shown in the menus and while joining.
    started_at: u64,
}

impl Presence {
    pub fn start(application_id: u64) -> Self {
        let connection = Arc::new(AtomicU64::new(0));
        let (commands, rx) = crossbeam_channel::unbounded();
        let (accepted, joins) = crossbeam_channel::unbounded();
        let (asked, requests) = crossbeam_channel::unbounded();
        let joins_enabled = Arc::new(AtomicBool::new(true));
        let shared = ipc::WorkerShared {
            application_id,
            connection: Arc::clone(&connection),
            joins_enabled: Arc::clone(&joins_enabled),
            joins: accepted,
            requests: asked,
        };
        let worker = std::thread::Builder::new()
            .name("discord-ipc".into())
            .spawn(move || ipc::run_worker(shared, rx))
            .ok();
        Self {
            connection,
            commands: Some(commands),
            worker,
            joins,
            requests,
            joins_enabled,
            publication: Publication::default(),
            started_at: unix_seconds(),
        }
    }

    /// `players` is how many are in the session now, for the party size.
    pub fn update(&mut self, state: State, target: Option<&Target>, players: Option<u32>) {
        self.update_with_settings(state, target, players, PresenceSettings::default());
    }

    /// Publishes the latest activity using the current Discord settings.
    pub fn update_with_settings(
        &mut self,
        state: State,
        target: Option<&Target>,
        players: Option<u32>,
        settings: PresenceSettings,
    ) {
        self.joins_enabled
            .store(settings.allow_joins, Ordering::Relaxed);
        if self.publication.changed_with_settings(
            state,
            self.connection.load(Ordering::Relaxed),
            target,
            players,
            unix_seconds(),
            settings,
        ) && let Some(commands) = &self.commands
        {
            let started_at = self.publication.playing_since.unwrap_or(self.started_at);
            let activity = state.activity_with_settings(started_at, target, players, settings);
            match serde_json::to_value(activity) {
                Ok(value) => {
                    let _ = commands.send(ipc::WorkerMessage::SetActivity(value));
                }
                Err(error) => {
                    tracing::warn!(%error, "could not serialize discord rich presence activity");
                }
            }
        }
    }

    /// The address of the most recent invite the player accepted in Discord.
    pub fn take_join(&self) -> Option<String> {
        if !self.joins_enabled.load(Ordering::Relaxed) {
            self.joins.try_iter().for_each(drop);
            return None;
        }
        self.joins.try_iter().last()
    }

    /// The next Discord user asking to join, in arrival order.
    pub fn take_join_request(&self) -> Option<JoinRequest> {
        if !self.joins_enabled.load(Ordering::Relaxed) {
            self.requests.try_iter().for_each(drop);
            return None;
        }
        self.requests.try_recv().ok()
    }

    /// Answers a join request: accepting sends the requester an invite to the current game.
    pub fn reply(&self, user_id: u64, accept: bool) {
        if self.joins_enabled.load(Ordering::Relaxed)
            && let Some(commands) = &self.commands
        {
            let _ = commands.send(ipc::WorkerMessage::Reply { user_id, accept });
        }
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        if let Some(commands) = self.commands.take() {
            let _ = commands.send(ipc::WorkerMessage::Shutdown);
        }
        if let Some(worker) = self.worker.take() {
            let _ = std::thread::Builder::new()
                .name("discord-shutdown".into())
                .spawn(move || {
                    let _ = worker.join();
                });
        }
    }
}
