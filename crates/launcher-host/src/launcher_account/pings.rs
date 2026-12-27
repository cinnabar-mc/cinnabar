//! Pings the shown server rows on their own worker, so a silent server delays neither the other
//! rows nor join progress.

use std::{
    future::Future,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bridge::{BridgeError, ServerPing};
use crossbeam_channel::Receiver;

use super::{EVENT_INTERVAL, Snapshot, publish, runtime, settle, wait};

/// How often shown server rows are pinged.
const PING_INTERVAL: Duration = Duration::from_secs(15);
/// Pings in flight at once; the core's control endpoint drops requests past 32.
const MAX_PINGS: usize = 16;

/// Pings the shown rows every [`PING_INTERVAL`] until the link is gone. A changed list is pinged on
/// the next tick, or once the round in progress finishes.
pub(super) fn poll(socket_dir: &Path, shared: &Mutex<Snapshot>, stop: &Receiver<()>) {
    let Some(runtime) = runtime() else {
        return;
    };
    let mut due = Instant::now();
    let mut pinged: Arc<[String]> = Arc::default();
    while wait(stop, EVENT_INTERVAL) {
        let targets = shared
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .ping_targets
            .clone();
        if targets != pinged {
            due = Instant::now();
        }
        if targets.is_empty() || Instant::now() < due {
            continue;
        }
        due = Instant::now() + PING_INTERVAL;
        pinged = targets.clone();
        runtime.block_on(round(&targets, shared, |address| {
            let socket_dir = socket_dir.to_path_buf();
            async move { bridge::ping_servers(&socket_dir, &[address]).await }
        }));
    }
}

/// Pings every target and publishes each answer as it arrives. A server that sent no pong reads
/// offline, as vanilla's red offline icon shows it, never as still loading.
async fn round<Pong>(targets: &[String], shared: &Mutex<Snapshot>, ping: impl Fn(String) -> Pong)
where
    Pong: Future<Output = Result<Vec<ServerPing>, BridgeError>> + Send + 'static,
{
    let mut waiting = targets.iter();
    let mut running = tokio::task::JoinSet::new();
    let mut failed = false;
    loop {
        while running.len() < MAX_PINGS
            && let Some(address) = waiting.next()
        {
            let (address, pong) = (address.clone(), ping(address.clone()));
            running.spawn(async move { (address, pong.await) });
        }
        let Some(answer) = running.join_next().await else {
            return;
        };
        let Ok((address, pongs)) = answer else {
            continue;
        };
        // An unreachable core fails every ping, so a round logs only the first.
        let pongs = if failed {
            pongs.ok()
        } else {
            settle("ping", pongs, &mut failed)
        };
        let mut pong = pongs
            .into_iter()
            .flatten()
            .find(|pong| pong.address == address)
            .unwrap_or_else(|| ServerPing {
                address,
                ..ServerPing::default()
            });
        pong.avatar_url = pong
            .avatar_url
            .filter(|url| crate::catalog_art::accepts_avatar_url(url));
        publish(shared, |snapshot| {
            let unread = snapshot.pings.get_or_insert_default();
            if let Some(old) = unread.iter_mut().find(|old| old.address == pong.address) {
                pong.avatar_url = old.avatar_url.take().or(pong.avatar_url);
                *old = pong;
            } else {
                unread.push(pong);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn targets(addresses: &[&str]) -> Vec<String> {
        addresses.iter().map(|&address| address.into()).collect()
    }

    fn online(address: String, players: u32) -> Vec<ServerPing> {
        vec![ServerPing {
            address,
            online: true,
            players,
            ..ServerPing::default()
        }]
    }

    /// Takes the unread answers in address order.
    fn take(shared: &Mutex<Snapshot>) -> Vec<ServerPing> {
        let mut pings = shared.lock().unwrap().pings.take().unwrap_or_default();
        pings.sort_by(|a, b| a.address.cmp(&b.address));
        pings
    }

    /// One dead saved server must not hold back the rows that already answered.
    #[tokio::test(start_paused = true)]
    async fn answers_are_published_while_another_server_stays_silent() {
        let shared = Mutex::new(Snapshot::default());
        let targets = targets(&["dead:1", "live:1", "live:2"]);
        let pinging = round(&targets, &shared, |address| async move {
            if address.starts_with("dead") {
                std::future::pending::<()>().await;
            }
            Ok(online(address, 1))
        });
        let finished = tokio::time::timeout(Duration::from_secs(1), pinging).await;
        assert!(finished.is_err());
        let answered = take(&shared);
        assert_eq!(answered.len(), 2);
        assert!(answered.iter().all(|pong| pong.online));
    }

    /// Every target gets one answer: offline without a pong, and the newest when none was read.
    #[tokio::test]
    async fn a_round_answers_for_every_target() {
        let shared = Mutex::new(Snapshot::default());
        let targets = targets(&["a:1", "b:2", "c:3"]);
        for players in [4, 5] {
            round(&targets, &shared, |address| async move {
                match &*address {
                    "a:1" => Ok(online(address, players)),
                    "b:2" => Ok(Vec::new()),
                    _ => Err(BridgeError::ControlClosed),
                }
            })
            .await;
        }
        let answers = take(&shared);
        let read: Vec<_> = answers
            .iter()
            .map(|pong| (&*pong.address, pong.online, pong.players))
            .collect();
        assert_eq!(
            read,
            [("a:1", true, 5), ("b:2", false, 0), ("c:3", false, 0)]
        );
    }

    #[tokio::test]
    async fn unread_pings_keep_the_first_accepted_avatar_and_latest_status() {
        let shared = Mutex::new(Snapshot::default());
        let targets = targets(&["saved.test"]);
        let first = "https://example.test/first.png";
        for url in [
            Some("http://example.test/invalid"),
            Some("https:example.test/invalid"),
            Some(first),
            Some("https://example.test/new.png"),
            None,
        ] {
            round(&targets, &shared, |address| async move {
                Ok(vec![ServerPing {
                    address,
                    online: url.is_some(),
                    avatar_url: url.map(str::to_owned),
                    ..Default::default()
                }])
            })
            .await;
        }
        let answers = take(&shared);
        assert_eq!(answers.len(), 1);
        assert!(!answers[0].online);
        assert_eq!(answers[0].avatar_url.as_deref(), Some(first));
    }

    #[tokio::test]
    async fn a_long_list_stays_within_the_control_endpoint_limit() {
        let shared = Mutex::new(Snapshot::default());
        let targets: Vec<_> = (0..3 * MAX_PINGS).map(|port| format!("a:{port}")).collect();
        let (running, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        round(&targets, &shared, |address| {
            let (running, most) = (Arc::clone(&running), Arc::clone(&most));
            async move {
                most.fetch_max(
                    running.fetch_add(1, Ordering::Relaxed) + 1,
                    Ordering::Relaxed,
                );
                tokio::task::yield_now().await;
                running.fetch_sub(1, Ordering::Relaxed);
                Ok(online(address, 1))
            }
        })
        .await;
        assert_eq!(take(&shared).len(), targets.len());
        assert_eq!(most.load(Ordering::Relaxed), MAX_PINGS);
    }
}
