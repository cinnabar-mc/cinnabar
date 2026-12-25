use developer_control::{
    client::Controller,
    protocol::{Command, InputCommand},
};
use serde_json::Value;
use std::{
    env,
    path::{Path, PathBuf},
    process::{Child, Command as Launch},
    time::{Duration, Instant},
};

#[path = "loopback/scenario.rs"]
mod scenario;

/// The longest any one reply may take, including the ticks a wait spans.
const REPLY_TIMEOUT: Duration = Duration::from_secs(60);

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Reports a skipped test, or fails it when the run requires fixtures.
#[expect(
    clippy::print_stderr,
    reason = "a skipped test names its missing fixture"
)]
fn missing_fixture(required: bool, name: &str) {
    assert!(!required, "missing required fixture: {name}");
    eprintln!("skipping loopback test without {name}");
}

/// Whether a missing fixture fails the run instead of skipping its test.
fn fixtures_required() -> bool {
    env::var("CINNABAR_REQUIRE_FIXTURES").is_ok_and(|value| value == "1")
}

/// The executable `name` built beside the client, reported as a missing fixture without one.
fn sibling(name: &str) -> Option<PathBuf> {
    let client = Path::new(env!("CARGO_BIN_EXE_cinnabar-headless"));
    let path = client.with_file_name(format!("{name}{}", env::consts::EXE_SUFFIX));
    if !path.try_exists().unwrap() {
        missing_fixture(fixtures_required(), &format!("sibling {name}"));
        return None;
    }
    Some(path)
}

/// A client process and the controller driving it.
struct Client {
    process: Process,
    controller: Controller,
    _root: tempfile::TempDir,
}

impl Client {
    /// Starts a client with its own user directory and waits for its endpoint.
    fn launch() -> Self {
        let root = tempfile::tempdir().unwrap();
        let endpoint = root.path().join("endpoint.json");
        let mut process = Process(
            Launch::new(env!("CARGO_BIN_EXE_cinnabar-headless"))
                .env("CINNABAR_USER_ROOT", root.path())
                .env(developer_control::ENDPOINT_ENV, &endpoint)
                .spawn()
                .unwrap(),
        );
        test_time::eventually_within(REPLY_TIMEOUT, "developer endpoint", || {
            assert!(process.0.try_wait().unwrap().is_none());
            endpoint.exists()
        });
        Self {
            controller: Controller::connect(&endpoint).unwrap(),
            process,
            _root: root,
        }
    }

    fn try_call(&mut self, command: &Command) -> Result<Value, String> {
        self.controller.call(command, REPLY_TIMEOUT)
    }

    #[track_caller]
    fn call(&mut self, command: Command) -> Value {
        match self.try_call(&command) {
            Ok(reply) => reply,
            Err(error) => panic!("{command:?}: {error}"),
        }
    }

    fn connect(&mut self, address: &str) {
        self.call(Command::Connect {
            address: address.to_owned(),
            auth_cache: None,
        });
    }

    /// Leaves the server and checks that nothing of the session is reported any more.
    fn disconnect(&mut self) {
        self.call(Command::Disconnect);
        let state = self.call(Command::State);
        for field in ["session_active", "in_world", "driven"] {
            assert_eq!(state[field], false);
        }
        assert!(state["server_position"].is_null());
    }

    fn quit(mut self) {
        self.call(Command::Quit);
        test_time::eventually("graceful exit", || {
            self.process
                .0
                .try_wait()
                .unwrap()
                .is_some_and(|status| status.success())
        });
    }
}

#[test]
#[should_panic(expected = "missing required fixture: server")]
fn a_required_fixture_cannot_be_skipped() {
    missing_fixture(false, "server");
    missing_fixture(true, "server");
}

#[test]
fn reconnect_after_held_input() {
    let Ok(address) = env::var("CINNABAR_HEADLESS_FIXTURE") else {
        missing_fixture(fixtures_required(), "CINNABAR_HEADLESS_FIXTURE");
        return;
    };
    if sibling("bedrock-core").is_none() {
        return;
    }
    let runs = env::var("CINNABAR_HEADLESS_RECONNECTS").map_or(1, |n| n.parse::<u32>().unwrap());
    assert!(runs > 0);
    let start = Instant::now();
    let mut client = Client::launch();
    let mut warm = Duration::ZERO;
    for cycle in 0..=runs {
        let join = Instant::now();
        client.connect(&address);
        test_time::eventually_within(REPLY_TIMEOUT, "first physics tick", || {
            let state = client.call(Command::State);
            state["in_world"] == true && state["tick"].as_u64().is_some_and(|t| t > 0)
        });
        let state = client.call(Command::State);
        assert_eq!(state["driven"], false);
        assert!(state["server_position"].is_array());
        assert!(state["ignored_events"].is_object());
        let tick = state["tick"].as_u64().unwrap();
        client.call(Command::Input(InputCommand {
            hold: vec!["key.forward".into()],
            ..Default::default()
        }));
        test_time::eventually("six more input ticks", || {
            let state = client.call(Command::State);
            state["driven"] == true && state["tick"].as_u64().is_some_and(|t| t >= tick + 6)
        });
        client.disconnect();
        if cycle == 0 {
            eprintln!("cold launch and session {:?}", start.elapsed());
        } else {
            warm += join.elapsed();
        }
    }
    eprintln!("{runs} warm sessions, mean {:?}", warm / runs);
    client.quit();
}
