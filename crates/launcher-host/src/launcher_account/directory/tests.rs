use super::*;
use std::io::{Read, Write};

/// One listed server.
pub(in crate::launcher_account) const ISLANDS: &str = r#"{"revision":1,"placements":[],"popular":["islands"],
    "servers":[{"id":"islands","name":"Islands","summary":"Explore","join_host":"play.example.org",
    "join_port":19132,"match_hosts":["play.example.org"],"match_suffixes":["islands.example"],
    "experience_ids":["islands-1"]}]}"#;

fn config() -> CinnabarApiConfig {
    CinnabarApiConfig {
        client_version: "0.1.18".into(),
        client_build: 42,
        channel: "beta".into(),
        visible: true,
        server: String::new(),
        placed: false,
    }
}

fn state(address: &str, placed: bool, in_world: bool) -> DirectoryState {
    let mut state = DirectoryState::default();
    state.list(ISLANDS);
    state.set_played(Some(Played {
        address,
        placed,
        in_world,
    }));
    state
}

/// The whole message to the core must be free of the destination unless it is listed, and even
/// then carry only the listing's ID.
#[test]
fn only_a_listed_id_ever_leaves_the_matcher() {
    for address in [
        "192.168.1.20:19132",
        "my-smp.home.arpa",
        "secret.example.net:25565",
        "realm_id/7",
        "friend_xuid/2535400000000000",
    ] {
        let sent = state(address, false, true).describe(config());
        assert_eq!(sent, config(), "{address}");
        assert!(!serde_json::to_string(&sent).unwrap().contains(address));
    }
    let sent = state("eu.islands.example:19140", true, true).describe(config());
    assert_eq!((sent.server.as_str(), sent.placed), ("islands", true));
    assert!(
        !serde_json::to_string(&sent)
            .unwrap()
            .contains("islands.example")
    );
}

/// Withdrawing the destination, as opting out does, wakes the worker and ends the play for good:
/// a later connection to the same server is a new one.
#[test]
fn a_withdrawn_destination_ends_the_play_at_once() {
    let (report, reports) = crossbeam_channel::bounded(1);
    let mut state = DirectoryState::reporting(report);
    state.list(ISLANDS);
    let played = |in_world| Played {
        address: "play.example.org",
        placed: false,
        in_world,
    };
    state.set_played(Some(played(true)));
    assert!(reports.try_recv().is_ok());
    assert_eq!(state.describe(config()).server, "islands");
    state.set_played(Some(played(true)));
    assert!(reports.try_recv().is_err(), "nothing changed");
    state.set_played(None);
    assert!(reports.try_recv().is_ok());
    state.set_played(Some(played(false)));
    assert_eq!(state.describe(config()), config());
}

/// Networks move players between their own servers often, which must not restart the play.
#[test]
fn connecting_keeps_a_play_but_never_starts_one() {
    let mut state = state("eu.islands.example", false, false);
    assert_eq!(state.describe(config()), config());
    let mut at = |address, in_world| {
        state.set_played(Some(Played {
            address,
            placed: false,
            in_world,
        }));
        state.describe(config()).server
    };
    assert_eq!(at("play.example.org", true), "islands");
    assert_eq!(at("eu.islands.example", false), "islands");
    assert_eq!(at("eu.islands.example", true), "islands");
    assert_eq!(at("other.example", false), "");
    assert_eq!(at("play.example.org", false), "");
}

/// Serves one canned response per request and returns the requests.
fn serve(responses: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        responses
            .into_iter()
            .map(|response| {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                stream.write_all(response.as_bytes()).unwrap();
                String::from_utf8(request).unwrap().to_ascii_lowercase()
            })
            .collect()
    });
    (origin, server)
}

fn response(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nETag: \"r1\"\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// The stored tag revalidates the stored body, and an outage or bad body changes neither.
#[tokio::test]
async fn responses_are_revalidated_and_failures_keep_the_last_one() {
    let (origin, server) = serve(vec![
        response("200 OK", ISLANDS),
        response("304 Not Modified", ""),
        response("503 Service Unavailable", ""),
        response("200 OK", "{}"),
    ]);
    let client = api_client().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("catalog-cache").join("servers.json");
    let (cached, first) = fetch(&client, &origin, None).await.unwrap().unwrap();
    store(&path, &cached).unwrap();
    assert_eq!(first.revision, 1);
    let (cached, restored) = Cached::load(&path).unwrap();
    assert_eq!(restored, first);
    assert_eq!(fetch(&client, &origin, Some(&cached)).await, Ok(None));
    assert!(fetch(&client, &origin, Some(&cached)).await.is_err());
    assert!(fetch(&client, &origin, Some(&cached)).await.is_err());
    let requests = server.join().unwrap();
    assert!(requests[0].starts_with("get /v1/servers http/1.1"));
    assert!(!requests[0].contains("if-none-match"));
    assert!(requests[1].contains("if-none-match: \"r1\""));
    std::fs::write(&path, b"damaged").unwrap();
    assert_eq!(Cached::load(&path), None);
    let mut padded = cached.clone();
    padded.body.push_str(&" ".repeat(MAX_BODY_BYTES));
    store(&path, &padded).unwrap();
    assert_eq!(
        Cached::load(&path),
        None,
        "larger than any admitted response"
    );
}

/// A notice fetches at once and waits out a stale edge, but not forever.
#[test]
fn announcements_fetch_at_once_and_stale_edges_are_retried_a_few_times() {
    let start = Instant::now();
    let mut schedule = Schedule::new(start);
    assert!(schedule.due(start, 0));
    schedule.fetched(start, Some(3));
    assert!(!schedule.due(start + RETRY_INTERVAL, 0));
    let mut now = start + Duration::from_secs(5);
    assert!(schedule.due(now, 4));
    for _ in 0..CATCH_UP_FETCHES {
        schedule.fetched(now, Some(3));
        assert!(!schedule.due(now, 4), "the same notice is followed once");
        now += RETRY_INTERVAL;
        assert!(schedule.due(now, 4));
    }
    schedule.fetched(now, Some(3));
    assert!(!schedule.due(now + RETRY_INTERVAL, 4));
    schedule.fetched(now, None);
    assert!(
        schedule.due(now + RETRY_INTERVAL, 4),
        "an outage is retried"
    );
}

#[test]
fn the_menu_receives_each_directory_once_and_a_notice_wakes_the_worker() {
    let (wake, wakes) = crossbeam_channel::bounded(1);
    let mut state = DirectoryState {
        unread: true,
        wake: Some(wake),
        ..Default::default()
    };
    assert!(state.take().is_some());
    assert!(state.take().is_none());
    state.announce(0);
    assert!(wakes.try_recv().is_err());
    state.announce(5);
    assert!(wakes.try_recv().is_ok());
    state.announce(5);
    assert!(wakes.try_recv().is_err());
}
