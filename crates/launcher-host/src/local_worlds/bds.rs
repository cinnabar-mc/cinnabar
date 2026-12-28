use std::{
    ffi::OsString,
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Once},
    thread,
    time::{Duration, Instant},
};

use bridge::contract::HOSTED_WORLD_MAX_PLAYERS;
use crossbeam_channel::Receiver;
use launcher::local_worlds::{
    options::{Control, Storage, WorldOption as O},
    world::{Generator, World, WorldUpdate},
};

use super::{
    Cancel, create_private_dir,
    docker::DOCKER,
    junction::create_world_link,
    local_terrain::Bridge,
    ports::{LOCAL_SERVER_HOST, bds_udp_mapping, free_bds_port, lan_address, loopback},
    process::{ExitHook, HostGrant, Instance, Launch, LineTap, Process, Runner, StartSpec, launch},
    provision::{Provisioner, RuntimeKind, install_dir},
    store::LEVEL_DIR,
    world::{WorldError, failed, wire_name},
    write_private,
};

/// Names entries found at a world link and moved beside the world's data.
const DISPLACED_PREFIX: &str = "displaced-";

pub(crate) const BDS_START_TIMEOUT: Duration = Duration::from_secs(5 * 60);
pub(crate) const BDS_READY_MARKER: &str = "Server started.";
/// The server configuration each start writes into the install.
pub(crate) const PROPERTIES_FILE: &str = "server.properties";
/// The install folder holding the link to the open world.
pub(crate) const WORLDS_DIR: &str = "worlds";
/// BDS raises a smaller `view-distance` to this; it has no upper bound.
pub(super) const MIN_BDS_VIEW: u32 = 5;
/// BDS's `transport` setting for its NetherNet HTTP listener.
pub(crate) const BDS_TRANSPORT: &str = "nethernet";
/// Players Sleeping Percentage above 100, where no number of sleepers skips the night.
pub(crate) const SLEEP_DISABLED_PERCENTAGE: i32 = 101;
/// Makes existing BDS worlds use the launcher's selected game mode at login.
pub(crate) const FORCE_GAME_MODE: bool = true;

/// Hosts each world in the official Bedrock Dedicated Server, natively or in a container.
///
/// The NetherNet HTTP listener binds to loopback with online mode off; its UDP window is sized to
/// `max_players`. The world folder is exposed to the server through a directory link at
/// `worlds/<id>` inside the install, so only one world runs at a time.
pub(crate) struct BdsRunner {
    pub provisioner: Arc<Provisioner>,
    /// Added to the inherited environment.
    pub env: Vec<(OsString, OsString)>,
    /// `None` takes the runtime's default.
    pub start_timeout: Option<Duration>,
    pub max_players: u32,
    /// Zero selects an available loopback TCP and UDP window.
    pub host_port: u16,
    /// Enables BDS's LAN discovery.
    pub lan_visible: bool,
    /// Container-only discovery host port; zero uses the default discovery port.
    pub lan_host_port: u16,
    /// The Docker-compatible CLI of the container runtime.
    pub docker: String,
    /// Must name a digest.
    pub image: String,
    /// An APK-bundled translator; absent for native and container servers.
    pub translation: Option<Arc<super::translated::Translation>>,
}

impl BdsRunner {
    pub(crate) fn new(provisioner: Arc<Provisioner>, image: String) -> Self {
        Self {
            provisioner,
            env: Vec::new(),
            start_timeout: None,
            max_players: HOSTED_WORLD_MAX_PLAYERS,
            host_port: 0,
            lan_visible: false,
            lan_host_port: 0,
            docker: DOCKER.to_owned(),
            image,
            translation: None,
        }
    }

