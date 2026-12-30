//! The account's Xbox friends, which Social and the invite screen share, and the invites the player
//! sends run in order on their own worker so neither waits on the polling workers or on artwork.

use super::artwork::FeedArt;
use super::profile_worker::RESPONSE_TIMEOUT;
use super::*;

/// When the worker lists the Xbox friends: while Social shows them, and whenever the invite screen
/// asks. A request made during a listing takes that listing's answer.
#[derive(Default)]
pub(super) struct PeopleSchedule {
    waker: Option<Sender<()>>,
    shown: bool,
    asked: bool,
    listing: bool,
    /// When the current list was requested; `None` once it failed or its account left.
    requested: Option<Instant>,
}

impl PeopleSchedule {
    pub(super) fn new(waker: Sender<()>) -> Self {
        Self {
            waker: Some(waker),
            ..Self::default()
        }
    }

    fn wake(&self) {
        if let Some(waker) = &self.waker {
            let _ = waker.try_send(());
        }
    }

    /// Records whether Social is open; opening it lists the friends unless the list is fresh.
    pub(super) fn show(&mut self, shown: bool) {
        let opened = shown && !self.shown;
        self.shown = shown;
        if opened {
            self.wake();
        }
    }

    /// Asks for one new list.
    pub(super) fn ask(&mut self) {
        if !self.listing {
            self.asked = true;
            self.wake();
        }
    }

    /// Whether to list the friends at `now`, recording the listing if so.
    fn begin(&mut self, signed_in: bool, now: Instant) -> bool {
        let due = self
            .requested
            .is_none_or(|last| now.saturating_duration_since(last) >= CATALOG_INTERVAL);
        self.listing = std::mem::take(&mut self.asked) || (self.shown && signed_in && due);
        if self.listing {
            self.requested = Some(now);
        }
        self.listing
    }

    fn finish(&mut self, listed: bool) {
        self.listing = false;
        if !listed {
            self.requested = None;
        }
    }

    /// Drops the old account's list; a listing under way loses its answer, so it runs again.
    pub(super) fn retire(&mut self) {
        self.asked |= self.listing;
        self.finish(false);
        self.wake();
    }
}

/// Starts the worker; dropping the account link stops it and drops what is still queued.
pub(super) fn start(
    socket_dir: PathBuf,
    artwork_dir: PathBuf,
    shared: Arc<Mutex<Snapshot>>,
    stop: Receiver<()>,
    wakes: Receiver<()>,
) -> Sender<Vec<String>> {
    let (sender, invites) = crossbeam_channel::unbounded::<Vec<String>>();
    thread::spawn(move || {
        let runtime = runtime();
        // Kept open here, so losing the artwork worker cannot make `arrived` always ready.
        let (arrival, arrived) = bounded(1);
        let art = FeedArt::start(artwork::people_images(&artwork_dir), arrival.clone());
        let mut listed = None;
        loop {
            let poll = crossbeam_channel::select_biased! {
                recv(stop) -> _ => return,
                recv(invites) -> xuids => {
                    match (xuids, runtime.as_ref()) {
                        (Ok(xuids), Some(runtime)) => send(runtime, &socket_dir, &xuids),
                        (Ok(_), None) => tracing::warn!("game invites not sent: no runtime"),
                        (Err(_), _) => return,
                    }
                    false
                }
                recv(arrived) -> _ => {
                    publish_list(&shared, &mut listed, &art);
                    false
                }
                recv(wakes) -> _ => true,
                default(CATALOG_INTERVAL) => true,
            };
            if poll {
                list(&shared, &mut listed, &art, || {
                    people(runtime.as_ref().ok_or(())?, &socket_dir)
                });
            }
        }
    });
    sender
}

/// The last list and the account generation it belongs to.
type Listed = Option<(u64, Vec<bridge::Person>)>;

/// Lists the friends through `request` when the schedule wants them, publishing names and online
/// state without waiting for gamerpics.
fn list(
    shared: &Mutex<Snapshot>,
    listed: &mut Listed,
    art: &FeedArt,
    request: impl FnOnce() -> Result<Vec<bridge::Person>, ()>,
) {
    let generation = {
        let mut snapshot = shared.lock().unwrap_or_else(|poison| poison.into_inner());
        let signed_in = snapshot
            .account
            .as_ref()
            .is_some_and(|account| account.state == CoreAuth::SignedIn);
        if !snapshot.people_schedule.begin(signed_in, Instant::now()) {
            return;
        }
        snapshot.auth_generation
    };
    // A failure also forgets the old list, whose late gamerpics would hide it.
    *listed = request().ok().map(|people| (generation, people));
    publish_account(shared, generation, |snapshot| {
        snapshot.people_schedule.finish(listed.is_some());
        if listed.is_none() {
            snapshot.people = Some(Err(()));
        }
    });
    publish_list(shared, listed, art);
}

