//! Resolve the local server, select the generator and launch a Rust BDS world.

use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use bridge::contract::HOSTED_WORLD_MAX_PLAYERS;
use launcher::{install_layout::InstallLayout, local_worlds::world::Generator};
use serde::Deserialize;

use crate::lifecycle::children;
use unastar_provision::{PendingActivation, UnastarProvision};

#[path = "unastar_provision.rs"]
mod unastar_provision;

use super::{
    Cancel,
    bds::{self, BDS_START_TIMEOUT, BDS_TRANSPORT, WORLDS_DIR},
    create_private_dir,
    file_cache::FileCache,
    ports::{free_bds_port, loopback, udp_port_range},
    process::{
        HostGrant, Instance, Launch, Runner, SAVE_BUDGET, StartSpec, launch, launch_observed,
    },
    world::{WorldError, failed, wire_name},
    write_private,
};

const BIN_ENV: &str = "CINNABAR_UNASTAR_BIN";
const CONFIG_FILE: &str = "unastar.toml";
pub(super) const UNASTAR_READY_MARKER: &str = "Server ready, entering tick loop";
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CAPABILITIES_BYTES: usize = 16 * 1024;
const FLAT: &str = "super_flat";
const BEDROCK: &str = "bedrock";

#[derive(Debug, Deserialize)]
struct Capabilities {
    #[serde(default)]
    game_version: String,
    #[serde(default)]
    protocol: i32,
    generators: Vec<String>,
    #[serde(default)]
    runtime_data: bool,
    #[serde(default)]
    transports: Vec<String>,
}

/// Managed releases must support both world types regardless of the save being opened.
fn validate_managed(binary: &Path, cancel: &Cancel) -> Result<(), WorldError> {
    let binary =
        std::path::absolute(binary).map_err(|error| failed(format!("locate Unastar: {error}")))?;
    let scratch = binary.parent().expect("managed release directory");
    let build = probe_capabilities(&binary, scratch, cancel, PROBE_TIMEOUT)
        .map_err(|error| failed(format!("Unastar --capabilities failed: {error}")))?;
    if build.protocol != protocol::PROTOCOL_VERSION
        || build.game_version != protocol::GAME_VERSION
        || !build.runtime_data
        || !build.transports.iter().any(|name| name == BDS_TRANSPORT)
        || ![BEDROCK, FLAT]
            .into_iter()
            .all(|kind| build.generators.iter().any(|name| name == kind))
    {
        return Err(failed("Unastar --capabilities does not match this client"));
    }
    Ok(())
}