    /// Readies the world in `level` to answer the mods the player allows, or to run without the
    /// companion that does. A world whose companion cannot be readied still opens.
    fn prepare_terrain(
        &self,
        spec: &StartSpec,
        install: &Path,
        level: &Path,
        properties: &str,
        port: u16,
        max_players: u32,
    ) -> Result<Option<Arc<Bridge>>, WorldError> {
        if self.translation.is_some() {
            return Ok(None);
        }
        let id = &spec.world.id;
        let terrain = spec
            .local_terrain
            .prepare(id, level)
            .unwrap_or_else(|error| {
                tracing::warn!("local world {id}: terrain companion unavailable: {error}");
                None
            });
        // Adding or removing the companion changes which logs the final run needs.
        let updated = server_properties(spec, port, max_players, self.lan_visible);
        if properties != updated {
            write_properties(install, &updated)?;
        }
        Ok(terrain)
    }
}

impl Runner for BdsRunner {
    fn start(&self, spec: &StartSpec, cancel: &Cancel) -> Result<Arc<dyn Instance>, WorldError> {
        let runtime = self.provisioner.runtime_info().kind;
        if runtime == RuntimeKind::Container {
            return self.start_container(spec, cancel);
        }
        if runtime == RuntimeKind::Translated && self.translation.is_none() {
            return Err(WorldError::BackendUnavailable);
        }
        let binary = self.provisioner.ensure(cancel)?;
        let max_players = world_player_limit(spec, self.max_players);
        let port = free_bds_port(max_players, self.host_port)?;
        let install = install_dir(&binary)?;
        let world_dir = spec.dir.join(LEVEL_DIR);
        create_private_dir(&world_dir)
            .map_err(|error| failed(format!("create world folder: {error}")))?;
        let link = install.join(WORLDS_DIR).join(&spec.world.id);
        link_world(&link, &world_dir)?;
        let properties = server_properties(spec, port, max_players, self.lan_visible);
        if let Err(error) = write_properties(install, &properties)
            .and_then(|()| write_host_permissions(install, spec.host_xuid.as_deref()))
        {
            unlink_world(&link);
            return Err(error);
        }
        let run = |label: &str, terrain: Option<Arc<Bridge>>| {
            let (mut command, code_cache) = match &self.translation {
                Some(translation) => {
                    let (command, used) =
                        translation.command(&binary, &self.provisioner, cancel)?;
                    (command, Some(used))
                }
                None => (Command::new(binary.as_os_str()), None),
            };
            let stop_budget = code_cache
                .as_ref()
                .map_or(super::process::SAVE_BUDGET, |used| used.stop_budget());
            command
                .current_dir(install)
                .env("LD_LIBRARY_PATH", ".")
                .envs(self.env.iter().map(|(key, value)| (key, value)));
            launch(
                command,
                Launch {
                    address: loopback(port),
                    save_budget: stop_budget,
                    timeout: self.start_timeout.unwrap_or(BDS_START_TIMEOUT),
                    ready: |line| line.contains(BDS_READY_MARKER),
                    label: format!("{label} {}", spec.world.id),
                    // Records the ending before the exit is reported, so a stopped create run's
                    // generation is settled before the final run chooses its mode.
                    on_exit: code_cache
                        .map(|used| Box::new(move |ending| used.finish(ending)) as ExitHook),
                    tap: terrain.map(|terrain| {
                        Box::new(move |line: &str| terrain.observe(line)) as LineTap
                    }),
                },
                cancel,
            )
        };
        let id = &spec.world.id;
        let created = timed_create(id, || {
            create_world(&world_dir, || {
                let process = run("bds create", None)?;
                Ok(move || process.stop(super::process::SAVE_BUDGET))
            })
        });
        let configured = created.and_then(|created| {
            let fresh = created || spec.options_unapplied;
            timed("bds configure", id, || {
                super::level_dat::configure(&spec.world, &world_dir, fresh)
            })
        });
        let terrain = match configured.and_then(|()| {
            self.prepare_terrain(spec, install, &world_dir, &properties, port, max_players)
        }) {
            Ok(terrain) => terrain,
            Err(error) => {
                unlink_world(&link);
                return Err(error);
            }
        };
        let launched = timed("bds final run", id, || run("bds", terrain.clone()));
        let process = match launched {
            Ok(process) => process,
            Err(error) => {
                unlink_world(&link);
                return Err(error);
            }
        };
        if let Some(terrain) = terrain
            && let Err(error) = terrain.serve(Arc::clone(&process))
        {
            tracing::warn!("local world {id}: cannot serve terrain queries: {error}");
        }
        let instance = Arc::new(BdsInstance {
            process,
            install: install.to_path_buf(),
            link,
            unlinked: Once::new(),
            lan_address: self.lan_visible.then(|| lan_address(0)),
            max_players,
        });
        let watched = Arc::clone(&instance);
        thread::spawn(move || {
            let _ = watched.process.exited().recv();
            watched.unlink();
        });
        let instance: Arc<dyn Instance> = instance;
        Ok(instance)
    }

