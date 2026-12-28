use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard, TryLockError},
    thread,
    time::{Duration, Instant},
};

use bridge::{Backend, WorldState};
use crossbeam_channel::{Receiver, Sender, TryRecvError, TrySendError};
use launcher::local_worlds::{
    in_world::{Applied, Timing, timing},
    options::OptionChanges,
    packs::{PackKind, StagedPack, SubpackSelection, WorldPack, WorldPacks},
    world::{NewWorld, Prefs, PrefsUpdate, SetupState, World, WorldUpdate},
};

use crate::lifecycle::children::{self, ExitHookGuard};

use super::{
    Cancel, CancelHandle, LocalTerrain, cancel_pair, lock,
    process::{HostGrant, Instance, Runner, SAVE_BUDGET, StartSpec},
    provision::Provisioner,
    store::Store,
    world::{WorldError, failed, validate_name},
};

const DEFAULT_STOP_TIMEOUT: Duration = SAVE_BUDGET;
/// Outlasts the Docker probe's own timeout.
const DEFAULT_RUNTIME_WAIT: Duration = Duration::from_secs(25);
/// Covers a first sign-in's profile load, counted from before the server launches; a start then
/// proceeds without an operator.
const DEFAULT_HOST_WAIT: Duration = Duration::from_secs(30);
/// How often a start waiting on the host rechecks its cancel.
const HOST_POLL: Duration = Duration::from_millis(50);

/// The account hosting later opens, which BDS makes an operator as a vanilla world owner is.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Host {
    #[default]
    SignedOut,
    /// Signed in with the XUID still loading; BDS starts wait for it before reporting running.
    Loading,
    Xuid(String),
}

/// What a [`Manager`] is built from.
pub(crate) struct Parts {
    pub store: Arc<Store>,
    pub runner: Option<Arc<dyn Runner>>,
    pub unastar: Option<Arc<dyn Runner>>,
    /// Both local servers share this install's Minecraft EULA record.
    pub setup: Option<Arc<Provisioner>>,
    pub stop_timeout: Duration,
    /// How long a create waits for a runtime detection in flight.
    pub runtime_wait: Duration,
    /// How long a BDS start waits for a [`Host::Loading`] host, counted from before its launch.
    pub host_wait: Duration,
}

impl Parts {
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self {
            store,
            runner: None,
            unastar: None,
            setup: None,
            stop_timeout: DEFAULT_STOP_TIMEOUT,
            runtime_wait: DEFAULT_RUNTIME_WAIT,
            host_wait: DEFAULT_HOST_WAIT,
        }
    }
}

/// A saved list or the next save to wait for before retrying.
pub enum WorldList {
    Ready(Vec<World>),
    Waiting(Receiver<()>),
}

/// Owns the saved worlds and at most one running local server; clones share it.
#[derive(Clone)]
pub struct Manager {
    inner: Arc<Inner>,
}

struct Inner {
    store: Arc<Store>,
    runner: Option<Arc<dyn Runner>>,
    unastar: Option<Arc<dyn Runner>>,
    setup: Option<Arc<Provisioner>>,
    stop_timeout: Duration,
    runtime_wait: Duration,
    life: Mutex<Life>,
    host_wait: Duration,
    /// Read by each start; see [`Manager::set_host`].
    host: Mutex<Host>,
    host_changed: Condvar,
    local_terrain: LocalTerrain,
    player_name: Mutex<String>,
    /// Starts that have waited on a loading host, so tests can publish it mid-wait.
    #[cfg(test)]
    host_waits: std::sync::atomic::AtomicUsize,
    subscribers: Mutex<Vec<Sender<()>>>,
    /// Background starts, stops and exit watches still running.
    background: Mutex<usize>,
    background_done: Condvar,
    /// Asks the running server to stop its own way when the client exits without destructors.
    _exit: ExitHookGuard<'static>,
}

