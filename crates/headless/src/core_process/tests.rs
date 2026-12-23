//! Runs the process owner against a stand-in core: this test binary, started again as a child.

use super::*;
use bridge::contract::{
    CONTROL_SCHEMA_VERSION, JSON_RPC_VERSION, METHOD_CONNECT, METHOD_EVENTS,
    METHOD_SERVER_TRUST_ANSWER,
};
use serde_json::{Value, json};
use std::{
    fs::{self, File, Permissions},
    io::{Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
        process::ExitStatusExt,
    },
};

const STAND_IN: &str = "CINNABAR_HEADLESS_STAND_IN_CORE";
/// The URL of the server a stand-in's joins ask about.
const ASKS: &str = "CINNABAR_HEADLESS_STAND_IN_ASKS";
/// What the stand-in records when asked for status before its last session has left.
pub(crate) const LEAVING: &str = "leaving";
/// What the stand-in records when a session that left takes its unanswered question with it.
const WITHDRAWN: &str = "withdrawn";

/// Starts [`stand_in_core`] as the process serving `socket_dir`.
pub(crate) fn stand_in(socket_dir: &Path, _files: &UserFiles) -> Result<Command> {
    let mut command = Command::new(env::current_exe()?);
    command
        .args([
            "--exact",
            "core_process::tests::stand_in_core",
            "--nocapture",
        ])
        .env(STAND_IN, socket_dir)
        .stdout(Stdio::null());
    Ok(command)
}

/// A stand-in that asks whether to trust the server at `url`.
pub(crate) fn asking(url: &str, socket_dir: &Path, files: &UserFiles) -> Result<Command> {
    let mut command = stand_in(socket_dir, files)?;
    command.env(ASKS, url);
    Ok(command)
}

/// The targets and trust answers `core` was given, with [`LEAVING`] wherever it was asked to wait.
pub(crate) fn requests(core: &Core) -> Vec<String> {
    let log = fs::read_to_string(core.socket_dir().join("requests")).unwrap();
    log.lines().map(str::to_owned).collect()
}

/// Serves both endpoints until stdin closes, as the real core does; idle in an ordinary run.
#[test]
fn stand_in_core() {
    let Some(dir) = env::var_os(STAND_IN).map(PathBuf::from) else {
        return;
    };
    let bind = |path: PathBuf| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(&path).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        listener
    };
    let log = File::create(dir.join("requests")).unwrap();
    let control = bind(bridge::control_endpoint_path(&dir));
    thread::spawn(move || {
        let mut joins = Joins {
            asks: env::var(ASKS).ok(),
            ..Default::default()
        };
        for stream in control.incoming() {
            answer(stream.unwrap(), &log, &mut joins).unwrap();
        }
    });
    let _sessions = bind(bridge::session_endpoint_path(&dir));
    io::copy(&mut io::stdin(), &mut io::sink()).unwrap();
}

/// What the stand-in reports about the session it was last given.
#[derive(Default)]
struct Joins {
    /// The URL every join asks about.
    asks: Option<String>,
    /// Whether that question is unanswered.
    pending: bool,
    /// Whether the next events reply is the last to carry it.
    withdrawing: bool,
    occupied: bool,
}