    /// A container's operator list is fixed when it launches; a native or translated server
    /// reloads its list from the install while running.
    fn host_grant(&self) -> HostGrant {
        match self.provisioner.runtime_info().kind {
            RuntimeKind::Container => HostGrant::AtLaunch,
            RuntimeKind::Native | RuntimeKind::Translated | RuntimeKind::None => {
                HostGrant::WhenReady
            }
        }
    }
}

/// Logs how long startup phase `phase` of world `id` took and whether it succeeded.
pub(crate) fn timed<T>(
    phase: &str,
    id: &str,
    run: impl FnOnce() -> Result<T, WorldError>,
) -> Result<T, WorldError> {
    let started = Instant::now();
    let result = run();
    let outcome = if result.is_ok() { "done" } else { "failed" };
    let elapsed = started.elapsed().as_millis();
    tracing::info!("{phase} {id}: {outcome} in {elapsed} ms");
    result
}

/// Runs `create`, a [`create_world`] call, and logs its span unless the world already existed.
pub(crate) fn timed_create(
    id: &str,
    create: impl FnOnce() -> Result<bool, WorldError>,
) -> Result<bool, WorldError> {
    let started = Instant::now();
    let result = create();
    if !matches!(result, Ok(false)) {
        let outcome = if result.is_ok() { "done" } else { "failed" };
        let elapsed = started.elapsed().as_millis();
        tracing::info!("bds create run {id}: {outcome} in {elapsed} ms");
    }
    result
}

/// A native server that drops its world link once it has exited.
struct BdsInstance {
    process: Arc<Process>,
    /// Holds the operator list the server reloads.
    install: PathBuf,
    link: PathBuf,
    unlinked: Once,
    lan_address: Option<String>,
    max_players: u32,
}

impl BdsInstance {
    fn unlink(&self) {
        self.unlinked.call_once(|| unlink_world(&self.link));
    }
}

impl Instance for BdsInstance {
    fn address(&self) -> &str {
        self.process.address()
    }

    fn request_stop(&self) {
        self.process.request_stop();
    }

    fn stop(&self, timeout: Duration) -> Result<(), String> {
        let stopped = self.process.stop(timeout);
        self.unlink();
        stopped
    }

    fn exited(&self) -> Receiver<()> {
        self.process.exited()
    }

    fn max_players(&self) -> Option<u32> {
        Some(self.max_players)
    }

    fn lan_address(&self) -> Option<&str> {
        self.lan_address.as_deref()
    }

    fn exited_cleanly(&self) -> bool {
        self.process.exited_cleanly()
    }

    fn console(&self, command: &str) -> io::Result<()> {
        self.process.send(command)
    }

    /// Rewrites the operator list and waits for BDS to confirm reloading it before the host joins.
    fn grant_host(&self, xuid: Option<&str>, cancel: &Cancel) -> Result<(), WorldError> {
        write_host_permissions(&self.install, xuid)?;
        self.process.send_confirmed(
            PERMISSION_RELOAD,
            PERMISSION_RELOADED,
            BDS_START_TIMEOUT,
            cancel,
        )
    }
}

/// The console command that makes a running BDS reread its operator list.
pub(crate) const PERMISSION_RELOAD: &str = "permission reload";
/// The server confirms the entire permission list after reloading operators.
const PERMISSION_RELOADED: &str = "Permissions reloaded from file.";