/// The single open world's lifecycle.
#[derive(Default)]
struct Life {
    state: WorldState,
    world: Option<World>,
    instance: Option<Arc<dyn Instance>>,
    failure: Option<String>,
    /// Cancels the start in progress when dropped.
    cancel_start: Option<CancelHandle>,
    /// Disconnects once the start in progress has finished, including stopping a cancelled server.
    start_done: Option<Receiver<()>>,
    /// Servers still saving or cleaning up after a close or exit, and exports still reading. An
    /// open waits for all of them, so a new server shares no world's files or backend resources.
    retiring: Vec<Retiring>,
    /// Counts opens, so a stop that finishes late never idles a newer open.
    generation: u64,
    /// Pending edits applied live by one server generation; only that server can save them.
    live_applied: Option<(u64, OptionChanges)>,
    /// The host this server took an operator grant for; see [`Manager::grant_operator`].
    op_granted_to: Option<String>,
}

/// A world whose exited or closing server has not finished backend cleanup, or that is exporting.
#[derive(Clone)]
struct Retiring {
    world_id: String,
    /// Disconnects once the server's backend cleanup, or the export, has finished.
    done: Receiver<()>,
}

impl Retiring {
    fn done(&self) -> bool {
        matches!(self.done.try_recv(), Err(TryRecvError::Disconnected))
    }
}

impl Manager {
    pub(crate) fn from_parts(parts: Parts) -> Self {
        Self {
            inner: Arc::new_cyclic(|inner| Inner {
                _exit: {
                    let inner = inner.clone();
                    children::on_exit(move || {
                        if let Some(inner) = inner.upgrade() {
                            Self { inner }.request_exit_stop();
                        }
                    })
                },
                store: parts.store,
                runner: parts.runner,
                unastar: parts.unastar,
                setup: parts.setup,
                stop_timeout: parts.stop_timeout,
                runtime_wait: parts.runtime_wait,
                life: Mutex::default(),
                host_wait: parts.host_wait,
                host: Mutex::default(),
                host_changed: Condvar::new(),
                local_terrain: LocalTerrain::default(),
                player_name: Mutex::default(),
                #[cfg(test)]
                host_waits: Default::default(),
                subscribers: Mutex::default(),
                background: Mutex::new(0),
                background_done: Condvar::new(),
            }),
        }
    }

    /// Deletes imports a killed client left behind; it walks and deletes folders, so it runs on
    /// the worlds worker.
    pub fn reclaim_abandoned_imports(&self) {
        self.inner.store.reclaim_abandoned_imports();
    }

    /// One saved world by its id.
    pub fn get(&self, id: &str) -> Result<World, WorldError> {
        self.inner.store.get(id)
    }

    /// Saved worlds after pending server saves finish, most recently played first.
    pub fn list(&self) -> Result<Vec<World>, WorldError> {
        loop {
            match self.try_list()? {
                WorldList::Ready(worlds) => return Ok(worlds),
                WorldList::Waiting(done) => _ = done.recv(),
            }
        }
    }

    /// Reads the list unless a save is pending. Retry when the returned channel disconnects.
    pub fn try_list(&self) -> Result<WorldList, WorldError> {
        if let Some(save) = lock(&self.inner.life)
            .retiring
            .iter()
            .find(|save| !save.done())
        {
            return Ok(WorldList::Waiting(save.done.clone()));
        }
        self.inner.store.list().map(WorldList::Ready)
    }

    /// World `id`'s saved menu thumbnail, if one was captured.
    #[must_use]
    pub fn thumbnail(&self, id: &str) -> Option<Vec<u8>> {
        self.inner.store.thumbnail(id)
    }

    /// Saves `image` as world `id`'s menu thumbnail.
    pub fn save_thumbnail(&self, id: &str, image: &[u8]) -> Result<(), WorldError> {
        self.inner.store.save_thumbnail(id, image)
    }

    /// Saves a world after any required runtime detection completes.
    /// A world whose packs cannot be installed is not kept.
    pub fn create(&self, world: &NewWorld) -> Result<World, WorldError> {
        let mut world = world.clone();
        world.name = validate_name(&world.name)?;
        let backend = self.creatable_backend(world.backend)?;
        world.backend = Some(backend);
        let created = self.inner.store.create(&world)?;
        for pack in &world.packs {
            let result = self
                .add_pack(&created.id, pack.kind, &pack.path, &|| false)
                .and_then(|packs| match &pack.subpack {
                    Some(selection) => self.select_subpack(&created.id, pack.kind, selection),
                    None => Ok(packs),
                });
            if let Err(error) = result {
                let _ = self.delete(&created.id);
                return Err(error);
            }
        }
        Ok(created)
    }

