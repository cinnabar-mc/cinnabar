use {
    super::*,
    bridge::{Backend, WorldState},
    launcher::local_worlds::{
        model::{Input, Screen},
        world::{NewWorld, World},
    },
};

/// Attaching the launcher loads its catalog and preferences without requesting a world start.
#[test]
fn attaching_never_requests_a_saved_world_start() {
    let mut worlds = LocalWorlds::default();
    let effects = worlds.attachment_effects();
    assert!(!effects.is_empty(), "the menu still requests its data");
    assert!(
        effects
            .iter()
            .all(|effect| matches!(effect, Effect::List | Effect::LoadPrefs)),
        "attachment requested work beyond loading menu data: {effects:?}"
    );
}

#[test]
fn input_without_a_client_still_advances_the_model() {
    let mut worlds = LocalWorlds::default();
    worlds.input(Input::BeginCreate);
    assert_eq!(worlds.menu().screen(), Screen::Create);
    worlds.input(Input::Back);
    worlds.input(Input::Refresh);
    assert!(worlds.menu().busy());
}

/// An import asked for before the world worker is attached is refused, not left on its modal.
#[test]
fn an_import_before_attach_is_refused() {
    let mut worlds = LocalWorlds::default();
    worlds.input(Input::Import);
    assert_eq!(worlds.menu().screen(), Screen::Error);
    assert!(!worlds.menu().busy());
    worlds.input(Input::Back);
    assert_eq!(worlds.menu().screen(), Screen::List);
}

/// A detach while an import is pending ends its modal instead of leaving it up for good.
#[test]
fn a_detach_mid_import_ends_the_import_modal() {
    let dir = tempfile::tempdir().expect("worlds folder");
    let manager =
        launcher_host::local_worlds::open_store(dir.path().join("worlds")).expect("manager");
    let mut worlds = LocalWorlds::default();
    worlds.client =
        Some(WorldsClient::spawn(manager, dir.path().join("no-core-here")).expect("worker"));
    worlds.input(Input::ImportFiles(vec![dir.path().join("Home.mcworld")]));
    assert_eq!(worlds.menu().screen(), Screen::Importing);
    worlds.detach();
    assert_eq!(worlds.menu().screen(), Screen::Error);
    assert!(!worlds.menu().busy());
}

/// A detach during an export, or the save ahead of it, gives the edit form back with its edits.
#[test]
fn a_detach_mid_export_releases_the_edit_form() {
    let dir = tempfile::tempdir().expect("worlds folder");
    let manager =
        launcher_host::local_worlds::open_store(dir.path().join("worlds")).expect("manager");
    let world = manager
        .create(&launcher::local_worlds::world::NewWorld {
            name: "Home".into(),
            ..Default::default()
        })
        .expect("world");
    // A deleted world fails its export before the worker would open a save dialog.
    manager.delete(&world.id).expect("delete");
    for name in ["Home", "Renamed"] {
        let mut worlds = LocalWorlds::default();
        worlds.client = Some(
            WorldsClient::spawn(manager.clone(), dir.path().join("no-core-here")).expect("worker"),
        );
        worlds.apply(Event::Listed(vec![world.clone()]));
        worlds.input(Input::BeginEdit(0));
        worlds.input(Input::SetEditName(name.to_owned()));
        worlds.input(Input::Export);
        assert!(worlds.menu().busy());
        worlds.detach();
        assert_eq!(worlds.menu().screen(), Screen::Error);
        assert!(!worlds.menu().busy());
        worlds.input(Input::Back);
        assert_eq!(worlds.menu().screen(), Screen::Edit);
        assert_eq!(
            worlds.menu().edit_form().map(|edit| edit.name.as_str()),
            Some(name)
        );
    }
}

/// An export asked for without a worker is refused, not left holding the form.
#[test]
fn an_export_without_a_worker_is_refused() {
    let dir = tempfile::tempdir().expect("worlds folder");
    let manager =
        launcher_host::local_worlds::open_store(dir.path().join("worlds")).expect("manager");
    let world = manager
        .create(&launcher::local_worlds::world::NewWorld {
            name: "Home".into(),
            ..Default::default()
        })
        .expect("world");
    let mut worlds = LocalWorlds::default();
    worlds.apply(Event::Listed(vec![world]));
    worlds.input(Input::BeginEdit(0));
    worlds.input(Input::Export);
    assert_eq!(worlds.menu().screen(), Screen::Error);
    assert!(!worlds.menu().busy());
}

/// A world served by the test runner.
fn create_world(manager: &Manager, name: &str) -> World {
    manager
        .create(&NewWorld {
            name: name.into(),
            backend: Some(Backend::Unastar),
            ..Default::default()
        })
        .unwrap()
}