/// Lets BDS create a world that has no level data yet, so its own new-world setup (spawn search,
/// world version, flat layers) runs before owned fields change; true when it did. `start` runs a
/// server on the world, which is not yet reported running, and returns how to stop it.
pub(crate) fn create_world<S: FnOnce() -> Result<(), String>>(
    world_dir: &Path,
    start: impl FnOnce() -> Result<S, WorldError>,
) -> Result<bool, WorldError> {
    let level = world_dir.join("level.dat");
    if fs::exists(&level).map_err(|error| failed(format!("read world settings: {error}")))? {
        return Ok(false);
    }
    let stop = start().map_err(|error| match error {
        WorldError::Cancelled => error,
        error => failed(format!("create the new world: {error}")),
    })?;
    stop().map_err(|error| failed(format!("save the new world: {error}")))?;
    if !fs::exists(&level).unwrap_or(false) {
        return Err(failed(
            "the new world has no level data after its first start",
        ));
    }
    Ok(true)
}

/// BDS's view and tick distances. The view distance only caps each player's RequestChunkRadius, so
/// it defaults to the largest radius the client requests and a render-distance change needs no
/// restart.
pub(crate) fn view_and_tick(spec: &StartSpec) -> (u32, u32) {
    let view = spec
        .view_distance
        .filter(|view| *view > 0)
        .unwrap_or(render_api::MAX_VIEW_RADIUS_CHUNKS.unsigned_abs())
        .max(MIN_BDS_VIEW);
    (view, spec.world.options.get(O::SimulationDistance) as u32)
}

/// BDS's `level-type` for a generator.
pub(crate) fn level_type(generator: Generator) -> &'static str {
    match generator {
        Generator::Flat => "FLAT",
        Generator::Normal => "DEFAULT",
    }
}

/// The per-launch BDS configuration. Seed, level type and the initial settings apply only when
/// the world is first created; game mode and difficulty apply on every start.
pub(crate) fn server_properties(
    spec: &StartSpec,
    port: u16,
    max_players: u32,
    lan_visible: bool,
) -> String {
    local_properties(
        spec,
        port,
        max_players,
        lan_visible,
        &spec.world.name,
        bds_udp_mapping(port, port, max_players),
    )
}

/// Both servers read the same world options but accept different MOTDs and UDP mappings.
pub(super) fn local_properties(
    spec: &StartSpec,
    port: u16,
    max_players: u32,
    lan_visible: bool,
    server_name: &str,
    udp_ports: String,
) -> String {
    let world = &spec.world;
    let (view, _) = view_and_tick(spec);
    let mut properties = String::new();
    for (key, value) in [
        ("server-name", sanitize_property(server_name)),
        ("gamemode", wire_name(world.game_mode)),
        ("force-gamemode", FORCE_GAME_MODE.to_string()),
        ("difficulty", wire_name(world.difficulty)),
        ("max-players", max_players.to_string()),
        ("online-mode", "false".to_owned()),
        ("allow-list", "false".to_owned()),
        ("server-port", port.to_string()),
        ("server-ip", LOCAL_SERVER_HOST.to_owned()),
        ("server-udp-ports", udp_ports),
        ("level-name", world.id.clone()),
        ("level-seed", world.seed.to_string()),
        ("level-type", level_type(world.generator).to_owned()),
        ("view-distance", view.to_string()),
        ("player-idle-timeout", "0".to_owned()),
        ("transport", BDS_TRANSPORT.to_owned()),
        ("enable-lan-visibility", lan_visible.to_string()),
    ] {
        let _ = writeln!(properties, "{key}={value}");
    }
    for (key, value) in option_properties(spec) {
        let _ = writeln!(properties, "{key}={value}");
    }
    properties
}

/// Replaces the server configuration before launch.
pub(super) fn write_properties(install: &Path, properties: &str) -> Result<(), WorldError> {
    write_private(&install.join(PROPERTIES_FILE), properties.as_bytes())
        .map_err(|error| failed(format!("write server.properties: {error}")))
}

/// BDS's operator list in the install, keyed by XUID.
pub(crate) const PERMISSIONS_FILE: &str = "permissions.json";

