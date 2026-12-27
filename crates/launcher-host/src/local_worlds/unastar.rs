//! The separately installed server for Rust BDS worlds.

use std::{
    env,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use bridge::contract::HOSTED_WORLD_MAX_PLAYERS;
use launcher::{install_layout::InstallLayout, local_worlds::world::Generator};
use serde::Deserialize;

use crate::lifecycle::children::{self, StopOutcome};

use super::{
    Cancel,
    bds::{self, BDS_START_TIMEOUT, BDS_TRANSPORT, WORLDS_DIR},
    create_private_dir,
    ports::{free_bds_port, loopback, udp_port_range},
    process::{HostGrant, Instance, Launch, Runner, SAVE_BUDGET, StartSpec, launch},
    world::{WorldError, failed, wire_name},
    write_private,
};

const BIN_ENV: &str = "CINNABAR_UNASTAR_BIN";
const CONFIG_FILE: &str = "unastar.toml";
const UNASTAR_READY_MARKER: &str = "Server ready, entering tick loop";
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_CAPABILITIES_BYTES: usize = 16 * 1024;
const FLAT: &str = "super_flat";
const BEDROCK: &str = "bedrock";

#[derive(Deserialize)]
struct Capabilities {
    game_version: String,
    protocol: i32,
    generators: Vec<String>,
    transports: Vec<String>,
}

/// Older builds ignore arguments, so give them an empty directory and a missing config.
fn probe_capabilities(binary: &Path, runtime: &Path) -> anyhow::Result<Capabilities> {
    let dir = tempfile::tempdir_in(runtime)?;
    let mut command = Command::new(binary);
    command
        .arg("--capabilities")
        .current_dir(dir.path())
        .env("UNASTAR_CONFIG", dir.path().join(CONFIG_FILE))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let child = children::spawn(&mut command)?;
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let stdout = child.take_stdout().expect("piped Unastar stdout");
    // Drain even a small pipe while waiting for exit. A descendant may hold it open past exit.
    let (send, receive) = crossbeam_channel::bounded(1);
    let reader = thread::Builder::new().spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout
            .take(MAX_CAPABILITIES_BYTES as u64 + 1)
            .read_to_end(&mut bytes);
        let _ = send.send(result.map(|_| bytes));
    });
    if let Err(error) = reader {
        child.stop(Duration::ZERO);
        return Err(error.into());
    }
    ensure!(
        child.stop(deadline.saturating_duration_since(Instant::now())) == StopOutcome::Exited,
        "Unastar capability probe timed out"
    );
    let status = child.try_wait()?.context("missing Unastar exit status")?;
    ensure!(status.success(), "Unastar exited with {status}");
    let bytes = receive
        .recv_deadline(deadline)
        .context("reading Unastar capabilities")??;
    ensure!(
        bytes.len() <= MAX_CAPABILITIES_BYTES,
        "Unastar capabilities too large"
    );
    Ok(serde_json::from_slice(&bytes)?)
}

pub(super) struct UnastarRunner {
    binary_override: Option<PathBuf>,
    installed: PathBuf,
    sibling: PathBuf,
    runtime: PathBuf,
    generator: Option<String>,
}

impl UnastarRunner {
    /// Capture the launch environment without probing the filesystem until the first open.
    pub(super) fn new(layout: &InstallLayout) -> Self {
        let name = format!("unastar{}", env::consts::EXE_SUFFIX);
        Self {
            binary_override: env::var_os(BIN_ENV).map(PathBuf::from),
            installed: layout.user_data_root.join("unastar").join(&name),
            sibling: layout.core_executable.with_file_name(name),
            runtime: layout.user_data_root.join("unastar-runtime"),
            generator: env::var("CINNABAR_UNASTAR_GENERATOR").ok(),
        }
    }

    /// An explicit path is authoritative, including when the selected build has disappeared.
    fn binary(&self) -> Result<PathBuf, WorldError> {
        let binary = match self.binary_override.as_deref() {
            Some(path) if !path.as_os_str().is_empty() => {
                if !path.is_file() {
                    return Err(failed(format!(
                        "{BIN_ENV} is not a file: {}",
                        path.display()
                    )));
                }
                path
            }
            _ if self.installed.is_file() => &self.installed,
            _ if self.sibling.is_file() => &self.sibling,
            _ => {
                return Err(failed(format!(
                    "Unastar not found. Set {BIN_ENV} or install it at {} or {}",
                    self.installed.display(),
                    self.sibling.display()
                )));
            }
        };
        // The child changes directories, so even a bare relative override must bypass PATH lookup.
        std::path::absolute(binary).map_err(|error| failed(format!("locate Unastar: {error}")))
    }

