//! Local control sockets reproduce missing and stalled Profile feeds without an account.

use super::*;
use std::{
    io::{Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    sync::atomic::{AtomicBool, Ordering},
};

/// Answers Profile and auth, withholding Home so the old serial worker never reaches Profile.
fn respond(mut stream: UnixStream, held: &mut Vec<UnixStream>, fail: bool) {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut size = [0; 4];
    stream.read_exact(&mut size).unwrap();
    let mut bytes = vec![0; u32::from_be_bytes(size) as usize];
    stream.read_exact(&mut bytes).unwrap();
    let request: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    if request["method"] == "home.v1" {
        held.push(stream);
        return;
    }
    let reply = if fail && request["method"] == "profile.v1" {
        serde_json::json!({"jsonrpc":"2.0", "id":request["id"],
            "error":{"code":-32000,"message":"Service unavailable"}})
    } else {
        serde_json::json!({"jsonrpc":"2.0", "id":request["id"], "result":{
            "schema_version":1, "auth":{"state":"signed_in"},
            "profile":{"gamertag":"Fixture"}, "realms":[], "friends":[]}})
    };
    let bytes = serde_json::to_vec(&reply).unwrap();
    let _ = stream.write_all(&(bytes.len() as u32).to_be_bytes());
    let _ = stream.write_all(&bytes);
}

/// Runs the production account worker against a local endpoint with a permanently pending Home.
fn profile_with_stalled_home(fail: bool) -> Option<MenuProfile> {
    let dir = std::env::temp_dir().join(format!("profile-poll-{}-{fail}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let listener = UnixListener::bind(dir.join("control.sock")).unwrap();
    listener.set_nonblocking(true).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let stopping = Arc::clone(&done);
    let fixture = thread::spawn(move || {
        let mut held = Vec::new();
        while !stopping.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => respond(stream, &mut held, fail),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => test_time::idle(),
                Err(error) => panic!("offline Profile fixture: {error}"),
            }
        }
    });
    let mut account = LauncherAccount::new(dir.clone(), dir.join("artwork"), None);
    account.refresh_profile();
    let mut profile = None;
    let profile = test_time::wait_until(Duration::from_secs(3), || {
        profile = account.profile();
        profile.is_some()
    })
    .then_some(profile)
    .flatten();
    drop(account);
    done.store(true, Ordering::Relaxed);
    fixture.join().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    profile
}

#[test]
fn profile_loading_ends_while_home_is_stalled() {
    let profile = profile_with_stalled_home(false).expect("Profile never started behind Home");
    assert!(profile.loaded && !profile.unavailable);
    assert_eq!(profile.gamertag, "Fixture");
}

#[test]
fn profile_loading_ends_on_control_failure_while_home_is_stalled() {
    let profile = profile_with_stalled_home(true).expect("Profile failure was never delivered");
    assert!(profile.loaded && profile.unavailable);
    assert!(profile.avatar_loaded && profile.featured_screenshot_loaded);
    assert!(profile.statistics_loaded && profile.achievements_loaded);
}

#[test]
fn profile_loading_restarts_for_new_account_and_rejects_old_reply() {
    let (wake, requests) = bounded(1);
    let shared = Mutex::new(Snapshot {
        profile_wake: Some(wake),
        profile: Some(Ok(Profile::default())),
        ..Default::default()
    });
    let old_generation = auth_generation(&shared);
    publish(&shared, |snapshot| {
        snapshot.set_account(Account {
            state: CoreAuth::SignedIn,
            gamertag: Some("New fixture".into()),
            xuid: None,
            verification_uri: None,
            user_code: None,
            reason: None,
        })
    });
    assert!(requests.try_recv().is_ok(), "new account must wake Profile");
    publish_account(&shared, old_generation, |snapshot| {
        snapshot.profile = Some(Ok(Profile::default()));
    });
    assert!(
        shared.lock().unwrap().profile.is_none(),
        "retired account reply leaked"
    );
}

#[test]
fn profile_loading_ends_when_endpoint_is_missing() {
    let dir = std::env::temp_dir().join(format!("profile-missing-{}", std::process::id()));
    let mut account = LauncherAccount::new(dir.clone(), dir.join("artwork"), None);
    let mut profile = None;
    test_time::eventually_within(Duration::from_secs(2), "Profile loading to end", || {
        profile = account.profile();
        profile.is_some()
    });
    assert!(profile.is_some_and(|profile| profile.loaded && profile.unavailable));
}