/// Makes the host an operator as a vanilla world owner is; a malformed XUID grants nobody. BDS
/// reads XUIDs only from service-signed logins, so friends and other joiners keep the world's
/// default permission. Rewriting the list each start drops an earlier account's grant from the
/// shared install.
pub(crate) fn write_host_permissions(
    install: &Path,
    host_xuid: Option<&str>,
) -> Result<(), WorldError> {
    let operators: Vec<_> = host_xuid
        .filter(|xuid| bridge::valid_cinnabar_xuid(xuid))
        .iter()
        .map(|xuid| serde_json::json!({ "permission": "operator", "xuid": xuid }))
        .collect();
    write_private(
        &install.join(PERMISSIONS_FILE),
        serde_json::Value::from(operators).to_string().as_bytes(),
    )
    .map_err(|error| failed(format!("write {PERMISSIONS_FILE}: {error}")))
}

/// Limits a single-player world to its host while keeping multiplayer's configured capacity.
pub(crate) fn world_player_limit(spec: &StartSpec, configured: u32) -> u32 {
    if spec.world.options.enabled(O::Multiplayer) {
        configured.max(1)
    } else {
        1
    }
}

/// Generates the shared option properties used by native and container BDS.
pub(crate) fn option_properties(spec: &StartSpec) -> Vec<(&'static str, String)> {
    let mut properties: Vec<_> = O::ALL
        .iter()
        .filter_map(|&id| {
            let definition = id.definition();
            let Storage::Property(key, _) = definition.storage else {
                return None;
            };
            let options = &spec.world.options;
            let value = match definition.control {
                launcher::local_worlds::options::Control::Toggle => options.enabled(id).to_string(),
                launcher::local_worlds::options::Control::Choice(choices) => choices
                    .iter()
                    .find(|choice| choice.value == options.get(id))
                    .expect("validated world option")
                    .wire
                    .to_owned(),
                launcher::local_worlds::options::Control::Number { .. } => {
                    options.get(id).to_string()
                }
            };
            Some((key, value))
        })
        .collect();
    if spec.world.backend == bridge::Backend::Bds {
        let level = spec.dir.join(LEVEL_DIR);
        let (resources, behaviour) = super::packs::active_lists(&level);
        let logs = resources || behaviour;
        properties.extend([
            ("texturepack-required", resources.to_string()),
            ("content-log-file-enabled", logs.to_string()),
            ("content-log-console-output-enabled", logs.to_string()),
        ]);
    }
    properties
}

/// Console commands that make the running server match `world` after `update` changed it; both
/// servers take the same ones. Settings read only at startup, the default game mode among them,
/// yield none.
pub(crate) fn live_commands(world: &World, update: &WorldUpdate) -> Vec<String> {
    let options = &world.options;
    let mut commands = Vec::new();
    if update.difficulty.is_some() {
        commands.push(format!("difficulty {}", wire_name(world.difficulty)));
    }
    let changed = |id: O| {
        id.supported_by(world.backend)
            && update
                .options
                .as_ref()
                .is_some_and(|changes| changes.get(id).is_some())
    };
    // Cheats first, so the rules they gate apply after them.
    for &id in O::ALL.iter().filter(|&&id| changed(id)) {
        let rule = |key: &str, value: String| format!("gamerule {key} {value}");
        match (id, id.definition().storage) {
            (O::ActivateCheats, _) => commands.push(format!(
                "changesetting allow-cheats {}",
                options.enabled(id)
            )),
            (O::AlwaysDay, _) => {
                commands.push(format!("alwaysday {}", options.enabled(id)));
                if !options.enabled(id) {
                    commands.push(rule(
                        rule_key(O::DaylightCycle),
                        options.enabled(O::DaylightCycle).to_string(),
                    ));
                }
            }
            (O::SleepSkipNight | O::SleepPercentage, _) => {
                let percentage = if options.enabled(O::SleepSkipNight) {
                    options.get(O::SleepPercentage)
                } else {
                    SLEEP_DISABLED_PERCENTAGE
                };
                commands.push(rule(rule_key(O::SleepPercentage), percentage.to_string()));
            }
            (_, Storage::Rule(key)) => commands.push(rule(
                key,
                match id.definition().control {
                    Control::Toggle => options.enabled(id).to_string(),
                    Control::Choice(choices) => choices
                        .iter()
                        .find(|choice| choice.value == options.get(id))
                        .map_or_else(
                            || options.get(id).to_string(),
                            |choice| choice.wire.to_owned(),
                        ),
                    Control::Number { .. } => options.get(id).to_string(),
                },
            )),
            (
                _,
                Storage::Level(_)
                | Storage::Property(..)
                | Storage::Combined
                | Storage::Config
                | Storage::Experiment(_),
            ) => {}
        }
    }
    commands.dedup();
    commands
}

