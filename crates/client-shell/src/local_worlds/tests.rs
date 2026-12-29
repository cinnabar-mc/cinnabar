use {
    super::*,
    bridge::{Backend, WorldState},
    launcher::local_worlds::{
        model::{Input, Screen},
        world::{NewWorld, World},
    },
};

/// A catalog entry with a distinct label, date and size.
fn saved_world(index: u32) -> launcher::local_worlds::world::World {
    launcher::local_worlds::world::World {
        id: index.to_string(),
        name: format!("World {index}"),
        game_mode: bridge::GameMode::Survival,
        generator: Default::default(),
        difficulty: Default::default(),
        backend: bridge::Backend::Bds,
        seed: 0,
        options: Default::default(),
        options_unavailable: false,
        created_unix: 1,
        last_played_unix: i64::from(index) * 86_400,
        size_bytes: u64::from(index) * 1024,
    }
}

#[test]
fn play_cards_skip_repeat_work_and_follow_catalog_order_and_resets() {
    let mut worlds = LocalWorlds::default();
    let mut cards = MenuList::default();
    let mut catalog: Vec<_> = (0..128).map(saved_world).collect();
    worlds.apply(Event::Listed(catalog.clone()));
    worlds.sync_cards(&mut cards);
    let original = cards.clone();
    for _ in 0..32 {
        assert!(!worlds.sync_cards(&mut cards), "rebuilt unchanged cards");
    }
    worlds.apply(Event::Listed(catalog.clone()));
    worlds.sync_cards(&mut cards);
    assert!(original.shares_storage(&cards));
    for _ in 0..8 {
        catalog.rotate_left(1);
        worlds.apply(Event::Listed(catalog.clone()));
        worlds.sync_cards(&mut cards);
        let expected: Vec<_> = catalog.iter().map(world_card).collect();
        assert_eq!(cards.as_slice(), expected);
    }
    assert_eq!(original[0], world_card(&saved_world(0)));
    cards = MenuList::default();
    worlds.sync_cards(&mut cards);
    assert_eq!(cards[0], world_card(&catalog[0]));
    worlds.attachment_effects();
    worlds.sync_cards(&mut cards);
    assert!(cards.is_empty());
}

#[test]
fn play_cards_follow_thumbnail_replacement_and_optimistic_settings() {
    use launcher::local_worlds::in_world::Action;

    let mut worlds = LocalWorlds::default();
    let world = saved_world(1);
    let id = world.id.clone();
    worlds.apply(Event::Listed(vec![world]));
    let mut cards = MenuList::default();
    worlds.save_thumbnail(&id, vec![1]);
    worlds.sync_cards(&mut cards);
    let first = cards.clone();
    worlds.save_thumbnail(&id, vec![1]);
    worlds.sync_cards(&mut cards);
    assert_ne!(first[0].thumbnail, cards[0].thumbnail);
    assert_eq!(cards[0].thumbnail, worlds.thumbnail(&id));
    worlds.input(Input::InWorld(
        id.clone(),
        Action::GameMode(bridge::GameMode::Creative),
    ));
    worlds.sync_cards(&mut cards);
    assert_ne!(cards[0].game_mode, first[0].game_mode);
    worlds.apply(Event::ApplyFailed {
        id,
        revision: 1,
        error: "Save failed".into(),
    });
    worlds.sync_cards(&mut cards);
    assert_eq!(cards[0].game_mode, first[0].game_mode);
}

#[test]
fn unchanged_play_cards_still_forward_the_selected_world() {
    use crate::menu::MenuRuntime;
    use launcher::menu::MenuAction;

    let mut worlds = LocalWorlds::default();
    worlds.apply(Event::Listed(vec![saved_world(0), saved_world(1)]));
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.sync_local_worlds(&mut worlds, false);
    let retained = menu.view().local_worlds;
    menu.activate(MenuAction::PlayLocalWorld(1));
    menu.sync_local_worlds(&mut worlds, false);
    assert_eq!(worlds.menu().selected().unwrap().name, retained[1].name);
    assert_eq!(worlds.menu().screen(), Screen::Opening);
    assert!(retained.shares_storage(&menu.view().local_worlds));
}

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

/// The notice waits for a running world whose chat the host can see, then appears once.
#[test]
fn a_server_upgrade_is_announced_once_when_no_menu_covers_chat() {
    const NOTICE: &str = "Unastar updated to 1.26.70.4";
    let dir = tempfile::tempdir().unwrap();
    let manager =
        launcher_host::local_worlds::open_updated_store(dir.path().join("worlds"), NOTICE).unwrap();
    let world = create_world(&manager, "Home");
    let mut worlds = LocalWorlds::default();
    worlds.manager = Some(manager.clone());
    let mut menu = MenuRuntime::new(false, 2, "Player".into());
    let mut runtime = UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1));
    let mut announce = |menu: &MenuRuntime| {
        worlds.announce_update(menu, &mut &mut runtime, 1);
        let chat = runtime.chat().messages();
        chat.iter()
            .map(|line| line.message.to_string())
            .collect::<Vec<_>>()
    };
    assert!(announce(&menu).is_empty(), "no world runs");
    manager.open(&world.id, None).unwrap();
    test_time::eventually("the upgraded server to run", || {
        manager.status().state == WorldState::Running
    });
    menu.set_visible(true);
    assert!(announce(&menu).is_empty(), "a menu covers chat");
    menu.set_visible(false);
    for _ in 0..2 {
        assert_eq!(announce(&menu), [NOTICE]);
    }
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
