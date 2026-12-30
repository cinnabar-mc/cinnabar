//! Coalesced nearby player exchange on the account API, independent of slow launcher services.
use super::*;
use bridge::contract::{
    CinnabarPlayerState, CinnabarPlayerUpdates, CinnabarRemoteEmote, CinnabarRemoteLoadout,
};
use std::sync::atomic::{AtomicU64, Ordering};

const STALE_EXCHANGE_MS: u64 = 5_000;

#[derive(Default)]
pub(super) struct Exchange {
    session: Option<u64>,
    local: Option<CinnabarPlayerState>,
    remote: Arc<CinnabarPlayerUpdates>,
    loadout_generation: u64,
    received: Option<Instant>,
    updated: Option<Instant>,
}

impl Exchange {
    /// Only a changed loadout invalidates slot resolution, even across account replacements.
    fn receive(&mut self, remote: CinnabarPlayerUpdates, now: Instant) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if remote.loadouts != self.remote.loadouts {
            self.loadout_generation = NEXT.fetch_add(1, Ordering::Relaxed);
        }
        self.remote = Arc::new(remote);
        self.received = Some(now);
    }

    /// Samples leases once so the whole frame sees the same expiry boundary.
    fn sample(&self, signed_in: bool, now: Instant) -> SharedPlayerUpdates {
        let age = self.received.map_or(u64::MAX, |time| {
            u64::try_from(now.saturating_duration_since(time).as_millis()).unwrap_or(u64::MAX)
        });
        SharedPlayerUpdates {
            remote: self.remote.clone(),
            age,
            signed_in,
            loadout_generation: self.loadout_generation,
        }
    }
}

/// One immutable account reply with playback and ownership sampled at frame time.
pub struct SharedPlayerUpdates {
    remote: Arc<CinnabarPlayerUpdates>,
    age: u64,
    signed_in: bool,
    loadout_generation: u64,
}

impl SharedPlayerUpdates {
    /// Zero denotes an expired or absent loadout snapshot.
    pub fn loadouts(&self) -> (u64, &[CinnabarRemoteLoadout]) {
        if self.age < STALE_EXCHANGE_MS {
            (self.loadout_generation, &self.remote.loadouts)
        } else {
            (0, &[])
        }
    }

    /// Paid grants expire with the account reply or on sign-out.
    pub fn ownership(&self) -> (&str, &[String]) {
        if self.signed_in && self.age < STALE_EXCHANGE_MS {
            (&self.remote.ownership_xuid, &self.remote.owned_cosmetics)
        } else {
            ("", &[])
        }
    }

    /// Returns each unexpired clip with its current elapsed milliseconds.
    pub fn emotes(&self) -> impl Iterator<Item = (&CinnabarRemoteEmote, u64)> {
        self.remote
            .emotes
            .iter()
            .filter(|value| self.age < value.valid_for_ms)
            .map(|value| (value, value.elapsed_ms.saturating_add(self.age)))
    }
}

impl LauncherAccount {
    /// Replaces nearby subscriptions and clears old answers at every game-session boundary.
    pub fn set_shared_players(&self, session: u64, state: CinnabarPlayerState) {
        publish(&self.snapshot, |snapshot| {
            let exchange = &mut snapshot.shared_players;
            if exchange.session != Some(session) {
                exchange.remote = Default::default();
                exchange.loadout_generation = 0;
                exchange.received = None;
            }
            exchange.session = Some(session);
            exchange.local = Some(state);
            exchange.updated = Some(Instant::now());
        });
    }

    /// Returns current session loadouts and unexpired playback, including when the account core stops answering.
    pub fn shared_player_updates(&self) -> SharedPlayerUpdates {
        self.with(|snapshot| {
            let signed_in = snapshot
                .account
                .as_ref()
                .is_some_and(|account| matches!(account.state, CoreAuth::SignedIn));
            snapshot.shared_players.sample(signed_in, Instant::now())
        })
    }
}