/// The game rule behind a rule-stored option.
fn rule_key(id: O) -> &'static str {
    match id.definition().storage {
        Storage::Rule(key) => key,
        storage => unreachable!("{id:?} is stored as {storage:?}, not a game rule"),
    }
}

/// Drops control characters and `#`, which would end or comment out a property line.
pub(crate) fn sanitize_property(value: &str) -> String {
    value
        .chars()
        .filter(|&character| character >= ' ' && character != '\u{7f}' && character != '#')
        .collect()
}

/// Exposes `target` at `link`: a junction on Windows, which needs no privilege; a symlink elsewhere.
pub(crate) fn link_world(link: &Path, target: &Path) -> Result<(), WorldError> {
    if let Some(parent) = link.parent() {
        create_private_dir(parent)
            .map_err(|error| failed(format!("prepare worlds folder: {error}")))?;
    }
    unlink_world(link);
    if resolves_to(link, target) {
        return Ok(());
    }
    move_occupant_aside(link, target)
        .map_err(|error| failed(format!("move aside the entry at the world link: {error}")))?;
    create_world_link(link, target).map_err(|error| failed(format!("link world folder: {error}")))
}

/// Whether `link` is a surviving link, such as one another process holds open, already reaching
/// `target`.
fn resolves_to(link: &Path, target: &Path) -> bool {
    match (fs::canonicalize(link), fs::canonicalize(target)) {
        (Ok(link), Ok(target)) => link == target,
        _ => false,
    }
}

/// Moves what [`unlink_world`] left at `link` into a free `displaced-N` beside `target`: it may
/// hold world data, so it is kept, and the world's own folder owns it from then on.
fn move_occupant_aside(link: &Path, target: &Path) -> io::Result<()> {
    if fs::symlink_metadata(link).is_err() {
        return Ok(());
    }
    let parent = target.parent().unwrap_or(target);
    let free = (1u32..)
        .map(|number| parent.join(format!("{DISPLACED_PREFIX}{number}")))
        .find(|path| fs::symlink_metadata(path).is_err())
        .expect("a displaced entry name is free");
    tracing::warn!(
        "moving the unexpected entry at {} to {}",
        link.display(),
        free.display()
    );
    fs::rename(link, free)
}

/// Removes only the link, never the world data it points at; a real folder goes only when empty.
pub(crate) fn unlink_world(link: &Path) {
    let Ok(metadata) = fs::symlink_metadata(link) else {
        return;
    };
    let kind = metadata.file_type();
    if kind.is_symlink() {
        // Windows removes junctions and directory symlinks as folders, without following them.
        let _ = if cfg!(windows) {
            fs::remove_dir(link)
        } else {
            fs::remove_file(link)
        };
    } else if kind.is_dir() {
        let _ = fs::remove_dir(link);
    }
}

/// Drops world links and empty mount points from an install; false when anything else remains,
/// so deleting the install can never reach world data.
pub(crate) fn release_world_links(install: &Path) -> bool {
    let worlds = install.join(WORLDS_DIR);
    let entries = match fs::read_dir(&worlds) {
        Ok(entries) => entries,
        Err(error) => return error.kind() == io::ErrorKind::NotFound,
    };
    for entry in entries.flatten() {
        unlink_world(&entry.path());
    }
    fs::read_dir(worlds).is_ok_and(|mut left| left.next().is_none())
}

#[cfg(test)]
#[path = "bds_tests.rs"]
mod tests;
