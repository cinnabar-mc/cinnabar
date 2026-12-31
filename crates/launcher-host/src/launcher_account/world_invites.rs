//! The account's incoming Xbox world invites. Their worker lists them at a fixed rate while signed
//! in, during play too, and sends the player's dismissals.

use std::{collections::HashMap, time::SystemTime};

use super::profile_worker::RESPONSE_TIMEOUT;
use super::*;

/// How often the invites are listed.
const INVITE_INTERVAL: Duration = Duration::from_secs(30);

/// An invite to dismiss and the account generation that dismissed it.
pub(super) type Dismissal = (u64, u64);

/// The signed-in account's invites as last listed.
#[derive(Default)]
pub(super) struct Incoming {
    waker: Option<Sender<()>>,
    /// The newest answer, until the menu takes it.
    answer: Option<Vec<WorldInvite>>,
    /// Dismissed invites and their expiry; Xbox can keep listing one for a while.
    dismissed: HashMap<u64, Option<SystemTime>>,
}

impl Incoming {
    pub(super) fn new(waker: Sender<()>) -> Self {
        Self {
            waker: Some(waker),
            ..Self::default()
        }
    }

    /// Drops the old account's invites and lists the new one's without waiting for the next poll.
    pub(super) fn retire(&mut self) {
        self.answer = None;
        self.dismissed.clear();
        if let Some(waker) = &self.waker {
            let _ = waker.try_send(());
        }
    }

    /// Keeps a list without the dismissed invites, forgetting those that expired by `now` or, with
    /// no expiry, left the list.
    fn install(&mut self, listed: Vec<bridge::WorldInvite>, now: SystemTime) {
        let invites: Vec<_> = listed.into_iter().filter_map(menu_invite).collect();
        self.dismissed.retain(|id, expires| match expires {
            Some(expires) => *expires > now,
            None => invites.iter().any(|invite| invite.id == *id),
        });
        self.answer = Some(self.without_dismissed(invites));
    }

    fn without_dismissed(&self, mut invites: Vec<WorldInvite>) -> Vec<WorldInvite> {
        invites.retain(|invite| !self.dismissed.contains_key(&invite.id));
        invites
    }

    fn dismiss(&mut self, id: u64, expires: Option<SystemTime>) {
        self.dismissed.insert(id, expires);
        self.answer = self
            .answer
            .take()
            .map(|invites| self.without_dismissed(invites));
    }

    pub(super) fn take(&mut self) -> Option<Vec<WorldInvite>> {
        self.answer.take()
    }
}

/// The menu's form of an invite, or `None` for an ID the core never makes.
fn menu_invite(invite: bridge::WorldInvite) -> Option<WorldInvite> {
    let Some(id) = WorldInvite::parse_id(&invite.id) else {
        tracing::warn!("skipped a world invite with a malformed ID");
        return None;
    };
    Some(WorldInvite {
        id,
        gamertag: invite.gamertag,
        xuid: invite.xuid,
        expires: (invite.expires_at > 0)
            .then(|| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(invite.expires_at)))
            .flatten(),
    })
}

/// Fixed-rate polling: a slow answer never shifts later polls, and polls it overran are skipped.
#[derive(Default)]
struct Schedule {
    next: Option<Instant>,
}

impl Schedule {
    /// Whether a poll is due at `now`, planning the one after it if so.
    fn begin(&mut self, now: Instant) -> bool {
        let due = self.next.unwrap_or(now);
        if now < due {
            return false;
        }
        let overrun = now.duration_since(due).as_secs() / INVITE_INTERVAL.as_secs();
        let polls = u32::try_from(overrun).unwrap_or(u32::MAX).saturating_add(1);
        self.next = Some(due + INVITE_INTERVAL * polls);
        true
    }

    fn wait(&self, now: Instant) -> Duration {
        self.next
            .map_or(Duration::ZERO, |next| next.saturating_duration_since(now))
    }
}

