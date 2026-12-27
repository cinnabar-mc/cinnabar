use {
    super::*,
    launcher::local_worlds::model::{Input, Screen},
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