/// Publishes the list with the gamerpics already on disk and queues the others' downloads.
fn publish_list(shared: &Mutex<Snapshot>, listed: &mut Listed, art: &FeedArt) {
    if let Some((generation, people)) = listed {
        art.fill_cached(artwork::people_slots(people));
        publish_account(shared, *generation, |snapshot| {
            snapshot.people = Some(Ok(people.clone()));
        });
    }
}

fn people(
    runtime: &tokio::runtime::Runtime,
    socket_dir: &std::path::Path,
) -> Result<Vec<bridge::Person>, ()> {
    let listed = runtime.block_on(async {
        tokio::time::timeout(RESPONSE_TIMEOUT, bridge::list_people(socket_dir)).await
    });
    match listed {
        Ok(Ok(people)) => Ok(people),
        Ok(Err(error)) => {
            let reason = feeds::failure_reason(&error);
            tracing::warn!(reason, "friends list unavailable");
            Err(())
        }
        Err(_) => {
            tracing::warn!("friends list timed out");
            Err(())
        }
    }
}

/// Invites each friend in turn; one failure does not stop the others.
fn send(runtime: &tokio::runtime::Runtime, socket_dir: &std::path::Path, xuids: &[String]) {
    for xuid in xuids {
        let sent = runtime.block_on(async {
            tokio::time::timeout(RESPONSE_TIMEOUT, bridge::invite_to_world(socket_dir, xuid)).await
        });
        match sent {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(%error, "game invite not sent"),
            Err(_) => tracing::warn!("game invite timed out"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed_in() -> Mutex<Snapshot> {
        let mut snapshot = Snapshot::default();
        snapshot.set_account(Account {
            state: CoreAuth::SignedIn,
            gamertag: Some("Alex".into()),
            xuid: Some("2535400000000001".into()),
            verification_uri: None,
            user_code: None,
            reason: None,
        });
        Mutex::new(snapshot)
    }

    fn friends() -> Vec<bridge::Person> {
        vec![bridge::Person {
            xuid: "1".into(),
            gamertag: "River".into(),
            online: true,
            ..Default::default()
        }]
    }

    /// Social and the invite screen opening together must cost one request.
    #[test]
    fn an_ask_joins_the_listing_under_way_and_a_fresh_list_is_not_requested_again() {
        let (waker, wakes) = bounded(1);
        let mut schedule = PeopleSchedule::new(waker);
        let start = Instant::now();
        assert!(!schedule.begin(true, start), "nothing shows the friends");
        schedule.show(true);
        assert!(wakes.try_recv().is_ok(), "opening Social lists at once");
        assert!(!schedule.begin(false, start), "no account is signed in");
        assert!(schedule.begin(true, start));
        schedule.show(true);
        schedule.ask();
        assert!(wakes.try_recv().is_err(), "one answer serves both screens");
        schedule.finish(true);
        assert!(!schedule.begin(true, start), "the list is fresh");
        schedule.ask();
        assert!(schedule.begin(true, start), "the invite screen asks anew");
        schedule.finish(true);

        let due = start + CATALOG_INTERVAL;
        assert!(schedule.begin(true, due), "an open Social refreshes");
        schedule.finish(false);
        assert!(schedule.begin(true, due), "a failed list is due at once");
        schedule.finish(true);
        schedule.show(false);
        assert!(!schedule.begin(true, due + CATALOG_INTERVAL));
    }

    /// The invite screen would otherwise load forever after its listing's account changed.
    #[test]
    fn a_listing_lost_to_an_account_change_runs_again() {
        let (waker, wakes) = bounded(1);
        let mut schedule = PeopleSchedule::new(waker);
        let start = Instant::now();
        schedule.ask();
        assert!(wakes.try_recv().is_ok());
        assert!(schedule.begin(true, start));
        schedule.retire();
        assert!(wakes.try_recv().is_ok());
        assert!(schedule.begin(true, start));
    }

    #[test]
    fn a_list_or_its_failure_publishes_only_for_the_account_that_asked() {
        let shared = signed_in();
        let dir = std::env::temp_dir().join(format!("people-list-{}", std::process::id()));
        let art = FeedArt::start(artwork::people_images(&dir), bounded(1).0);
        let mut listed = None;
        let mut round = |answer: Result<Vec<bridge::Person>, ()>, retired: bool| {
            shared.lock().unwrap().people_schedule.ask();
            list(&shared, &mut listed, &art, || {
                if retired {
                    shared.lock().unwrap().retire_account_data();
                }
                answer
            });
            shared.lock().unwrap().people.take()
        };
        assert_eq!(round(Ok(friends()), false), Some(Ok(friends())));
        assert_eq!(round(Err(()), false), Some(Err(())));
        assert_eq!(round(Ok(friends()), true), None);
        assert_eq!(round(Err(()), true), None);
    }
}