/// Polls only loopback control; the core coalesces WebSocket writes and bounds received leases.
pub(super) fn start(
    dir: PathBuf,
    shared: Arc<Mutex<Snapshot>>,
    stop: Receiver<()>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let Some(runtime) = runtime() else { return };
        loop {
            if !matches!(
                stop.recv_timeout(Duration::from_millis(100)),
                Err(crossbeam_channel::RecvTimeoutError::Timeout)
            ) {
                return;
            }
            let (generation, session, local) = {
                let snapshot = shared.lock().unwrap_or_else(|poison| poison.into_inner());
                (
                    snapshot.auth_generation,
                    snapshot.shared_players.session,
                    snapshot.shared_players.local.clone().map(|mut local| {
                        if snapshot.shared_players.updated.is_none_or(|updated| {
                            updated.elapsed() > Duration::from_millis(STALE_EXCHANGE_MS)
                        }) {
                            local.emote_id.clear();
                            local.slots.clear();
                            local.xuids.clear();
                            local.uuids.clear();
                        }
                        local
                    }),
                )
            };
            let Some(local) = local else { continue };
            let result = runtime.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(2),
                    bridge::sync_cinnabar_players(&dir, &local),
                )
                .await
            });
            if let Ok(Ok(remote)) = result {
                publish(&shared, |snapshot| {
                    if snapshot.auth_generation == generation
                        && snapshot.shared_players.session == session
                    {
                        snapshot.shared_players.receive(remote, Instant::now());
                    }
                });
            }
        }
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    #[test]
    fn loadouts_share_a_generation_while_playback_advances_and_leases_expire() {
        let now = Instant::now();
        let mut exchange = Exchange::default();
        let mut reply = CinnabarPlayerUpdates {
            loadouts: vec![CinnabarRemoteLoadout::default()],
            emotes: vec![CinnabarRemoteEmote {
                valid_for_ms: 10,
                ..Default::default()
            }],
            ownership_xuid: "1".into(),
            ..Default::default()
        };
        exchange.receive(reply.clone(), now);
        let first = exchange.sample(true, now);
        let next = exchange.sample(false, now + Duration::from_millis(5));
        assert!(Arc::ptr_eq(&first.remote, &next.remote));
        assert_eq!(next.emotes().next().unwrap().1, 5);
        assert_eq!(
            exchange
                .sample(true, now + Duration::from_millis(10))
                .emotes()
                .count(),
            0
        );
        assert_eq!(first.ownership().0, "1");
        assert_eq!(next.ownership().0, "");
        reply.emotes.clear();
        exchange.receive(reply.clone(), now);
        let generation = first.loadouts().0;
        assert_ne!(generation, 0);
        assert_eq!(exchange.sample(true, now).loadouts().0, generation);
        let stale = exchange.sample(true, now + Duration::from_millis(STALE_EXCHANGE_MS));
        assert_eq!(stale.loadouts().0, 0);
        assert!(stale.loadouts().1.is_empty());
        assert_eq!(stale.ownership().0, "");
        reply.loadouts[0].revision += 1;
        exchange.receive(reply, now);
        assert_ne!(exchange.sample(true, now).loadouts().0, generation);
        assert_eq!(first.loadouts().1[0].revision, 0);
    }

    #[test]
    fn emote_worker_exchanges_state_on_its_own_tokio_runtime() {
        let dir =
            std::env::temp_dir().join(format!("cinnabar-emote-worker-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let listener = UnixListener::bind(dir.join("control.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let shared = Arc::new(Mutex::new(Snapshot::default()));
        {
            let mut snapshot = shared.lock().unwrap();
            snapshot.shared_players.session = Some(1);
            snapshot.shared_players.local = Some(CinnabarPlayerState::default());
            snapshot.shared_players.updated = Some(Instant::now());
        }
        let (alive, stop) = bounded(0);
        let worker = start(dir.clone(), Arc::clone(&shared), stop);
        let mut connection = None;
        test_time::eventually("emote worker control request", || {
            connection = listener.accept().ok().map(|(stream, _)| stream);
            connection.is_some()
        });
        let mut connection = connection.unwrap();
        connection.set_nonblocking(false).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut size = [0; 4];
        connection.read_exact(&mut size).unwrap();
        let mut body = vec![0; u32::from_be_bytes(size) as usize];
        connection.read_exact(&mut body).unwrap();
        let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(request["method"], bridge::contract::METHOD_CINNABAR_PLAYERS);
        let response = serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0", "id":request["id"],
            "result":{"schema_version":1,"emotes":[{"xuid":"11","uuid":"00112233-4455-6677-8899-aabbccddeeff",
            "emote_id":"fixture:shared_emote","elapsed_ms":42,"valid_for_ms":15000}],"loadouts":[{"xuid":"11","uuid":"00112233-4455-6677-8899-aabbccddeeff","revision":1,"slots":[{"slot":"head","item_id":"cinnabar:bunny_ears"}]}]}})).unwrap();
        connection
            .write_all(&(response.len() as u32).to_be_bytes())
            .unwrap();
        connection.write_all(&response).unwrap();
        test_time::eventually("published shared emote", || {
            let snapshot = shared.lock().unwrap();
            snapshot.shared_players.remote.emotes.len() == 1
                && snapshot.shared_players.remote.loadouts.len() == 1
        });
        drop(alive);
        worker.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
