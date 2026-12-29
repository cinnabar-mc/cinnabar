//! Presence and Cinnabar API reporting must leave the account event worker running.
use super::*;
use std::{
    io::{Read, Write},
    os::unix::net::UnixListener,
    sync::atomic::{AtomicBool, Ordering},
};

/// Answers control requests for a worker until `done`; `reply` decides whether each gets one.
fn serve(
    listener: UnixListener,
    done: Arc<AtomicBool>,
    mut reply: impl FnMut(&serde_json::Value) -> bool + Send + 'static,
) -> thread::JoinHandle<()> {
    listener.set_nonblocking(true).unwrap();
    thread::spawn(move || {
        while !done.load(Ordering::Relaxed) {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    test_time::idle();
                    continue;
                }
                Err(error) => panic!("presence fixture: {error}"),
            };
            // This framed fixture needs blocking reads on the accepted socket.
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut size = [0; 4];
            stream.read_exact(&mut size).unwrap();
            let mut bytes = vec![0; u32::from_be_bytes(size) as usize];
            stream.read_exact(&mut bytes).unwrap();
            let request: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if !reply(&request) {
                continue;
            }
            let answer = serde_json::json!({"jsonrpc":"2.0", "id":request["id"],
                "result":{"schema_version":1, "auth":{"state":"signed_in"}}});
            let bytes = serde_json::to_vec(&answer).unwrap();
            stream
                .write_all(&(bytes.len() as u32).to_be_bytes())
                .unwrap();
            stream.write_all(&bytes).unwrap();
        }
    })
}

fn config() -> bridge::CinnabarApiConfig {
    bridge::CinnabarApiConfig {
        client_version: "0.1.18".into(),
        client_build: 42,
        channel: "beta".into(),
        visible: true,
        server: String::new(),
        placed: false,
    }
}

#[test]
fn presence_reporting_keeps_account_events_running() {
    let dir = std::env::temp_dir().join(format!("presence-poll-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let listener = UnixListener::bind(dir.join("control.sock")).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let (methods, received) = bounded(3);
    let fixture = serve(listener, Arc::clone(&done), move |request| {
        let method = request["method"].as_str().unwrap().to_owned();
        methods.send(method).is_ok()
    });
    let shared = Arc::new(Mutex::new(Snapshot {
        joining: true,
        cinnabar_api: Some(config()),
        ..Default::default()
    }));
    let (requests, receiver) = bounded(1);
    let (worker_dir, worker_shared) = (dir.clone(), Arc::clone(&shared));
    let worker = thread::spawn(move || {
        poll_events(
            &worker_dir,
            &worker_shared,
            &receiver,
            &crossbeam_channel::never(),
        )
    });
    let first = received.recv_timeout(Duration::from_secs(2));
    let second = received.recv_timeout(Duration::from_secs(2));
    let third = received.recv_timeout(Duration::from_secs(2));
    drop(requests);
    let completed = worker.join();
    done.store(true, Ordering::Relaxed);
    fixture.join().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert!(
        completed.is_ok(),
        "presence reporting stopped the account worker"
    );
    assert_eq!(first.unwrap(), "presence.v1");
    assert_eq!(second.unwrap(), "cinnabar_api.v1");
    assert_eq!(third.unwrap(), "events.v1");
    assert_eq!(
        shared.lock().unwrap().account.as_ref().unwrap().state,
        CoreAuth::SignedIn
    );
}

/// The core can apply a play and lose its reply. Opting out then must still send the stop, even
/// though the last acknowledged state already had no play.
#[test]
fn opting_out_stops_a_play_whose_acknowledgment_was_lost() {
    let dir = std::env::temp_dir().join(format!("play-ack-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let listener = UnixListener::bind(dir.join("control.sock")).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let (configs, received) = crossbeam_channel::unbounded();
    let (release, released) = bounded::<()>(1);
    let mut lost = false;
    let fixture = serve(listener, Arc::clone(&done), move |request| {
        if request["method"] != "cinnabar_api.v1" {
            return true;
        }
        let server = request["params"]["server"].as_str().unwrap().to_owned();
        let first_play = !server.is_empty() && !std::mem::replace(&mut lost, !server.is_empty());
        let _ = configs.send(server);
        if first_play {
            // Applied, but the player opts out before the connection drops without an answer.
            let _ = released.recv_timeout(Duration::from_secs(1));
        }
        !first_play
    });
    let (report, reports) = bounded(1);
    let mut directory = directory::DirectoryState::reporting(report);
    directory.list(directory::tests::ISLANDS);
    let shared = Arc::new(Mutex::new(Snapshot {
        cinnabar_api: Some(config()),
        directory,
        ..Default::default()
    }));
    let (requests, receiver) = bounded(1);
    let (worker_dir, worker_shared) = (dir.clone(), Arc::clone(&shared));
    let worker =
        thread::spawn(move || poll_events(&worker_dir, &worker_shared, &receiver, &reports));
    let next = || received.recv_timeout(Duration::from_secs(5));
    let play = |played| publish(&shared, |snapshot| snapshot.directory.set_played(played));
    let idle = next();
    play(Some(Played {
        address: "play.example.org",
        placed: false,
        in_world: true,
    }));
    let started = next();
    play(None);
    let _ = release.send(());
    let stopped = next();
    drop(requests);
    let completed = worker.join();
    done.store(true, Ordering::Relaxed);
    fixture.join().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert!(completed.is_ok());
    assert_eq!(idle.as_deref(), Ok(""));
    assert_eq!(started.as_deref(), Ok("islands"));
    assert_eq!(stopped.as_deref(), Ok(""), "the stop was never sent");
}