/// Starts the worker; dropping the account link stops it.
pub(super) fn start(
    socket_dir: PathBuf,
    shared: Arc<Mutex<Snapshot>>,
    stop: Receiver<()>,
    wakes: Receiver<()>,
) -> Sender<Dismissal> {
    let (sender, dismissals) = crossbeam_channel::unbounded::<Dismissal>();
    thread::spawn(move || {
        let Some(runtime) = runtime() else { return };
        let mut schedule = Schedule::default();
        let mut failed = false;
        loop {
            if schedule.begin(Instant::now()) {
                list(&shared, &mut failed, || {
                    request(&runtime, bridge::list_world_invites(&socket_dir))
                });
            }
            crossbeam_channel::select_biased! {
                recv(stop) -> _ => return,
                recv(dismissals) -> dismissal => {
                    let Ok((generation, id)) = dismissal else { return };
                    if auth_generation(&shared) == generation {
                        let id = WorldInvite::wire_id(id);
                        let sent = request(&runtime, bridge::dismiss_world_invite(&socket_dir, &id));
                        if let Err(reason) = sent {
                            tracing::warn!(reason, "world invite not dismissed on Xbox");
                        }
                    }
                }
                recv(wakes) -> _ => schedule = Schedule::default(),
                default(schedule.wait(Instant::now())) => {}
            }
        }
    });
    sender
}

/// Lists the signed-in account's invites through `request`; a failure keeps the last list and is
/// logged once until an answer arrives.
fn list(
    shared: &Mutex<Snapshot>,
    failed: &mut bool,
    request: impl FnOnce() -> Result<Vec<bridge::WorldInvite>, String>,
) {
    let generation = {
        let snapshot = shared.lock().unwrap_or_else(|poison| poison.into_inner());
        if !snapshot.signed_in() {
            return;
        }
        snapshot.auth_generation
    };
    match request() {
        Ok(invites) => {
            *failed = false;
            publish_account(shared, generation, |snapshot| {
                snapshot.world_invites.install(invites, SystemTime::now());
            });
        }
        Err(reason) => {
            if !std::mem::replace(failed, true) {
                tracing::warn!(reason, "world invites unavailable");
            }
        }
    }
}

/// Runs one control request within the shared time limit, wording a failure for the log.
fn request<T>(
    runtime: &tokio::runtime::Runtime,
    call: impl Future<Output = Result<T, bridge::BridgeError>>,
) -> Result<T, String> {
    runtime.block_on(async {
        match tokio::time::timeout(RESPONSE_TIMEOUT, call).await {
            Ok(answer) => answer.map_err(|error| feeds::failure_reason(&error).to_owned()),
            Err(_) => Err("timed out".to_owned()),
        }
    })
}

