//! Runs the process owner against a stand-in core: this test binary, started again as a child.

use super::*;
use bridge::contract::{CONTROL_SCHEMA_VERSION, JSON_RPC_VERSION, METHOD_CONNECT};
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
/// What the stand-in records when asked for status before its last session has left.
pub(crate) const LEAVING: &str = "leaving";

/// Starts [`stand_in_core`] as the process serving `socket_dir`.
pub(crate) fn stand_in(socket_dir: &Path, _pack_cache: &Path) -> Result<Command> {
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

/// The targets `core` was given, with [`LEAVING`] wherever it was asked to wait.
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
        let mut occupied = false;
        for stream in control.incoming() {
            answer(stream.unwrap(), &log, &mut occupied).unwrap();
        }
    });
    let _sessions = bind(bridge::session_endpoint_path(&dir));
    io::copy(&mut io::stdin(), &mut io::sink()).unwrap();
}

/// Answers one control request, reporting a session in progress once after every selection.
fn answer(mut stream: UnixStream, mut log: &File, occupied: &mut bool) -> Result<()> {
    let mut length = [0; 4];
    stream.read_exact(&mut length)?;
    let mut request = vec![0; u32::from_be_bytes(length) as usize];
    stream.read_exact(&mut request)?;
    let request: Value = serde_json::from_slice(&request)?;
    let mut result = json!({"schema_version": CONTROL_SCHEMA_VERSION});
    if request["method"] == METHOD_CONNECT {
        writeln!(log, "{}", request["params"]["value"].as_str().unwrap())?;
        *occupied = true;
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
        if std::mem::take(occupied) {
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