/// Answers one control request, reporting a session in progress once after every selection and
/// its question until it is answered or that session leaves.
fn answer(mut stream: UnixStream, mut log: &File, joins: &mut Joins) -> Result<()> {
    let mut length = [0; 4];
    stream.read_exact(&mut length)?;
    let mut request = vec![0; u32::from_be_bytes(length) as usize];
    stream.read_exact(&mut request)?;
    let request: Value = serde_json::from_slice(&request)?;
    let mut result = json!({"schema_version": CONTROL_SCHEMA_VERSION});
    if request["method"] == METHOD_CONNECT {
        writeln!(log, "{}", request["params"]["value"].as_str().unwrap())?;
        joins.occupied = true;
        joins.pending = joins.asks.is_some();
        joins.withdrawing = false;
    } else if request["method"] == METHOD_EVENTS {
        result["auth"] = json!({"state": "offline"});
        if joins.pending {
            result["server_trust"] = json!({"id": 1, "url": joins.asks});
        }
        if std::mem::take(&mut joins.withdrawing) {
            joins.pending = false;
            writeln!(log, "{WITHDRAWN}")?;
        }
    } else if request["method"] == METHOD_SERVER_TRUST_ANSWER {
        writeln!(log, "trusted {}", request["params"]["trusted"])?;
        joins.pending = false;
        result["answered"] = json!(true);
    } else {
        result["lifecycle"] = json!("running");
        result["pack_admission"] = json!({
            "attempt_id": 1,
            "offer": "optional",
            "pack_count": 0,
            "total_bytes": 0,
            "acquisition": "complete",
            "cache_loads": 0,
            "cache_hits": 0,
            "cache_misses": 0,
            "cache_stores": 0,
            "cache_errors": 0,
            "downstream_outcome": "handed_off_optional",
            "application": "unavailable",
        });
        if std::mem::take(&mut joins.occupied) {
            joins.withdrawing = joins.pending;
            writeln!(log, "{LEAVING}")?;
            result["network"] =
                json!({"attempt_id": 1, "local_runtime_id": 1, "round_trip_ms": null});
        }
    }
    let response = serde_json::to_vec(
        &json!({"jsonrpc": JSON_RPC_VERSION, "id": request["id"], "result": result}),
    )?;
    stream.write_all(&u32::try_from(response.len())?.to_be_bytes())?;
    stream.write_all(&response)?;
    Ok(())
}

/// Without its trust file the core joins servers the graphical client would ask about.
#[test]
fn the_real_core_is_given_the_files_under_the_user_root() -> Result<()> {
    let data = Path::new("root").join("data");
    let command = sibling(Path::new("sockets"), &UserFiles::new(Path::new("root")))?;
    let args: Vec<_> = command.get_args().collect();
    // The core accepts a trust file only with its control endpoint.
    assert!(args.iter().any(|arg| *arg == "-control-status"));
    for (flag, path) in [
        ("-socket-dir", PathBuf::from("sockets")),
        (
            "-resource-pack-cache-dir",
            data.join("resource-packs/v1/objects"),
        ),
        ("-server-trust-file", data.join(bridge::SERVER_TRUST_FILE)),
    ] {
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == flag && Path::new(pair[1]) == path),
            "{flag} {path:?} missing from {args:?}"
        );
    }
    Ok(())
}

/// A second join must reuse the process, and must not start while the first is still leaving.
#[test]
fn consecutive_selections_share_one_core_and_wait_for_the_last_session() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut slot = CoreSlot::new(stand_in);
    slot.select(root.path(), "127.0.0.1:1")?;
    let first = slot.id();
    let core = slot.select(root.path(), "127.0.0.1:2")?;
    assert_eq!(requests(core), ["127.0.0.1:1", LEAVING, "127.0.0.1:2"]);
    assert_eq!(slot.id(), first);
    Ok(())
}

/// A question the last session left unanswered must not be taken for the next one's.
#[test]
fn a_selection_waits_for_the_last_sessions_trust_question() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut slot = CoreSlot::new(|dir, files| asking("http://192.0.2.1:19132", dir, files));
    slot.select(root.path(), "127.0.0.1:1")?;
    let core = slot.select(root.path(), "127.0.0.1:2")?;
    assert_eq!(
        requests(core),
        ["127.0.0.1:1", LEAVING, WITHDRAWN, "127.0.0.1:2"]
    );
    Ok(())
}

/// A core lost between sessions costs a cold start, not the client.
#[test]
fn a_lost_core_is_replaced_on_the_next_selection() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut slot = CoreSlot::new(stand_in);
    slot.select(root.path(), "127.0.0.1:1")?;
    stop(&mut slot.core_mut().process.0, Duration::ZERO)?;
    let core = slot.select(root.path(), "127.0.0.1:2")?;
    assert_eq!(requests(core), ["127.0.0.1:2"]);
    Ok(())
}

/// Closing stdin ends a healthy core; one that ignores it is killed and reaped.
#[test]
fn stopping_a_core_always_reaps_it() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut core = Core::launch(root.path(), stand_in)?;
    assert!(stop(&mut core.process.0, test_time::DEFAULT_TIMEOUT)?.success());

    let mut hung = Command::new("sleep")
        .arg("600")
        .stdin(Stdio::piped())
        .spawn()?;
    let killed = stop(&mut hung, Duration::ZERO)?;
    assert_eq!(killed.signal(), Some(9));
    assert_eq!(hung.try_wait()?, Some(killed));
    Ok(())
}