    /// Checks the pack archive at `file` for a world yet to be created and names what it holds,
    /// keeping nothing of it.
    pub fn preview_pack(
        &self,
        kind: PackKind,
        file: &std::path::Path,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<WorldPack, WorldError> {
        let staging = self.inner.store.staging()?;
        super::packs::preview(kind, file, &staging, cancelled)
    }

    /// Reads an archive for the create form, including dependencies on other staged files.
    pub fn stage_pack(
        &self,
        kind: PackKind,
        file: &std::path::Path,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<StagedPack, WorldError> {
        let staging = self.inner.store.staging()?;
        super::packs::stage(kind, file, &staging, cancelled)
    }

    /// Imports the `.mcworld` at `archive` as a new world on this machine's default backend.
    pub fn import(
        &self,
        archive: &std::path::Path,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<World, WorldError> {
        let backend = self.creatable_backend(None)?;
        super::import::import(
            &self.inner.store,
            archive,
            backend,
            &super::import::WORLD_LIMITS,
            cancelled,
        )
    }

    /// The backend a new world runs on, or why none can be saved yet.
    fn creatable_backend(&self, requested: Option<Backend>) -> Result<Backend, WorldError> {
        match requested.unwrap_or_default() {
            Backend::LegacyDragonfly => return Err(WorldError::LegacyWorld),
            Backend::Unastar => return Ok(Backend::Unastar),
            Backend::Bds => {}
        }
        if let Some(setup) = &self.inner.setup
            && !setup.await_runtime(self.inner.runtime_wait)
        {
            return Err(WorldError::RuntimePending);
        }
        if !self.bds_runnable() {
            return Err(WorldError::BackendUnavailable);
        }
        Ok(Backend::Bds)
    }

    fn bds_runnable(&self) -> bool {
        self.inner
            .setup
            .as_ref()
            .is_some_and(|setup| setup.status().0.state != SetupState::Unsupported)
    }

    /// Renames a world or changes its game mode or difficulty, which apply on its next open.
    pub fn update(&self, id: &str, update: &WorldUpdate) -> Result<World, WorldError> {
        self.inner.store.update(id, update)
    }

    /// Saves `update` to world `id` and sends the running server the commands that apply it at
    /// once; settings the server reads only at startup, or that it failed to take, apply on the
    /// next start.
    pub fn apply(&self, id: &str, update: &WorldUpdate) -> Result<Applied, WorldError> {
        let world = self.inner.store.update(id, update)?;
        let (instance, generation) = {
            let mut life = lock(&self.inner.life);
            let running = life.state == WorldState::Running
                && life.world.as_ref().is_some_and(|open| open.id == id);
            if !running {
                return Ok(Applied {
                    world,
                    missed: false,
                });
            }
            life.world = Some(world.clone());
            self.notify_subscribers();
            (life.instance.clone(), life.generation)
        };
        let Some(instance) = instance else {
            return Ok(Applied {
                world,
                missed: false,
            });
        };
        let mut commands = super::bds::live_commands(&world, update);
        let name = lock(&self.inner.player_name).clone();
        let target_missing = update.game_mode.is_some() && name.is_empty();
        if update.game_mode.is_some() && !name.is_empty() {
            let mode = super::world::wire_name(world.game_mode);
            commands.push(targeting(&format!("gamemode {mode}"), &name));
        }
        let sent = commands
            .iter()
            .all(|command| match instance.console(command) {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!("local world {id}: `{command}` failed: {error}");
                    false
                }
            });
        let sent = sent && !target_missing;
        if sent && let Some(changes) = &update.options {
            let mut life = lock(&self.inner.life);
            if life.generation == generation
                && life.state == WorldState::Running
                && life
                    .instance
                    .as_ref()
                    .is_some_and(|running| Arc::ptr_eq(running, &instance))
            {
                life.live_applied
                    .get_or_insert_with(|| (generation, OptionChanges::default()))
                    .1
                    .extend(&changes.filtered(|id| timing(id) == Timing::Live));
            }
        }
        // Cheats may just have come on. A failed grant is retried, so it is not a missed change.
        self.grant_operator(&name);
        Ok(Applied {
            world,
            missed: !sent,
        })
    }

    /// Deletes a world that is not open or saving.
    pub fn delete(&self, id: &str) -> Result<(), WorldError> {
        let life = lock(&self.inner.life);
        Self::ensure_idle(&life, id)?;
        self.inner.store.delete(id)
    }

    /// Refuses a change to world `id`'s files while its server runs, starts or saves.
    fn ensure_idle(life: &Life, id: &str) -> Result<(), WorldError> {
        // A stopping world is always retiring, so `saving` covers it.
        let open = matches!(life.state, WorldState::Starting | WorldState::Running);
        let saving = life
            .retiring
            .iter()
            .any(|retiring| retiring.world_id == id && !retiring.done());
        if saving || (open && life.world.as_ref().is_some_and(|world| world.id == id)) {
            return Err(WorldError::InUse);
        }
        Ok(())
    }

    /// The server folder of world `id`, once no server is using it.
    fn idle_level_dir(&self, id: &str) -> Result<std::path::PathBuf, WorldError> {
        let dir = self.inner.store.dir(id)?.join(super::store::LEVEL_DIR);
        if self.inner.store.get(id)?.backend == Backend::Unastar {
            return Err(WorldError::Rejected(
                "Rust BDS does not support world packs".into(),
            ));
        }
        Self::ensure_idle(&lock(&self.inner.life), id)?;
        Ok(dir)
    }

    /// The resource and behaviour packs world `id` carries.
    pub fn packs(&self, id: &str) -> Result<WorldPacks, WorldError> {
        super::packs::read(&self.idle_level_dir(id)?)
    }

    /// Adds the packs of `kind` in the archive at `file` to world `id`, ahead of its others.
    pub fn add_pack(
        &self,
        id: &str,
        kind: PackKind,
        file: &std::path::Path,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<WorldPacks, WorldError> {
        let level = self.idle_level_dir(id)?;
        std::fs::create_dir_all(&level)
            .map_err(|error| failed(format!("create world: {error}")))?;
        let staging = self.inner.store.staging()?;
        super::packs::add(&level, kind, file, &staging, cancelled)?;
        super::packs::read(&level)
    }

    /// Copies pack `pack` of `kind`, which world `id` lists without holding it, from the Bedrock
    /// game folders `roots`.
    pub fn find_pack(
        &self,
        id: &str,
        kind: PackKind,
        pack: &str,
        roots: &[std::path::PathBuf],
    ) -> Result<WorldPacks, WorldError> {
        let level = self.idle_level_dir(id)?;
        let staging = self.inner.store.staging()?;
        super::packs::find(&level, kind, pack, roots, &staging)?;
        super::packs::read(&level)
    }

    /// Removes pack `pack` from world `id`'s list of `kind` and deletes the world's copy.
    pub fn remove_pack(
        &self,
        id: &str,
        kind: PackKind,
        pack: &str,
    ) -> Result<WorldPacks, WorldError> {
        let level = self.idle_level_dir(id)?;
        super::packs::remove(&level, kind, pack)?;
        super::packs::read(&level)
    }

    /// Saves the selected folder for a pack in an idle world.
    pub fn select_subpack(
        &self,
        id: &str,
        kind: PackKind,
        selection: &SubpackSelection,
    ) -> Result<WorldPacks, WorldError> {
        let level = self.idle_level_dir(id)?;
        super::packs::select_subpack(&level, kind, selection)?;
        super::packs::read(&level)
    }

    /// Moves pack `pack` to index `to` of world `id`'s list of `kind`.
    pub fn move_pack(
        &self,
        id: &str,
        kind: PackKind,
        pack: &str,
        to: usize,
    ) -> Result<WorldPacks, WorldError> {
        let level = self.idle_level_dir(id)?;
        super::packs::move_to(&level, kind, pack, to)?;
        super::packs::read(&level)
    }

    /// Exports saved world `id` as a `.mcworld` archive at `destination`.
    pub fn export(
        &self,
        id: &str,
        destination: &std::path::Path,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), WorldError> {
        // Holds the world as a server's save does, so its files stay unchanged until this returns.
        let (_exporting, done) = crossbeam_channel::bounded::<()>(0);
        {
            let mut life = lock(&self.inner.life);
            Self::ensure_idle(&life, id)?;
            life.retiring.retain(|retiring| !retiring.done());
            life.retiring.push(Retiring {
                world_id: id.to_owned(),
                done,
            });
        }
        super::export::export(&self.inner.store, id, destination, cancelled)
    }

    /// Records Minecraft consent for both local server backends.
    pub fn accept_eula(&self) -> Result<(), WorldError> {
        self.inner
            .setup
            .as_ref()
            .ok_or(WorldError::BackendUnavailable)?
            .accept_eula()
    }

    /// Applies `update`, re-probing Docker first when asked, and returns the saved preferences.
    pub fn prefs(&self, update: PrefsUpdate) -> Result<Prefs, WorldError> {
        if update.redetect
            && let Some(setup) = &self.inner.setup
        {
            setup.redetect();
        }
        match update.docker_prompt_dismissed {
            Some(dismissed) => self.inner.store.update_prefs(dismissed),
            None => Ok(self.inner.store.prefs()),
        }
    }

    /// Begins starting a world and returns at once; poll [`Self::status`] for readiness.
    /// Reopening the world that is already starting or running does nothing, and an open while
    /// the last world still saves starts its server once that one has exited.
    pub fn open(&self, id: &str, view_distance: Option<u32>) -> Result<(), WorldError> {
        let mut life = lock(&self.inner.life);
        match life.state {
            WorldState::Starting | WorldState::Running => {
                return if life.world.as_ref().is_some_and(|world| world.id == id) {
                    Ok(())
                } else {
                    Err(WorldError::Busy)
                };
            }
            WorldState::Idle | WorldState::Stopping | WorldState::Failed => {}
        }
        let world = self.inner.store.get(id)?;
        let dir = self.inner.store.dir(id)?;
        let runner = match world.backend {
            Backend::LegacyDragonfly => return Err(WorldError::LegacyWorld),
            Backend::Unastar => {
                let setup = self
                    .inner
                    .setup
                    .as_ref()
                    .ok_or(WorldError::BackendUnavailable)?;
                if !setup.eula_accepted() {
                    return Err(WorldError::EulaRequired);
                }
                self.inner.unastar.clone()
            }
            Backend::Bds => {
                let setup = self
                    .inner
                    .setup
                    .as_ref()
                    .ok_or(WorldError::BackendUnavailable)?
                    .status()
                    .0;
                if setup.state == SetupState::Unsupported {
                    return Err(WorldError::BackendUnavailable);
                }
                if !setup.eula_accepted {
                    return Err(WorldError::EulaRequired);
                }
                self.inner.runner.clone()
            }
        };
        let (handle, cancel) = cancel_pair();
        let (start_running, start_done) = crossbeam_channel::bounded::<()>(0);
        life.retiring.retain(|retiring| !retiring.done());
        let after: Vec<Receiver<()>> = life
            .retiring
            .iter()
            .map(|retiring| retiring.done.clone())
            .collect();
        life.generation += 1;
        life.live_applied = None;
        life.op_granted_to = None;
        let generation = life.generation;
        life.world = Some(world.clone());
        life.instance = None;
        life.failure = None;
        life.cancel_start = Some(handle);
        life.start_done = Some(start_done);
        self.set_state(&mut life, WorldState::Starting);
        let spec = StartSpec {
            world,
            dir,
            view_distance,
            options_unapplied: false,
            host_xuid: None,
            local_terrain: self.inner.local_terrain.clone(),
        };
        let started = self.background(move |manager| {
            manager.start(&spec, &cancel, generation, after, runner.as_deref());
            drop(start_running);
        });
        if !started {
            life.failure = Some(WorldError::Cancelled.status_text());
            self.set_state(&mut life, WorldState::Failed);
        }
        Ok(())
    }

    /// Starts `spec`'s server once every server in `after` has finished stopping.
    fn start(
        &self,
        spec: &StartSpec,
        cancel: &Cancel,
        generation: u64,
        after: Vec<Receiver<()>>,
        runner: Option<&dyn Runner>,
    ) {
        for retiring in after {
            let cancelled = crossbeam_channel::select! {
                recv(retiring) -> _ => false,
                recv(cancel.receiver()) -> _ => true,
            };
            if cancelled {
                break;
            }
        }
        let grant = runner.map_or(HostGrant::None, Runner::host_grant);
        // Set before launch, so a new world's creation run counts against the host's wait.
        let host_deadline = Instant::now() + self.inner.host_wait;
        let host_xuid = match grant {
            HostGrant::None => None,
            HostGrant::AtLaunch => self.await_host(host_deadline, cancel, "before launch", None),
            HostGrant::WhenReady => self.known_host(),
        };
        let mut fresh_world = None;
        let mut applied = Default::default();
        let started = if cancel.is_cancelled() {
            Err(WorldError::Cancelled)
        } else {
            self.inner.store.snapshot(&spec.world.id).and_then(
                |(world, pending, options_unapplied)| {
                    applied = pending;
                    let fresh = StartSpec {
                        world,
                        dir: spec.dir.clone(),
                        view_distance: spec.view_distance,
                        options_unapplied,
                        host_xuid: host_xuid.clone(),
                        local_terrain: spec.local_terrain.clone(),
                    };
                    let started = runner
                        .ok_or(WorldError::BackendUnavailable)
                        .and_then(|runner| runner.start(&fresh, cancel));
                    fresh_world = Some(fresh.world);
                    started
                },
            )
        };
        let (started, host_guard) = match started {
            Ok(instance) if grant == HostGrant::WhenReady && !cancel.is_cancelled() => {
                match self.grant_when_ready(instance, host_xuid.as_deref(), host_deadline, cancel) {
                    Ok((instance, host)) => (Ok(instance), Some(host)),
                    Err(error) => (Err(error), None),
                }
            }
            started => (started, None),
        };
        let mut life = lock(&self.inner.life);
        if cancel.is_cancelled() {
            drop(host_guard);
            drop(life);
            if let Ok(instance) = started {
                self.stop_instance(instance.as_ref());
            }
            self.idle_if_current(generation);
            return;
        }
        let instance = match started {
            Ok(instance) => instance,
            Err(error) => {
                tracing::error!("local world {} failed to start: {error}", spec.world.id);
                life.failure = Some(error.status_text());
                self.set_state(&mut life, WorldState::Failed);
                return;
            }
        };
        if let Some(world) = fresh_world {
            life.world = Some(world);
        }
        life.instance = Some(Arc::clone(&instance));
        self.set_state(&mut life, WorldState::Running);
        drop(host_guard);
        drop(life);
        if let Err(error) = self.inner.store.touch(&spec.world.id, &applied) {
            tracing::warn!("record when {} was last played: {error}", spec.world.id);
        }
        let watched = Arc::clone(&instance);
        if !self.background(move |manager| manager.watch(&watched)) {
            tracing::warn!(
                "cannot watch local world {} for an unexpected exit",
                spec.world.id
            );
        }
    }

    /// Fails the running world while retaining its backend cleanup barrier for any later open.
    fn watch(&self, instance: &Arc<dyn Instance>) {
        let _ = instance.exited().recv();
        let life = lock(&self.inner.life);
        let current = life
            .instance
            .as_ref()
            .is_some_and(|running| Arc::ptr_eq(running, instance));
        if current && life.state == WorldState::Running {
            self.fail_exited(life, instance);
        }
    }

    /// Fails the current server after an unexpected exit, keeping cleanup ahead of later opens.
    fn fail_exited(&self, mut life: MutexGuard<'_, Life>, instance: &Arc<dyn Instance>) {
        tracing::error!("the local world server exited unexpectedly");
        let (cleaning, done) = crossbeam_channel::bounded::<()>(0);
        if let Some(world) = &life.world {
            let retiring = Retiring {
                world_id: world.id.clone(),
                done,
            };
            life.retiring.push(retiring);
        }
        life.instance = None;
        life.live_applied = None;
        life.failure = Some("local world server exited unexpectedly".to_owned());
        self.set_state(&mut life, WorldState::Failed);
        drop(life);
        // stop joins the backend's shared cleanup even when its process has already exited.
        self.stop_instance(instance.as_ref());
        drop(cleaning);
    }

    /// Stops the server; true once it exited and completed cleanup in time.
    fn stop_instance(&self, instance: &dyn Instance) -> bool {
        let stopped = instance.stop(self.inner.stop_timeout);
        if let Err(error) = &stopped {
            tracing::warn!("stop local world server: {error}");
        }
        stopped.is_ok()
    }

    /// The live edits the current server generation applied, with its world, for acknowledgement
    /// once that server has saved.
    fn generation_saved(life: &Life) -> Option<(String, OptionChanges)> {
        life.live_applied
            .as_ref()
            .filter(|(applied_generation, _)| *applied_generation == life.generation)
            .zip(life.world.as_ref())
            .map(|((_, applied), world)| (world.id.clone(), applied.clone()))
    }

    /// [`Self::generation_saved`], clearing the lifecycle's record of them.
    fn take_saved(life: &mut Life) -> Option<(String, OptionChanges)> {
        let saved = Self::generation_saved(life);
        life.live_applied = None;
        saved
    }

    /// Stops the server, then drops the pending edits it applied live once its successful exit
    /// shows it saved them; otherwise the next start applies them again.
    fn stop_and_acknowledge(
        &self,
        instance: &dyn Instance,
        saved: Option<(String, OptionChanges)>,
    ) {
        if self.stop_instance(instance)
            && instance.exited_cleanly()
            && let Some((id, applied)) = saved.filter(|(_, applied)| !applied.is_empty())
            && let Err(error) = self.inner.store.acknowledge(&id, &applied)
        {
            tracing::warn!("local world {id}: record its saved settings: {error}");
        }
    }

    /// Leaves the open world, requesting its save and stop immediately.
    pub fn leave(&self) {
        self.close();
    }

    /// Stops the open world (saving it) or clears a failure, normally without waiting.
    /// If a stop worker cannot start, completes cleanup inline before releasing its barrier.
    pub fn close(&self) {
        self.close_locked(lock(&self.inner.life));
    }

    /// [`Self::close`] on the held lifecycle.
    fn close_locked(&self, mut life: MutexGuard<'_, Life>) {
        let state = life.state;
        match state {
            WorldState::Failed => self.idle(&mut life),
            WorldState::Starting => {
                life.cancel_start = None;
                let start_done = life.start_done.take();
                if let Some((world, done)) = life.world.as_ref().zip(start_done) {
                    let retiring = Retiring {
                        world_id: world.id.clone(),
                        done,
                    };
                    life.retiring.push(retiring);
                }
                self.set_state(&mut life, WorldState::Stopping);
            }
            WorldState::Running => {
                let Some(instance) = life.instance.take() else {
                    self.idle(&mut life);
                    return;
                };
                instance.request_stop();
                // Done only after the stop's cleanup, which may remove a container or a world link
                // by name after the process has exited.
                let (stopping_done, done) = crossbeam_channel::bounded::<()>(0);
                if let Some(world) = &life.world {
                    let retiring = Retiring {
                        world_id: world.id.clone(),
                        done,
                    };
                    life.retiring.push(retiring);
                }
                self.set_state(&mut life, WorldState::Stopping);
                let stopping = Arc::clone(&instance);
                let generation = life.generation;
                let saved = Self::take_saved(&mut life);
                let fallback = (stopping_done.clone(), saved.clone());
                let spawned = self.background(move |manager| {
                    manager.stop_and_acknowledge(stopping.as_ref(), saved);
                    drop(stopping_done);
                    manager.idle_if_current(generation);
                });
                if !spawned {
                    drop(life);
                    self.stop_and_acknowledge(instance.as_ref(), fallback.1);
                    drop(fallback.0);
                    self.idle_if_current(generation);
                }
            }
            WorldState::Idle | WorldState::Stopping => {}
        }
    }

    /// Cancels a start in progress and asks the running server to save
    /// and stop without waiting; the exit sweep then waits out its save budget. A lifecycle lock
    /// held by the exiting thread skips the request.
    pub(crate) fn request_exit_stop(&self) {
        let mut life = match self.inner.life.try_lock() {
            Ok(life) => life,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        // A start in progress stops spawning; the sweep ends what it already started.
        life.cancel_start = None;
        let instance = life.instance.clone();
        drop(life);
        if let Some(instance) = instance {
            instance.request_stop();
        }
    }

    /// Closes the open world and waits until its server has exited.
    #[cfg(test)]
    pub(crate) fn shutdown(&self) {
        self.close();
        let running = lock(&self.inner.background);
        drop(
            self.inner
                .background_done
                .wait_while(running, |running| *running > 0)
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }

    /// A receiver that wakes after lifecycle changes and updates to the active world report.
    pub fn subscribe(&self) -> Receiver<()> {
        let (sender, receiver) = crossbeam_channel::bounded(1);
        lock(&self.inner.subscribers).push(sender);
        receiver
    }

    /// Access to the open world's blocks, which never waits on the lifecycle.
    pub fn local_terrain(&self) -> &LocalTerrain {
        &self.inner.local_terrain
    }

    fn set_state(&self, life: &mut Life, state: WorldState) {
        life.state = state;
        self.notify_subscribers();
    }

    /// Wakes report readers, coalescing changes until each reader consumes its notification.
    fn notify_subscribers(&self) {
        lock(&self.inner.subscribers).retain(|subscriber| {
            !matches!(subscriber.try_send(()), Err(TrySendError::Disconnected(())))
        });
    }

    /// Clears the lifecycle, keeping the servers that are still stopping.
    fn idle(&self, life: &mut Life) {
        let mut retiring = std::mem::take(&mut life.retiring);
        retiring.retain(|retiring| !retiring.done());
        *life = Life {
            generation: life.generation,
            retiring,
            ..Life::default()
        };
        self.set_state(life, WorldState::Idle);
    }

    /// Idles the lifecycle unless a later open has taken it over.
    fn idle_if_current(&self, generation: u64) {
        let mut life = lock(&self.inner.life);
        if life.generation == generation {
            self.idle(&mut life);
        }
    }

    /// Runs `task` on its own thread, counted for [`Self::shutdown`]; false when no thread started.
    fn background(&self, task: impl FnOnce(&Self) + Send + 'static) -> bool {
        *lock(&self.inner.background) += 1;
        let manager = self.clone();
        let spawned = thread::Builder::new()
            .name("local-world".to_owned())
            .spawn(move || {
                task(&manager);
                manager.finish_background();
            });
        if let Err(error) = spawned {
            tracing::error!("cannot start a local world thread: {error}");
            self.finish_background();
            return false;
        }
        true
    }

    fn finish_background(&self) {
        let mut running = lock(&self.inner.background);
        *running -= 1;
        if *running == 0 {
            self.inner.background_done.notify_all();
        }
    }
}

#[path = "manager_host.rs"]
mod host;
#[path = "manager_report.rs"]
mod report;

/// The console `command` aimed at the player called `name`.
fn targeting(command: &str, name: &str) -> String {
    let name = serde_json::to_string(name).expect("player name serializes");
    format!("{command} {name}")
}

/// The XUID `host` names, `None` while signed out or loading.
fn host_xuid_of(host: &Host) -> Option<String> {
    match host {
        Host::Xuid(xuid) => Some(xuid.clone()),
        Host::SignedOut | Host::Loading => None,
    }
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;
