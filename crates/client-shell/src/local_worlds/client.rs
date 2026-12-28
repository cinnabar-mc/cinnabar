use std::{
    collections::HashSet,
    io,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

use crossbeam_channel::{Receiver, Sender, unbounded};
use launcher::local_worlds::{
    packs::{PackKind, WorldPacks},
    world::{PrefsUpdate, WorldThumbnail},
};
use launcher_host::desktop::picker::{self, Filter};
use launcher_host::local_worlds::{
    CoreLink, CoreRoute, MAX_PACK_ARCHIVE_BYTES, Manager, WORLD_ARCHIVE_EXTENSION, WorldError,
    WorldList,
};

use super::model::{Effect, Event};

/// Spaces preference polls, and bounds a status poll that no world change answers sooner.
const POLL_DELAY: Duration = Duration::from_millis(250);

const WORLD_FILES: Filter = Filter {
    title: "Import world",
    name: "Minecraft worlds",
    extensions: &[WORLD_ARCHIVE_EXTENSION],
    unavailable_hint: "Drop a world file onto the Worlds tab to import it.",
    max_bytes: None,
};

const WORLD_EXPORT_FILES: Filter = Filter {
    title: "Export world",
    name: "Minecraft worlds",
    extensions: &[WORLD_ARCHIVE_EXTENSION],
    unavailable_hint: "Cannot open file save dialog.",
    max_bytes: None,
};

/// The picker for packs of `kind`.
const fn pack_files(kind: PackKind) -> Filter {
    Filter {
        title: match kind {
            PackKind::Resource => "Add resource pack",
            PackKind::Behaviour => "Add behaviour pack",
        },
        name: match kind {
            PackKind::Resource => "Resource packs and add-ons",
            PackKind::Behaviour => "Behaviour packs and add-ons",
        },
        extensions: &resource_pack::PACK_IMPORT_EXTENSIONS,
        unavailable_hint: "Packs can also be copied into the world's folder and added to its pack list file.",
        max_bytes: Some(MAX_PACK_ARCHIVE_BYTES),
    }
}

/// Work kept on the local-world worker, including thumbnail persistence.
enum Request {
    #[cfg(feature = "developer-control")]
    Control(super::control::Request),
    Effect(Effect),
    SaveThumbnail {
        id: String,
        image: Arc<[u8]>,
    },
}

/// A menu answer and newly loaded thumbnails, read together by the world worker.
pub(super) struct Reply {
    pub(super) event: Event,
    pub(super) thumbnails: Vec<(String, WorldThumbnail)>,
}

/// Reads uncached thumbnails on the worker and forgets deleted worlds.
fn read_thumbnails(
    manager: &Manager,
    event: &Event,
    loaded: &mut HashSet<String>,
) -> Vec<(String, WorldThumbnail)> {
    let worlds = match event {
        Event::Listed(worlds) => worlds.as_slice(),
        Event::Created(world) | Event::Updated(world) => std::slice::from_ref(world),
        Event::Applied { applied, .. } => std::slice::from_ref(&applied.world),
        Event::Imported { worlds, .. } => worlds.as_slice(),
        Event::Deleted(id) => {
            loaded.remove(id);
            return Vec::new();
        }
        _ => return Vec::new(),
    };
    worlds
        .iter()
        .filter_map(|world| {
            if loaded.contains(&world.id) {
                return None;
            }
            let image = manager.thumbnail(&world.id)?;
            loaded.insert(world.id.clone());
            Some((
                world.id.clone(),
                WorldThumbnail::new(&world.id, Arc::from(image)),
            ))
        })
        .collect()
}

/// Runs [`Effect`]s against the world manager on a worker thread, in order, and keeps the
/// attached core's route to the open world current.
pub struct WorldsClient {
    effects: Sender<Request>,
    events: Receiver<Reply>,
    /// Set once the client is detached; an open in progress finishes before it is set.
    revoked: Arc<Mutex<bool>>,
    _core: CoreLink,
}

impl WorldsClient {
    /// Starts the worker; it exits when the client is dropped.
    pub fn spawn(manager: Manager, socket_dir: PathBuf) -> io::Result<Self> {
        Self::spawn_polling(manager, socket_dir, POLL_DELAY)
    }

    fn spawn_polling(
        manager: Manager,
        socket_dir: PathBuf,
        poll_delay: Duration,
    ) -> io::Result<Self> {
        let core = CoreLink::spawn(manager.clone(), socket_dir)?;
        let route = core.route();
        let (changes, routed) = (manager.subscribe(), route.changes());
        let revoked = Arc::new(Mutex::new(false));
        let worker_revoked = Arc::clone(&revoked);
        let (effects, effect_rx) = unbounded::<Request>();
        let (event_tx, events) = unbounded::<Reply>();
        thread::Builder::new()
            .name("local-worlds".to_owned())
            .spawn(move || {
                manager.reclaim_abandoned_imports();
                let mut loaded = HashSet::new();
                let mut queued = None;
                let mut pending_list = crossbeam_channel::never();
                while let Some(request) = queued.take().or_else(|| {
                    crossbeam_channel::select! {
                        recv(effect_rx) -> request => request.ok(),
                        recv(pending_list) -> _ => Some(Request::Effect(Effect::List)),
                    }
                }) {
                    let effect = match request {
                        Request::Effect(effect) => effect,
                        #[cfg(feature = "developer-control")]
                        Request::Control(request) => {
                            request.run(&manager, &route, &|| *lock(&worker_revoked), |event| {
                                let thumbnails = read_thumbnails(&manager, &event, &mut loaded);
                                let _ = event_tx.send(Reply { event, thumbnails });
                            });
                            continue;
                        }
                        Request::SaveThumbnail { id, image } => {
                            if let Err(error) = manager.save_thumbnail(&id, &image) {
                                bevy::log::warn!(%error, "could not save the world thumbnail");
                            }
                            continue;
                        }
                    };
                    match effect {
                        // A world change or the core routing it answers at once.
                        Effect::PollStatus => crossbeam_channel::select! {
                            recv(changes) -> _ => {}
                            recv(routed) -> _ => {}
                            recv(effect_rx) -> request => queued = request.ok(),
                            default(poll_delay) => {}
                        },
                        Effect::PollPrefs => crossbeam_channel::select! {
                            recv(effect_rx) -> request => queued = request.ok(),
                            default(poll_delay) => {}
                        },
                        _ => {}
                    }
                    let preferences = matches!(
                        effect,
                        Effect::LoadPrefs | Effect::PollPrefs | Effect::SetPrefs { .. }
                    );
                    let gate = lock(&worker_revoked);
                    if *gate {
                        break;
                    }
                    // Only an open holds the gate, so a revoked client never starts a world
                    // while slow requests (a Docker probe) never delay a detach.
                    let gate = matches!(effect, Effect::Open(_)).then_some(gate);
                    let cancelled = || *lock(&worker_revoked);
                    let event = execute(&manager, &route, effect, &cancelled, &mut pending_list);
                    drop(gate);
                    let event = event.map(|event| match event {
                        Event::Failed(message) if preferences => Event::FailedPrefs(message),
                        event => event,
                    });
                    if let Some(event) = event {
                        let thumbnails = read_thumbnails(&manager, &event, &mut loaded);
                        if event_tx.send(Reply { event, thumbnails }).is_err() {
                            break;
                        }
                    }
                }
            })?;
        Ok(Self {
            effects,
            events,
            revoked,
            _core: core,
        })
    }

    /// Stops the worker from starting anything else, waiting out an open in progress, so a
    /// world closed after this stays closed.
    pub fn revoke(&self) {
        *lock(&self.revoked) = true;
    }

    /// Shares the same ordered queue and detach cancellation as menu requests.
    #[cfg(feature = "developer-control")]
    pub(super) fn control(&self, request: super::control::Request) {
        let _ = self.effects.send(Request::Control(request));
    }

    pub fn send(&self, effect: Effect) {
        let _ = self.effects.send(Request::Effect(effect));
    }

    /// Queues a write without opening files or acquiring the world store's lock.
    pub(super) fn save_thumbnail(&self, id: String, image: Arc<[u8]>) {
        let _ = self.effects.send(Request::SaveThumbnail { id, image });
    }

    pub(super) fn drain(&self) -> Vec<Reply> {
        self.events.try_iter().collect()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn failed(error: WorldError) -> Event {
    Event::Failed(error.public_message())
}

fn prefs_event(manager: &Manager, update: PrefsUpdate) -> Event {
    manager
        .prefs(update)
        .map_or_else(failed, |prefs| Event::Prefs(prefs, manager.bds_status()))
}

/// Runs one effect; reported statuses hold a running world at starting until the core routes it.
/// `cancelled` reports a detach, which an import or export in progress obeys, publishing nothing.
fn execute(
    manager: &Manager,
    route: &CoreRoute,
    effect: Effect,
    cancelled: &(dyn Fn() -> bool + Sync),
    pending_list: &mut Receiver<()>,
) -> Option<Event> {
    Some(match effect {
        Effect::List => {
            // Coalesce refreshes and keep reads ordered with mutations on this worker.
            *pending_list = crossbeam_channel::never();
            match manager.try_list() {
                Ok(WorldList::Ready(worlds)) => Event::Listed(worlds),
                Ok(WorldList::Waiting(done)) => {
                    *pending_list = done;
                    return None;
                }
                Err(error) => {
                    bevy::log::warn!(%error, "could not refresh local worlds");
                    Event::ListFailed(error.public_message())
                }
            }
        }
        Effect::Create(world) => manager.create(&world).map_or_else(failed, Event::Created),
        Effect::Delete(id) => match manager.delete(&id) {
            Ok(()) => Event::Deleted(id),
            Err(error) => failed(error),
        },
        Effect::Update { id, update } => manager
            .update(&id, &update)
            .map_or_else(failed, Event::Updated),
        Effect::Apply {
            id,
            revision,
            update,
        } => match manager.apply(&id, &update) {
            Ok(applied) => Event::Applied { revision, applied },
            Err(error) => Event::ApplyFailed {
                id,
                revision,
                error: error.public_message(),
            },
        },
        Effect::Open(id) => match manager.open(&id, None) {
            Ok(()) => Event::Status(route.status(manager)),
            Err(WorldError::EulaRequired) => Event::EulaRequired(id),
            Err(error) => failed(error),
        },
        Effect::LoadPrefs | Effect::PollPrefs => prefs_event(manager, PrefsUpdate::default()),
        Effect::SetPrefs {
            dismiss_docker_prompt,
            redetect,
        } => prefs_event(
            manager,
            PrefsUpdate {
                docker_prompt_dismissed: dismiss_docker_prompt.then_some(true),
                redetect,
            },
        ),
        Effect::AcceptEula => manager
            .accept_eula()
            .map_or_else(failed, |()| Event::EulaAccepted),
        Effect::Import(Some(files)) => import_files(manager, files, cancelled),
        Effect::Import(None) => match picker::pick(&WORLD_FILES) {
            Ok(file) => import_files(
                manager,
                file.iter()
                    .map(|file| file.as_ref().to_path_buf())
                    .collect(),
                cancelled,
            ),
            Err(error) => Event::Imported {
                worlds: Vec::new(),
                errors: vec![error],
            },
        },
        Effect::Export(id) => match manager.get(&id) {
            Ok(world) => {
                let default_name = sanitize_export_name(&world.name);
                match picker::pick_save(&WORLD_EXPORT_FILES, &default_name) {
                    Ok(Some(path)) => match manager.export(&id, &path, cancelled) {
                        Ok(()) => Event::Exported(Some(path)),
                        Err(error) => {
                            bevy::log::warn!(%error, "could not export a world");
                            Event::Failed(capitalized(error.public_message()))
                        }
                    },
                    // The answer ends the menu's wait.
                    Ok(None) => Event::Exported(None),
                    Err(error) => Event::Failed(error),
                }
            }
            Err(error) => failed(error),
        },
        Effect::LoadPacks(id) => packs_event(id.clone(), manager.packs(&id)),
        // Android's picked file is a private copy removed once this request ends, before the world
        // is created.
        Effect::StagePack(_, form) if cfg!(target_os = "android") => Event::PackStageFailed(
            form,
            "Add packs from Edit world once the world is created.".to_owned(),
        ),
        Effect::StagePack(kind, form) => match picker::pick(&pack_files(kind)) {
            Ok(Some(file)) => match manager.stage_pack(kind, file.as_ref(), cancelled) {
                Ok(staged) => Event::PackStaged(form, Some(staged)),
                Err(error) => {
                    bevy::log::warn!(%error, "could not read a pack for a new world");
                    Event::PackStageFailed(form, capitalized(error.public_message()))
                }
            },
            Ok(None) => Event::PackStaged(form, None),
            Err(message) => Event::PackStageFailed(form, message),
        },
        Effect::AddPack { id, kind } => match picker::pick(&pack_files(kind)) {
            Ok(Some(file)) => {
                let result = manager.add_pack(&id, kind, file.as_ref(), cancelled);
                packs_event(id, result)
            }
            // A cancelled dialog changes nothing; the answer ends the menu's wait.
            Ok(None) => packs_event(id.clone(), manager.packs(&id)),
            Err(message) => Event::PackFailed { id, message },
        },
        Effect::FindPack { id, kind, pack } => {
            let roots = launcher_host::minecraft_import::game_data_roots();
            packs_event(id.clone(), manager.find_pack(&id, kind, &pack, &roots))
        }
        Effect::RemovePack { id, kind, pack } => {
            packs_event(id.clone(), manager.remove_pack(&id, kind, &pack))
        }
        Effect::SelectSubpack {
            id,
            kind,
            selection,
        } => packs_event(id.clone(), manager.select_subpack(&id, kind, &selection)),
        Effect::MovePack { id, kind, pack, to } => {
            packs_event(id.clone(), manager.move_pack(&id, kind, &pack, to))
        }
        Effect::PollStatus => Event::Status(route.status(manager)),
        Effect::Close => {
            manager.close();
            return None;
        }
        Effect::Leave => {
            manager.leave();
            return None;
        }
        Effect::OpenUrl(_) => return None,
    })
}

/// The longest file name common file systems accept, in UTF-8 bytes.
const MAX_FILE_NAME_BYTES: usize = 255;

/// Sanitizes a world name into a valid export filename with .mcworld extension.
fn sanitize_export_name(name: &str) -> String {
    let suffix = format!(".{WORLD_ARCHIVE_EXTENSION}");
    let sanitized: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = sanitized.trim();
    let stem = trimmed.strip_suffix(&suffix).unwrap_or(trimmed);
    let longest = stem.floor_char_boundary(MAX_FILE_NAME_BYTES - suffix.len());
    let stem = match stem[..longest].trim_end() {
        "" => "world",
        stem => stem,
    };
    format!("{stem}{suffix}")
}

/// The menu's answer to a pack request on world `id`.
fn packs_event(id: String, result: Result<WorldPacks, WorldError>) -> Event {
    match result {
        Ok(packs) => Event::Packs { id, packs },
        Err(error) => {
            bevy::log::warn!(%error, "could not change a world's packs");
            Event::PackFailed {
                id,
                message: capitalized(error.public_message()),
            }
        }
    }
}

/// Refusals are written to follow a file name; shown alone they start a sentence.
fn capitalized(mut message: String) -> String {
    if let Some(first) = message.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    message
}

/// Imports each file in turn; a refusal names its file.
fn import_files(
    manager: &Manager,
    files: Vec<PathBuf>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Event {
    let mut worlds = Vec::new();
    let mut errors = Vec::new();
    for file in files {
        match manager.import(&file, cancelled) {
            Ok(world) => worlds.push(world),
            Err(error) => {
                bevy::log::warn!(%error, "could not import a world");
                let name = file
                    .file_name()
                    .unwrap_or(file.as_os_str())
                    .to_string_lossy();
                errors.push(format!("{name}: {}", error.public_message()));
            }
        }
    }
    Event::Imported { worlds, errors }
}

#[cfg(test)]
mod tests {
    use super::{thumbnail_tests::queued_worlds, *};
    use launcher::local_worlds::world::{Generator, NewWorld};

    /// A metadata write failure restores the saved selection without leaving world settings.
    #[test]
    fn a_failed_metadata_save_rolls_back_and_allows_retry() {
        use launcher::local_worlds::{
            in_world::Action,
            model::{Input, Screen, WorldsMenu},
            world::{Difficulty, Generator, NewWorld},
        };
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("worlds");
        let manager = launcher_host::local_worlds::open_store(root.clone()).unwrap();
        let world = manager
            .create(&NewWorld {
                name: "Home".into(),
                generator: Generator::Flat,
                ..Default::default()
            })
            .unwrap();
        // Loading existing BDS metadata needs no installed server or running backend.
        let metadata = root.join(&world.id).join("world.json");
        let mut record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&metadata).unwrap()).unwrap();
        record["backend"] = serde_json::json!(bridge::Backend::Bds);
        std::fs::write(&metadata, serde_json::to_vec(&record).unwrap()).unwrap();
        let world = manager.list().unwrap().pop().unwrap();
        let route = CoreRoute::default();
        let mut menu = WorldsMenu::default();
        menu.apply(Event::Listed(vec![world.clone()]));
        let input = Input::InWorld(world.id.clone(), Action::Difficulty(Difficulty::Hard));
        let effect = menu.update(input.clone()).pop().unwrap();
        std::fs::rename(&root, dir.path().join("saved-worlds")).unwrap();
        std::fs::write(&root, b"blocks the store directory").unwrap();
        let run = |effect| {
            execute(
                &manager,
                &route,
                effect,
                &|| false,
                &mut crossbeam_channel::never(),
            )
            .unwrap()
        };
        let event = run(effect);
        assert!(matches!(&event, Event::ApplyFailed { id, .. } if id == &world.id));
        menu.apply(event);
        assert_eq!(
            menu.screen(),
            Screen::List,
            "the general error screen is not used"
        );
        assert_eq!(menu.worlds()[0].difficulty, world.difficulty);
        assert!(menu.in_world_view(&world.id).unwrap().error.is_some());
        let mut retry = menu.update(input);
        assert_eq!(retry.len(), 1, "the same choice can retry");
        std::fs::remove_file(&root).unwrap();
        std::fs::rename(dir.path().join("saved-worlds"), &root).unwrap();
        menu.apply(run(retry.pop().unwrap()));
        assert_eq!(menu.worlds()[0].difficulty, Difficulty::Hard);
        assert!(menu.in_world_view(&world.id).unwrap().error.is_none());
    }

    #[test]
    fn failures_show_only_public_messages() {
        assert!(
            matches!(failed(WorldError::NotFound), Event::Failed(message) if message == "world not found")
        );
        let private = WorldError::Failed("open /Users/x/secret: denied".to_owned());
        assert!(matches!(failed(private), Event::Failed(message) if !message.contains("secret")));
    }

    /// A detached client's worker never starts a world after the detach closed the old one.
    #[test]
    fn a_revoked_worker_never_opens_a_world() {
        let worlds = tempfile::tempdir().expect("worlds folder");
        let manager =
            launcher_host::local_worlds::open_store(worlds.path().to_path_buf()).expect("manager");
        let world = manager
            .create(&NewWorld {
                name: "w".into(),
                generator: Generator::Flat,
                backend: Some(bridge::Backend::Bds),
                ..NewWorld::default()
            })
            .expect("create");
        let client = WorldsClient::spawn(manager.clone(), worlds.path().join("no-core-here"))
            .expect("spawn worker");
        client.revoke();
        client.send(Effect::Open(world.id));
        test_time::eventually_within(Duration::from_secs(5), "the revoked worker to stop", || {
            matches!(
                client.events.try_recv(),
                Err(crossbeam_channel::TryRecvError::Disconnected)
            )
        });
        assert_eq!(manager.status().state, bridge::WorldState::Idle);
    }

    /// An archive saved before a detach is reported as saved; an export it cuts off has failed.
    #[test]
    fn a_detach_fails_only_an_unfinished_export() {
        use launcher::local_worlds::{
            model::{Input, Screen},
            world::World,
        };
        let dir = tempfile::tempdir().expect("worlds folder");
        let manager =
            launcher_host::local_worlds::open_store(dir.path().join("worlds")).expect("manager");
        let world = manager
            .create(&NewWorld {
                name: "Home".into(),
                ..NewWorld::default()
            })
            .expect("create");
        let renamed = World {
            name: "Renamed".into(),
            ..world.clone()
        };
        let saved = dir.path().join("Home.mcworld");
        for (name, answer, screen, exported) in [
            (
                "Home",
                Event::Exported(Some(saved.clone())),
                Screen::ExportSucceeded,
                Some(saved),
            ),
            // Only the save ahead of the export finished.
            ("Renamed", Event::Updated(renamed), Screen::Error, None),
        ] {
            let (mut worlds, _requests, replies) =
                queued_worlds(manager.clone(), dir.path().join("no-core-here"));
            worlds.menu.apply(Event::Listed(vec![world.clone()]));
            worlds.menu.update(Input::BeginEdit(0));
            worlds.menu.update(Input::SetEditName(name.to_owned()));
            worlds.menu.update(Input::Export);
            assert!(worlds.menu.exporting());
            replies
                .send(Reply {
                    event: answer,
                    thumbnails: Vec::new(),
                })
                .expect("queue the answer");
            worlds.detach();
            assert_eq!(worlds.menu.screen(), screen);
            assert_eq!(worlds.menu.view().exported, exported);
            assert!(!worlds.menu.busy() && !worlds.menu.exporting());
        }
    }

    #[cfg(feature = "developer-control")]
    #[test]
    fn control_open_preserves_a_pending_join_when_it_pumps_running_status() {
        use developer_control::{protocol::LocalWorldAction, server};
        use launcher::local_worlds::{Input, Screen, world::WorldStatus};

        let dir = tempfile::tempdir().unwrap();
        let manager = launcher_host::local_worlds::open_store(dir.path().join("worlds")).unwrap();
        let [first, second] = ["First", "Second"].map(|name| {
            manager
                .create(&NewWorld {
                    name: name.into(),
                    ..NewWorld::default()
                })
                .unwrap()
        });
        let (mut worlds, requests, replies) =
            queued_worlds(manager.clone(), dir.path().join("no-core"));
        worlds
            .menu
            .apply(Event::Listed(vec![first.clone(), second.clone()]));
        worlds.input(Input::Play);
        assert!(
            matches!(requests.try_recv(), Ok(Request::Effect(Effect::Open(id))) if id == first.id)
        );
        replies
            .send(Reply {
                event: Event::Status(WorldStatus {
                    state: bridge::WorldState::Running,
                    world_id: Some(first.id.clone()),
                    ..manager.status()
                }),
                thumbnails: Vec::new(),
            })
            .unwrap();

        let (reply, result) = server::Reply::channel();
        worlds.control(LocalWorldAction::Open { id: second.id }, reply);
        assert!(result.try_recv().unwrap().is_err());
        assert_eq!(worlds.menu().screen(), Screen::List);
        assert!(requests.is_empty());
        assert_eq!(worlds.take_ready(), Some(first.id));
        assert!(worlds.take_ready().is_none());
    }

    /// A world that finished opening just before a detach is closed by it, so it is not joined.
    #[test]
    fn a_detach_never_hands_off_the_world_it_closes() {
        use launcher::local_worlds::{model::Input, world::WorldStatus};
        let dir = tempfile::tempdir().expect("worlds folder");
        let manager =
            launcher_host::local_worlds::open_store(dir.path().join("worlds")).expect("manager");
        let world = manager
            .create(&NewWorld {
                name: "Home".into(),
                ..NewWorld::default()
            })
            .expect("create");
        let (mut worlds, _requests, replies) =
            queued_worlds(manager.clone(), dir.path().join("no-core-here"));
        worlds.menu.apply(Event::Listed(vec![world.clone()]));
        worlds.menu.update(Input::Play);
        let event = Event::Status(WorldStatus {
            state: bridge::WorldState::Running,
            world_id: Some(world.id),
            ..manager.status()
        });
        replies
            .send(Reply {
                event,
                thumbnails: Vec::new(),
            })
            .expect("queue the answer");
        worlds.detach();
        assert_eq!(worlds.take_ready(), None);
    }

    /// A pending poll must not hold a later settings request until its timeout.
    #[test]
    fn pending_polls_wake_for_queued_work() {
        for poll in [Effect::PollStatus, Effect::PollPrefs] {
            let worlds = tempfile::tempdir().expect("worlds folder");
            let manager = launcher_host::local_worlds::open_store(worlds.path().to_path_buf())
                .expect("manager");
            let client = WorldsClient::spawn_polling(
                manager,
                worlds.path().join("no-core-here"),
                Duration::from_secs(3600),
            )
            .expect("spawn worker");
            client.send(poll);
            client.send(Effect::List);
            let mut received = Vec::new();
            test_time::eventually_within(
                Duration::from_secs(5),
                "queued work after a poll",
                || {
                    received.extend(client.drain().into_iter().map(|reply| reply.event));
                    received
                        .iter()
                        .any(|event| matches!(event, Event::Listed(_)))
                },
            );
        }
    }

    /// A status poll answers when the world changes instead of waiting out its delay.
    #[test]
    fn a_status_poll_answers_as_soon_as_the_world_changes() {
        let worlds = tempfile::tempdir().expect("worlds folder");
        let manager =
            launcher_host::local_worlds::open_store(worlds.path().to_path_buf()).expect("manager");
        let world = manager
            .create(&NewWorld {
                name: "w".into(),
                generator: Generator::Flat,
                backend: Some(bridge::Backend::Bds),
                ..NewWorld::default()
            })
            .expect("create");
        let client = WorldsClient::spawn_polling(
            manager.clone(),
            worlds.path().join("no-core-here"),
            Duration::from_secs(3600),
        )
        .expect("spawn worker");
        client.send(Effect::PollStatus);
        manager.open(&world.id, None).expect("open");
        let mut events = Vec::new();
        test_time::eventually_within(Duration::from_secs(5), "a status after the change", || {
            events.extend(client.drain());
            !events.is_empty()
        });
        assert!(matches!(&events[0].event, Event::Status(_)));
    }

    /// Builds a minimal flat-world level.dat for the import worker.
    fn flat_level_dat() -> Vec<u8> {
        let nbt = b"\x0a\0\0\x03\x09\0Generator\x02\0\0\0\0";
        let mut level = 10u32.to_le_bytes().to_vec();
        level.extend(
            u32::try_from(nbt.len())
                .expect("fixture length")
                .to_le_bytes(),
        );
        level.extend(nbt);
        level
    }

    /// Dropped files import in one answer: each accepted world, and each refusal by file name.
    #[test]
    fn the_worker_imports_every_dropped_file() {
        use std::io::Write;
        let worlds = tempfile::tempdir().expect("worlds folder");
        let manager =
            launcher_host::local_worlds::open_store(worlds.path().join("store")).expect("manager");
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("Home/level.dat", zip::write::SimpleFileOptions::default())
            .expect("entry");
        zip.write_all(&flat_level_dat()).expect("body");
        let good = worlds.path().join("Home.mcworld");
        std::fs::write(&good, zip.finish().expect("zip").into_inner()).expect("archive");
        let bad = worlds.path().join("Broken.mcworld");
        std::fs::write(&bad, b"not a zip").expect("archive");
        let client =
            WorldsClient::spawn(manager, worlds.path().join("no-core-here")).expect("spawn worker");
        client.send(Effect::Import(Some(vec![good, bad])));
        let mut events = Vec::new();
        test_time::eventually_within(Duration::from_secs(5), "the import result", || {
            events.extend(client.drain());
            !events.is_empty()
        });
        let Event::Imported { worlds, errors } = &events[0].event else {
            panic!("{:?}", events[0].event);
        };
        assert_eq!(worlds.len(), 1);
        assert_eq!(worlds[0].name, "Home");
        assert_eq!(worlds[0].generator, Generator::Flat);
        assert!(
            errors.len() == 1 && errors[0].starts_with("Broken.mcworld: "),
            "{errors:?}"
        );
    }

    #[test]
    fn the_worker_answers_from_the_manager() {
        let worlds = tempfile::tempdir().expect("worlds folder");
        let manager =
            launcher_host::local_worlds::open_store(worlds.path().to_path_buf()).expect("manager");
        let core = worlds.path().join("no-core-here");
        let client = WorldsClient::spawn(manager, core).expect("spawn worker");
        client.send(Effect::List);
        let mut events = Vec::new();
        test_time::eventually_within(Duration::from_secs(5), "an event from the worker", || {
            events.extend(client.drain());
            !events.is_empty()
        });
        assert!(matches!(&events[0].event, Event::Listed(worlds) if worlds.is_empty()));
    }

    #[test]
    fn export_filename_sanitizes_illegal_characters_and_appends_mcworld() {
        assert_eq!(sanitize_export_name("My World"), "My World.mcworld");
        assert_eq!(sanitize_export_name("Cool/World:1"), "Cool_World_1.mcworld");
        assert_eq!(sanitize_export_name("World.mcworld"), "World.mcworld");
        assert_eq!(sanitize_export_name("   "), "world.mcworld");
        assert_eq!(sanitize_export_name("Test*<>?|"), "Test_____.mcworld");
        // A 64-character name can take 256 bytes, more than file systems accept.
        for name in ["\u{1f30d}".repeat(64), "\u{1f30d}".repeat(62) + ".mcworld"] {
            let file = sanitize_export_name(&name);
            assert_eq!(file, "\u{1f30d}".repeat(61) + ".mcworld");
            assert!(file.len() <= MAX_FILE_NAME_BYTES);
        }
    }
}

#[cfg(test)]
mod thumbnail_tests;