/// A running world whose server cannot finish saving until the test releases it.
fn playing(root: &std::path::Path) -> (LocalWorlds, Manager, World, crossbeam_channel::Sender<()>) {
    let (manager, save) =
        launcher_host::local_worlds::open_saving_store(root.join("worlds")).unwrap();
    let world = create_world(&manager, "Home");
    let mut worlds = LocalWorlds::default();
    worlds.apply(Event::Listed(manager.list().unwrap()));
    worlds.manager = Some(manager.clone());
    worlds.client = Some(WorldsClient::spawn(manager.clone(), root.join("no-core")).unwrap());
    manager.open(&world.id, None).unwrap();
    test_time::eventually("the first server to run", || {
        manager.status().state == WorldState::Running
    });
    (worlds, manager, world, save)
}

/// Play starts a cancellable open before the save finishes.
#[test]
fn leave_refresh_allows_immediate_rejoin() {
    let dir = tempfile::tempdir().unwrap();
    let (mut worlds, manager, world, save) = playing(dir.path());
    let other = create_world(&manager, "Other");
    worlds.apply(Event::Listed(vec![other, world.clone()]));
    worlds.input(Input::Select(0));
    worlds.leave_world();
    worlds.input(Input::Select(1));
    worlds.input(Input::Play);
    assert_eq!(worlds.menu().screen(), Screen::Opening);
    test_time::eventually("the waiting open", || {
        manager.status().state == WorldState::Starting
    });
    drop(save);
    test_time::eventually("the new server to run", || {
        manager.status().state == WorldState::Running
    });
    assert_eq!(manager.status().world_id, Some(world.id));
}

/// The worker must process both Open and Close while List still awaits a save.
#[test]
fn leave_refresh_does_not_block_the_worker() {
    let dir = tempfile::tempdir().unwrap();
    let (worlds, manager, _, save) = playing(dir.path());
    let other = create_world(&manager, "Other");
    let client = worlds.client.as_ref().unwrap();
    client.send(Effect::Leave);
    client.send(Effect::List);
    client.send(Effect::Open(other.id.clone()));
    test_time::eventually("Open to reach the manager during the save", || {
        manager.status().state == WorldState::Starting
    });
    assert_eq!(manager.status().world_id, Some(other.id));
    client.send(Effect::Close);
    test_time::eventually("Close to cancel the waiting open", || {
        manager.status().state == WorldState::Idle
    });
    assert!(
        !client
            .drain()
            .iter()
            .any(|reply| matches!(reply.event, Event::Listed(_)))
    );
    drop(save);
    test_time::eventually("the list after cancellation", || {
        client
            .drain()
            .iter()
            .any(|reply| matches!(reply.event, Event::Listed(_)))
    });
    assert_eq!(manager.status().state, WorldState::Idle);
}

/// The saved size includes files written after the menu became interactive.
#[test]
fn leave_refresh_updates_the_list_after_saving() {
    let dir = tempfile::tempdir().unwrap();
    let (mut worlds, manager, world, save) = playing(dir.path());
    let before = worlds.menu().selected().unwrap().size_bytes;
    worlds.leave_world();
    test_time::eventually("the server to start saving", || {
        manager.status().state == WorldState::Stopping
    });
    assert!(!worlds.menu().busy());
    std::fs::write(
        dir.path().join("worlds").join(&world.id).join("data"),
        [1; 4096],
    )
    .unwrap();
    drop(save);
    test_time::eventually("the saved size", || {
        worlds.pump();
        worlds.menu().selected().unwrap().size_bytes >= before + 4096
    });
    assert_eq!(worlds.menu().worlds(), manager.list().unwrap());
}

/// The save does not hold the create or edit forms, or a later cancel.
#[test]
fn leave_refresh_allows_create_edit_and_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let (mut worlds, manager, _, save) = playing(dir.path());
    worlds.leave_world();
    worlds.input(Input::BeginCreate);
    assert_eq!(worlds.menu().screen(), Screen::Create);
    worlds.input(Input::Back);
    worlds.input(Input::BeginEdit(0));
    assert_eq!(worlds.menu().screen(), Screen::Edit);
    worlds.input(Input::PlayFromEdit);
    assert_eq!(worlds.menu().screen(), Screen::Opening);
    test_time::eventually("the waiting open", || {
        manager.status().state == WorldState::Starting
    });
    worlds.input(Input::Back);
    assert_eq!(worlds.menu().screen(), Screen::List);
    test_time::eventually("the cancelled open", || {
        manager.status().state == WorldState::Idle
    });
    let other = create_world(&manager, "Other");
    drop(save);
    test_time::eventually("the list after cancellation", || {
        worlds.pump();
        worlds.menu().worlds().iter().any(|w| w.id == other.id)
    });
    assert!(worlds.take_ready().is_none());
}