    /// Unastar uses this choice only when the save has no generator record.
    fn generator_kind(&self, generator: Generator, binary: &Path) -> &str {
        if generator == Generator::Flat {
            return FLAT;
        }
        if let Some(kind) = self.generator.as_deref().filter(|kind| !kind.is_empty()) {
            return kind;
        }
        match probe_capabilities(binary, &self.runtime) {
            Ok(build) if build.generators.iter().any(|kind| kind == BEDROCK) => BEDROCK,
            Ok(build) => {
                tracing::info!(
                    game_version = %build.game_version,
                    protocol = build.protocol,
                    transports = ?build.transports,
                    "Unastar does not advertise {BEDROCK} generation, using {FLAT} for new Infinite worlds"
                );
                FLAT
            }
            Err(error) => {
                tracing::warn!(
                    "Unastar --capabilities failed ({error}), using {FLAT} for new Infinite worlds"
                );
                FLAT
            }
        }
    }

    /// Prepare the selected binary and its private launch files, clearing the previous host's grant.
    fn configure(
        &self,
        spec: &StartSpec,
        port: u16,
        max_players: u32,
    ) -> Result<Command, WorldError> {
        let binary = self.binary()?;
        create_private_dir(&self.runtime)
            .map_err(|error| failed(format!("prepare Unastar runtime: {error}")))?;
        let kind = self.generator_kind(spec.world.generator, &binary);
        let config = config(spec, port, max_players, kind)?;
        write_private(&self.runtime.join(CONFIG_FILE), config.as_bytes())
            .map_err(|error| failed(format!("write {CONFIG_FILE}: {error}")))?;
        // Unastar rejects semicolons in the MOTD and IP prefixes in the UDP range.
        let properties = bds::local_properties(
            spec,
            port,
            max_players,
            false,
            &spec.world.name.replace(';', " "),
            udp_port_range(port, max_players),
        );
        bds::write_properties(&self.runtime, &properties)?;
        bds::write_host_permissions(&self.runtime, spec.host_xuid.as_deref())?;
        let mut command = Command::new(binary);
        command
            .current_dir(&self.runtime)
            .env("UNASTAR_CONFIG", self.runtime.join(CONFIG_FILE))
            .env("RUST_LOG", "info");
        Ok(command)
    }
}

impl Runner for UnastarRunner {
    fn start(&self, spec: &StartSpec, cancel: &Cancel) -> Result<Arc<dyn Instance>, WorldError> {
        let max_players = bds::world_player_limit(spec, HOSTED_WORLD_MAX_PLAYERS);
        let port = free_bds_port(max_players, 0)?;
        let command = self.configure(spec, port, max_players)?;
        if cancel.is_cancelled() {
            return Err(WorldError::Cancelled);
        }

        let level = spec.dir.join("unastar");
        create_private_dir(&level)
            .map_err(|error| failed(format!("create Unastar world: {error}")))?;
        let link = self.runtime.join(WORLDS_DIR).join(&spec.world.id);
        bds::link_world(&link, &level)?;
        let process = launch(
            command,
            Launch {
                address: loopback(port),
                timeout: BDS_START_TIMEOUT,
                save_budget: SAVE_BUDGET,
                ready: |line| line.contains(UNASTAR_READY_MARKER),
                label: format!("unastar {}", spec.world.id),
                on_exit: Some(Box::new(move |_| bds::unlink_world(&link))),
                tap: None,
            },
            cancel,
        )?;
        Ok(process)
    }

    fn host_grant(&self) -> HostGrant {
        HostGrant::AtLaunch
    }
}

/// Unastar's default player database is shared across worlds unless scoped to the level.
fn config(spec: &StartSpec, port: u16, max_players: u32, kind: &str) -> Result<String, WorldError> {
    let world = &spec.world;
    let (view, _) = bds::view_and_tick(spec);
    let table = toml::toml! {
        [server]
        transport = BDS_TRANSPORT
        bind_address = (loopback(port))
        bind_address_v6 = ""
        lan_visibility = false
        max_players = max_players
        default_gamemode = (wire_name(world.game_mode))
        difficulty = (wire_name(world.difficulty))
        max_chunk_radius = view
        level_name = (world.id.as_str())
        online_mode = false
        allow_legacy_auth = true
        encryption_enabled = false

        [world.generator]
        kind = kind

        [players]
        data_dir = (format!("{WORLDS_DIR}/{}/playerdata", world.id))
    };
    toml::to_string(&table).map_err(|error| failed(format!("encode {CONFIG_FILE}: {error}")))
}

#[cfg(test)]
#[path = "unastar_tests.rs"]
mod tests;