impl LauncherAccount {
    /// Hides the invite now and queues its dismissal for the account that saw it.
    pub(super) fn dismiss_world_invite_control(&self, invite: &WorldInvite) {
        let generation = self.with(|snapshot| {
            snapshot.world_invites.dismiss(invite.id, invite.expires);
            snapshot.auth_generation
        });
        let _ = self.invite_dismissals.send((generation, invite.id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire(id: u64, expires_at: u64) -> bridge::WorldInvite {
        bridge::WorldInvite {
            id: WorldInvite::wire_id(id),
            gamertag: format!("gamer{id}"),
            xuid: id.to_string(),
            expires_at,
        }
    }

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn ids(incoming: &mut Incoming) -> Option<Vec<u64>> {
        Some(incoming.take()?.iter().map(|invite| invite.id).collect())
    }

    fn signed_in() -> Mutex<Snapshot> {
        let mut snapshot = Snapshot::default();
        snapshot.set_account(Account {
            state: CoreAuth::SignedIn,
            gamertag: Some("Alex".into()),
            xuid: Some("1".into()),
            verification_uri: None,
            user_code: None,
            reason: None,
        });
        Mutex::new(snapshot)
    }

    #[test]
    fn polls_keep_their_rate_after_a_slow_answer() {
        let start = Instant::now();
        let mut schedule = Schedule::default();
        assert!(schedule.begin(start));
        assert!(!schedule.begin(start + INVITE_INTERVAL - Duration::from_millis(1)));
        // This poll starts late, and its answer overruns the two after it.
        assert!(schedule.begin(start + INVITE_INTERVAL + Duration::from_secs(5)));
        let answered = start + INVITE_INTERVAL * 3 + Duration::from_secs(1);
        assert_eq!(schedule.wait(answered), Duration::ZERO);
        assert!(schedule.begin(answered));
        assert!(!schedule.begin(answered), "missed polls are skipped");
        assert_eq!(
            schedule.wait(answered),
            INVITE_INTERVAL - Duration::from_secs(1)
        );
    }

    #[test]
    fn a_dismissed_invite_stays_hidden_until_it_expires_or_is_withdrawn() {
        let mut incoming = Incoming::default();
        incoming.install(vec![wire(1, 100), wire(2, 0), wire(3, 100)], at(10));
        incoming.dismiss(1, Some(at(100)));
        incoming.dismiss(2, None);
        assert_eq!(ids(&mut incoming), Some(vec![3]), "an untaken answer too");
        // The answer to a request made before the dismissals still names them.
        incoming.install(vec![wire(1, 100), wire(2, 0), wire(3, 100)], at(99));
        assert_eq!(ids(&mut incoming), Some(vec![3]));
        assert_eq!(ids(&mut incoming), None, "each answer is delivered once");
        incoming.install(vec![wire(3, 100)], at(99));
        assert!(incoming.dismissed.contains_key(&1) && !incoming.dismissed.contains_key(&2));
        incoming.install(Vec::new(), at(100));
        assert!(incoming.dismissed.is_empty());
    }

    #[test]
    fn a_malformed_id_is_skipped_and_a_missing_expiry_kept() {
        let mut incoming = Incoming::default();
        let mut bad = wire(1, 5);
        bad.id = "ABCDEF0123456789".into();
        incoming.install(vec![bad, wire(2, 0), wire(3, 7)], at(1));
        let invites = incoming.take().unwrap();
        assert_eq!(invites.len(), 2);
        assert_eq!(invites[0].expires, None);
        assert_eq!(invites[1].expires, Some(at(7)));
    }

    #[test]
    fn invites_publish_only_for_the_signed_in_account_that_asked() {
        let mut failed = false;
        let signed_out = Mutex::new(Snapshot::default());
        list(&signed_out, &mut failed, || {
            panic!("listed while signed out")
        });

        let shared = signed_in();
        let taken = || shared.lock().unwrap().world_invites.take();
        list(&shared, &mut failed, || {
            shared.lock().unwrap().retire_account_data();
            Ok(vec![wire(1, 0)])
        });
        assert_eq!(taken(), None, "the account changed while listing");
        list(&shared, &mut failed, || Ok(vec![wire(1, 0)]));
        list(&shared, &mut failed, || Err("offline".into()));
        assert!(failed);
        assert_eq!(taken().unwrap().len(), 1, "a failure keeps the last answer");

        shared.lock().unwrap().world_invites.dismiss(1, None);
        list(&shared, &mut failed, || Ok(vec![wire(1, 0)]));
        shared.lock().unwrap().retire_account_data();
        assert_eq!(taken(), None, "nothing outlives its account");
        assert!(shared.lock().unwrap().world_invites.dismissed.is_empty());
    }

    #[test]
    fn an_account_change_lists_again_at_once() {
        let (waker, wakes) = bounded(1);
        let mut incoming = Incoming::new(waker);
        incoming.retire();
        incoming.retire();
        assert!(wakes.try_recv().is_ok());
        assert!(wakes.try_recv().is_err());
    }
}
