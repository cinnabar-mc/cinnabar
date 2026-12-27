//! The separately installed server for Rust BDS worlds.

use std::{env, path::PathBuf, process::Command, sync::Arc};

use bridge::contract::HOSTED_WORLD_MAX_PLAYERS;
use launcher::{install_layout::InstallLayout, local_worlds::world::Generator};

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

    /// Write the private launch files, clearing any previous host's grant.
    fn configure(&self, spec: &StartSpec, port: u16, max_players: u32) -> Result<(), WorldError> {
        create_private_dir(&self.runtime)
            .map_err(|error| failed(format!("prepare Unastar runtime: {error}")))?;
        let config = config(spec, port, max_players, self.generator.as_deref())?;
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
        bds::write_host_permissions(&self.runtime, spec.host_xuid.as_deref())
    }
}

impl Runner for UnastarRunner {
    fn start(&self, spec: &StartSpec, cancel: &Cancel) -> Result<Arc<dyn Instance>, WorldError> {
        let mut command = Command::new(self.binary()?);
        let max_players = bds::world_player_limit(spec, HOSTED_WORLD_MAX_PLAYERS);
        let port = free_bds_port(max_players, 0)?;
        self.configure(spec, port, max_players)?;
        command
            .current_dir(&self.runtime)
            .env("UNASTAR_CONFIG", self.runtime.join(CONFIG_FILE))
            .env("RUST_LOG", "info");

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
fn config(
    spec: &StartSpec,
    port: u16,
    max_players: u32,
    generator: Option<&str>,
) -> Result<String, WorldError> {
    let world = &spec.world;
    // Default builds need no game assets for super_flat. CINNABAR_UNASTAR_GENERATOR=bedrock
    // requires a server built with the optional bedrock-worldgen feature.
    let kind = match world.generator {
        Generator::Flat => "super_flat",
        Generator::Normal => generator
            .filter(|kind| !kind.is_empty())
            .unwrap_or("super_flat"),
    };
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