/// Older builds ignore arguments and may write a default config unless its parent is absent.
fn probe_capabilities(
    binary: &Path,
    runtime: &Path,
    cancel: &Cancel,
    timeout: Duration,
) -> anyhow::Result<Capabilities> {
    let dir = tempfile::tempdir_in(runtime)?;
    let mut command = Command::new(binary);
    command
        .arg("--capabilities")
        .current_dir(dir.path())
        .env(
            "UNASTAR_CONFIG",
            dir.path().join("missing").join(CONFIG_FILE),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let bytes = children::probe::output(
        &mut command,
        cancel.receiver(),
        timeout,
        MAX_CAPABILITIES_BYTES,
    )?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub(super) struct UnastarRunner {
    provision: UnastarProvision,
    binary_override: Option<PathBuf>,
    installed: PathBuf,
    sibling: PathBuf,
    runtime: PathBuf,
    generator: Option<String>,
    /// Whether each probed local build has the Bedrock generator and needs runtime data.
    local_builds: FileCache<(bool, bool)>,
}

impl UnastarRunner {
    /// Capture the launch environment without probing the filesystem until the first open.
    pub(super) fn new(layout: &InstallLayout) -> Self {
        let name = format!("unastar{}", env::consts::EXE_SUFFIX);
        let provision = UnastarProvision::new(layout);
        Self {
            installed: provision.root.join(&name),
            provision,
            binary_override: env::var_os(BIN_ENV).map(PathBuf::from),
            sibling: layout.core_executable.with_file_name(name),
            runtime: layout.user_data_root.join("unastar-runtime"),
            generator: env::var("CINNABAR_UNASTAR_GENERATOR").ok(),
            local_builds: FileCache::default(),
        }
    }

    /// Local paths always win and never participate in managed activation.
    fn binary(&self, cancel: &Cancel) -> Result<(PathBuf, Option<PendingActivation>), WorldError> {
        let (binary, pending) = match self.binary_override.as_deref() {
            Some(path) if !path.as_os_str().is_empty() => {
                if !path.is_file() {
                    return Err(failed(format!(
                        "{BIN_ENV} is not a file: {}",
                        path.display()
                    )));
                }
                (path.to_owned(), None)
            }
            _ if self.installed.is_file() => (self.installed.clone(), None),
            _ if self.sibling.is_file() => (self.sibling.clone(), None),
            _ => {
                let (path, activation) =
                    self.provision.managed_binary(cancel)?.ok_or_else(|| {
                        failed(format!(
                            "Unastar not found. Set {BIN_ENV} or install it at {} or {}",
                            self.installed.display(),
                            self.sibling.display()
                        ))
                    })?;
                (path, Some(activation))
            }
        };
        // The child changes directories, so even a bare relative override must bypass PATH lookup.
        let path = std::path::absolute(binary)
            .map_err(|error| failed(format!("locate Unastar: {error}")))?;
        Ok((path, pending))
    }

    /// Unastar uses this choice only when the save has no generator record.
    fn generator_kind(&self, generator: Generator, bedrock: bool) -> &str {
        if generator == Generator::Flat {
            return FLAT;
        }
        if let Some(kind) = self.generator.as_deref().filter(|kind| !kind.is_empty()) {
            return kind;
        }
        if bedrock { BEDROCK } else { FLAT }
    }

    /// Data requirements apply to every generator, including Flat and explicit overrides.
    fn prepare(
        &self,
        generator: Generator,
        cancel: &Cancel,
    ) -> Result<(Command, &str, Option<PendingActivation>), WorldError> {
        let (binary, pending) = self.binary(cancel)?;
        create_private_dir(&self.runtime)
            .map_err(|error| failed(format!("prepare Unastar runtime: {error}")))?;
        let (bedrock, required) = if pending.is_some() {
            // Provisioning already checked both capabilities.
            (true, true)
        } else {
            let probe = || match probe_capabilities(&binary, &self.runtime, cancel, PROBE_TIMEOUT) {
                Ok(build) => Ok(Some((
                    build.generators.iter().any(|kind| kind == BEDROCK),
                    build.runtime_data,
                ))),
                Err(_) if cancel.is_cancelled() => Err(WorldError::Cancelled),
                Err(error) => {
                    tracing::warn!(
                        "Unastar --capabilities failed ({error}), assuming a legacy build"
                    );
                    Ok(None)
                }
            };
            self.local_builds
                .get_or_check(&binary, probe)?
                .unwrap_or_default()
        };
        let kind = self.generator_kind(generator, bedrock);
        let mut command = Command::new(binary);
        self.provision
            .configure_data(&mut command, required, cancel)?;
        Ok((command, kind, pending))
    }

    /// The child changes working directories before reading its environment.
    fn cache_dir(&self) -> Result<PathBuf, WorldError> {
        std::path::absolute(self.provision.root.join("cache"))
            .map_err(|error| failed(format!("locate Unastar cache: {error}")))
    }

    /// Prepare the selected binary and its private launch files, clearing the previous host's grant.
    fn configure(
        &self,
        spec: &StartSpec,
        max_players: u32,
        cancel: &Cancel,
    ) -> Result<(Command, u16, Option<PendingActivation>), WorldError> {
        if cancel.is_cancelled() {
            return Err(WorldError::Cancelled);
        }
        let prepared = self.prepare(spec.world.generator, cancel);
        self.provision.downloads.set_op(None, None, 0, 0);
        let (mut command, kind, pending) = prepared?;
        if cancel.is_cancelled() {
            return Err(WorldError::Cancelled);
        }
        let port = free_bds_port(max_players, 0)?;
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
        command
            .current_dir(&self.runtime)
            .env("UNASTAR_CONFIG", self.runtime.join(CONFIG_FILE))
            .env("UNASTAR_CACHE_DIR", self.cache_dir()?)
            .env("RUST_LOG", "info");
        Ok((command, port, pending))
    }
}

impl Runner for UnastarRunner {
    fn setup_progress(&self) -> Option<launcher::local_worlds::world::Setup> {
        self.provision.downloads.active_download()
    }

    fn start(&self, spec: &StartSpec, cancel: &Cancel) -> Result<Arc<dyn Instance>, WorldError> {
        let max_players = bds::world_player_limit(spec, HOSTED_WORLD_MAX_PLAYERS);
        let (command, port, pending) = self.configure(spec, max_players, cancel)?;
        if cancel.is_cancelled() {
            return Err(WorldError::Cancelled);
        }

        create_private_dir(&self.cache_dir()?)
            .map_err(|error| failed(format!("create Unastar cache: {error}")))?;
        let level = spec.dir.join("unastar");
        create_private_dir(&level)
            .map_err(|error| failed(format!("create Unastar world: {error}")))?;
        let link = self.runtime.join(WORLDS_DIR).join(&spec.world.id);
        bds::link_world(&link, &level)?;
        let startup = Launch {
            address: loopback(port),
            timeout: BDS_START_TIMEOUT,
            save_budget: SAVE_BUDGET,
            ready: |line| line.contains(UNASTAR_READY_MARKER),
            label: format!("unastar {}", spec.world.id),
            on_exit: Some(Box::new(move |_| bds::unlink_world(&link))),
            tap: None,
        };
        if let Some(pending) = pending {
            let process = launch(command, startup, cancel)?;
            self.provision.activate(pending);
            return Ok(process);
        }
        let rejected_level = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&rejected_level);
        let process = launch_observed(command, startup, cancel, move |line| {
            if line.contains("compression_level") {
                seen.store(true, Ordering::Relaxed);
            }
        }).map_err(|error| {
            if matches!(error, WorldError::Failed(_)) && rejected_level.load(Ordering::Relaxed) {
                WorldError::Invalid(format!(
                    "Local Unastar rejected compression_level = 0. Update or rebuild Unastar, or unset {BIN_ENV} and remove local overrides to use the managed release."
                ))
            } else {
                error
            }
        })?;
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
        // Negotiate the batch header but send uncompressed payloads in both directions.
        compression_algorithm = "snappy"
        compression_level = 0
        compression_threshold = 0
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
