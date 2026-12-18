//! Tool arguments mapped onto control commands, with paths resolved against the checkout.

use std::{
    net::IpAddr,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use developer_control::{
    camera::CameraPath,
    protocol::{
        Command, Condition, GlobalPackAction, InputCommand, RecordSettings, SignInFixtureState,
    },
};
use serde_json::{Value, json};

/// Default reply wait for quick commands.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Encoding and muxing a long recording can take a while after `record_stop`.
pub const RECORD_STOP_TIMEOUT: Duration = Duration::from_secs(600);
/// Extra reply slack beyond a `wait_for` timeout.
const WAIT_SLACK: Duration = Duration::from_secs(5);
const DEFAULT_WAIT_MS: u64 = 60_000;

fn parse<T: serde::de::DeserializeOwned>(arguments: &Value, what: &str) -> Result<T, String> {
    serde_json::from_value(arguments.clone()).map_err(|error| format!("bad {what}: {error}"))
}

/// `name` relative to the checkout unless absolute.
pub fn resolve(repo: &Path, name: &str) -> PathBuf {
    let path = Path::new(name);
    if path.is_absolute() {
        path.to_owned()
    } else {
        repo.join(path)
    }
}

/// A fresh file under the control directory, e.g. `screenshots/1700000000123.png`.
pub fn generated(control_dir: &Path, folder: &str, extension: &str) -> PathBuf {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    control_dir
        .join(folder)
        .join(format!("{millis}.{extension}"))
}

/// The command and reply timeout for a pass-through tool.
pub fn command(
    name: &str,
    arguments: &Value,
    repo: &Path,
    control_dir: &Path,
) -> Result<(Command, Duration), String> {
    Ok(match name {
        "input" => (
            Command::Input(parse::<InputCommand>(arguments, "input")?),
            CALL_TIMEOUT,
        ),
        "import_skin" | "import_cape" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Import {
                path: String,
            }
            let import: Import = parse(arguments, name)?;
            let path = resolve(repo, &import.path);
            let command = if name == "import_cape" {
                Command::ImportCape { path }
            } else {
                Command::ImportSkin { path }
            };
            (command, CALL_TIMEOUT)
        }
        "chat" => {
            let text = arguments
                .get("text")
                .and_then(Value::as_str)
                .ok_or("`text` is required")?;
            (
                Command::Chat {
                    text: text.to_owned(),
                },
                CALL_TIMEOUT,
            )
        }
        "camera_path" => {
            if arguments.get("release").and_then(Value::as_bool) == Some(true) {
                (Command::CameraRelease, CALL_TIMEOUT)
            } else {
                let path: CameraPath = parse(arguments, "camera path")?;
                path.validate()?;
                (Command::CameraPath(path), CALL_TIMEOUT)
            }
        }
        "test_cape" | "test_accounts" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Toggle {
                enabled: bool,
            }
            let Toggle { enabled } = parse(arguments, name)?;
            let command = if name == "test_cape" {
                Command::TestCape { enabled }
            } else {
                Command::TestAccounts { enabled }
            };
            (command, CALL_TIMEOUT)
        }
        "global_packs" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Packs {
                action: Option<GlobalPackAction>,
            }
            let Packs { action } = parse(arguments, "global packs")?;
            (Command::GlobalPacks { action }, CALL_TIMEOUT)
        }
        "log_filter_set" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Filter {
                spec: String,
            }
            let Filter { spec } = parse(arguments, "log filter")?;
            (Command::LogFilterSet { spec }, CALL_TIMEOUT)
        }
        "log_filter_get" => (Command::LogFilterGet, CALL_TIMEOUT),
        "crash" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Crash {
                kind: developer_control::protocol::CrashKind,
            }
            let Crash { kind } = parse(arguments, "crash")?;
            (Command::Crash { kind }, CALL_TIMEOUT)
        }
        "look_at" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Aim {
                unique_id: Option<i64>,
                position: Option<[f32; 3]>,
                #[serde(default)]
                frames: u32,
            }
            let aim: Aim = parse(arguments, "look_at")?;
            if aim.unique_id.is_some() == aim.position.is_some() {
                return Err("look_at needs exactly one of unique_id or position".into());
            }
            if aim
                .position
                .is_some_and(|point| !point.into_iter().all(f32::is_finite))
            {
                return Err("look_at position must be finite".into());
            }
            (
                Command::LookAt(developer_control::protocol::LookAt {
                    unique_id: aim.unique_id,
                    position: aim.position,
                    frames: aim.frames,
                }),
                CALL_TIMEOUT,
            )
        }
        "state" => (Command::State, CALL_TIMEOUT),
        "sign_in_fixture" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Fixture {
                state: SignInFixtureState,
            }
            let fixture: Fixture = parse(arguments, "sign-in fixture")?;
            (
                Command::SignInFixture {
                    state: fixture.state,
                },
                CALL_TIMEOUT,
            )
        }
        "wait_for" => {
            let condition: Condition = parse(
                arguments
                    .get("condition")
                    .ok_or("`condition` is required")?,
                "condition",
            )?;
            let timeout_ms = arguments
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_WAIT_MS);
            (
                Command::WaitFor {
                    condition,
                    timeout_ms: Some(timeout_ms),
                },
                Duration::from_millis(timeout_ms) + WAIT_SLACK,
            )
        }
        "screenshot" => {
            let path = arguments.get("path").and_then(Value::as_str).map_or_else(
                || generated(control_dir, "screenshots", "png"),
                |path| resolve(repo, path),
            );
            (Command::Screenshot { path }, CALL_TIMEOUT)
        }
        "record_start" => {
            let mut arguments = arguments.clone();
            let path = arguments.get("path").and_then(Value::as_str).map_or_else(
                || generated(control_dir, "recordings", "mp4"),
                |path| resolve(repo, path),
            );
            arguments["path"] = json!(path);
            let settings: RecordSettings = parse(&arguments, "recording")?;
            if settings.fps == 0 {
                return Err("`fps` must be positive".into());
            }
            (Command::RecordStart(settings), CALL_TIMEOUT)
        }
        "record_stop" => (Command::RecordStop, RECORD_STOP_TIMEOUT),
        _ => return Err(format!("unknown tool `{name}`")),
    })
}

/// Whether `address` names this machine; remote joins need an explicit opt-in.
pub fn is_loopback(address: &str) -> bool {
    let host = match address.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => address,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}
