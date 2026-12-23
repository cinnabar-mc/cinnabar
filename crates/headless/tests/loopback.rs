use developer_control::{
    client::Controller,
    protocol::{Command, InputCommand},
};
use std::{
    env,
    process::{Child, Command as Launch},
    time::{Duration, Instant},
};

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

#[test]
#[should_panic(expected = "missing required fixture: server")]
fn a_required_fixture_cannot_be_skipped() {
    missing_fixture(false, "server");
    missing_fixture(true, "server");
}

#[test]
fn reconnect_after_held_input() {
    let required = env::var("CINNABAR_REQUIRE_FIXTURES").is_ok_and(|value| value == "1");
    let Ok(address) = env::var("CINNABAR_HEADLESS_FIXTURE") else {
        missing_fixture(required, "CINNABAR_HEADLESS_FIXTURE");
        return;
    };
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_cinnabar-headless"));
    let core = binary.with_file_name(format!("bedrock-core{}", env::consts::EXE_SUFFIX));
    if !core.try_exists().unwrap() {
        missing_fixture(required, "sibling bedrock-core");
        return;
    }
    let runs = env::var("CINNABAR_HEADLESS_RECONNECTS").map_or(1, |n| n.parse::<u32>().unwrap());
    assert!(runs > 0);
    let root = tempfile::tempdir().unwrap();
    let endpoint = root.path().join("endpoint.json");
    let start = Instant::now();
    let mut process = Process(
        Launch::new(binary)
            .env("CINNABAR_USER_ROOT", root.path())
            .env(developer_control::ENDPOINT_ENV, &endpoint)
            .spawn()
            .unwrap(),
    );
    let timeout = Duration::from_secs(60);
    test_time::eventually_within(timeout, "developer endpoint", || {
        assert!(process.0.try_wait().unwrap().is_none());
        endpoint.exists()
    });
    let mut controller = Controller::connect(&endpoint).unwrap();
    let mut call = |cmd| controller.call(&cmd, timeout).unwrap();
    let mut warm = Duration::ZERO;
    for cycle in 0..=runs {
        let join = Instant::now();
        call(Command::Connect {
            address: address.clone(),
            auth_cache: None,
        });
        test_time::eventually_within(timeout, "first physics tick", || {
            let state = call(Command::State);
            state["in_world"] == true && state["tick"].as_u64().is_some_and(|t| t > 0)
        });
        let state = call(Command::State);
        assert_eq!(state["driven"], false);
        assert!(state["server_position"].is_array());
        assert!(state["ignored_events"].is_object());
        let tick = state["tick"].as_u64().unwrap();
        call(Command::Input(InputCommand {
            hold: vec!["key.forward".into()],
            ..Default::default()
        }));
        test_time::eventually("six more input ticks", || {
            let state = call(Command::State);
            state["driven"] == true && state["tick"].as_u64().is_some_and(|t| t >= tick + 6)
        });
        call(Command::Disconnect);
        let state = call(Command::State);
        for field in ["session_active", "in_world", "driven"] {
            assert_eq!(state[field], false);
        }
        assert!(state["server_position"].is_null());
        if cycle == 0 {
            eprintln!("cold launch and session {:?}", start.elapsed());
        } else {
            warm += join.elapsed();
        }
    }
    eprintln!("{runs} warm sessions, mean {:?}", warm / runs);
    call(Command::Quit);
    test_time::eventually("graceful exit", || {
        process
            .0
            .try_wait()
            .unwrap()
            .is_some_and(|status| status.success())
    });
}
