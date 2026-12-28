use super::*;
use crate::local_worlds::LocalWorlds;
use bridge::{Backend, GameMode};
use launcher::local_worlds::{
    model::{Event, Screen},
    world::{Difficulty, Generator, World},
};
use launcher_host::settings_storage::entries;
use std::{fs, path::PathBuf};

/// Gives each test a private, canonical data directory.
fn fixture() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "cinnabar-storage-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    fs::canonicalize(path).unwrap()
}

#[test]
fn confirmed_screenshot_delete_only_removes_saved_pngs() {
    let root = fixture();
    let mut layout = launcher::test_support::scratch("screenshots");
    layout.user_data_root = root.clone();
    fs::create_dir_all(layout.screenshots_dir()).unwrap();
    fs::create_dir_all(layout.resource_pack_cache_dir()).unwrap();
    let screenshot = layout.screenshots_dir().join("saved.png");
    let other = layout.screenshots_dir().join("notes.txt");
    let pack = layout
        .resource_pack_cache_dir()
        .join("downloaded-pack.mcpack");
    fs::write(&screenshot, b"png").unwrap();
    fs::write(&other, b"notes").unwrap();
    fs::write(&pack, b"pack").unwrap();
    let mut menu = MenuRuntime::new(true, 2, "Steve".into());
    menu.layout = layout;
    refresh(&mut menu);
    menu.activate_storage(StorageAction::RequestScreenshots);
    assert!(
        screenshot.exists(),
        "request must not delete before confirmation"
    );
    menu.activate_storage(StorageAction::ConfirmDelete);
    wait_storage(&mut menu);
    assert!(!screenshot.exists());
    assert!(other.exists());
    assert!(pack.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn deleting_without_selection_preserves_every_cached_pack() {
    let root = fixture();
    let mut menu = MenuRuntime::new(true, 2, "Steve".into());
    menu.layout.user_data_root = root.clone();
    let cache = menu.layout.resource_pack_cache_dir();
    fs::create_dir_all(&cache).unwrap();
    for name in ["a.mcpack", "b.mcpack"] {
        fs::write(cache.join(name), name).unwrap();
    }
    refresh(&mut menu);
    menu.activate_storage(StorageAction::Select(0));
    menu.activate_storage(StorageAction::Select(0));
    menu.activate_storage(StorageAction::RequestDelete);
    assert_ne!(menu.nav.dialog, Some(MenuDialog::StorageDelete));
    menu.activate_storage(StorageAction::ConfirmDelete);
    wait_storage(&mut menu);
    assert_eq!(entries(&cache).unwrap().len(), 2);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn individual_delete_keeps_the_requested_target_after_selection_changes() {
    let root = fixture();
    let mut menu = MenuRuntime::new(true, 2, "Steve".into());
    menu.layout.user_data_root = root.clone();
    let cache = menu.layout.resource_pack_cache_dir();
    fs::create_dir_all(&cache).unwrap();
    for name in ["a.mcpack", "b.mcpack"] {
        fs::write(cache.join(name), name).unwrap();
    }
    refresh(&mut menu);
    let requested = menu.preferences.storage.cached[0].path.clone();
    menu.activate_storage(StorageAction::Select(0));
    menu.activate_storage(StorageAction::RequestDelete);
    menu.activate_storage(StorageAction::Select(0));
    menu.activate_storage(StorageAction::ConfirmDelete);
    wait_storage(&mut menu);
    assert!(!requested.exists());
    assert_eq!(entries(&cache).unwrap().len(), 1);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn pack_delete_and_clear_all_preserve_imports_and_cache_housekeeping() {
    let root = fixture();
    let mut menu = MenuRuntime::new(true, 2, "Steve".into());
    menu.layout.user_data_root = root.clone();
    let cache = menu.layout.resource_pack_cache_dir();
    let imported = menu.layout.global_resource_packs_dir();
    fs::create_dir_all(&cache).unwrap();
    fs::create_dir_all(&imported).unwrap();
    fs::write(imported.join("keep.mcpack"), b"imported").unwrap();
    fs::write(cache.join(".packcache.lock"), b"lease").unwrap();
    for name in ["first.mcpack", "second.mcpack"] {
        fs::write(cache.join(name), name).unwrap();
    }
    refresh(&mut menu);
    let requested = menu.preferences.storage.cached[1].path.clone();
    menu.activate_storage(StorageAction::DeletePack(1));
    let summary = menu.preferences.storage.delete_summary.clone();
    assert!(summary.contains(&menu.preferences.storage.cached[1].name));
    assert!(requested.exists());
    menu.text.storage_query.set_text("different search");
    menu.activate_storage(StorageAction::ConfirmDelete);
    wait_storage(&mut menu);
    assert!(!requested.exists());
    assert_eq!(menu.preferences.storage.cached.len(), 1);
    menu.activate_storage(StorageAction::RequestClear);
    assert!(menu.preferences.storage.delete_summary.contains("All 1"));
    menu.activate_storage(StorageAction::ConfirmDelete);
    wait_storage(&mut menu);
    assert!(menu.preferences.storage.cached.is_empty());
    assert!(cache.join(".packcache.lock").exists());
    assert!(imported.join("keep.mcpack").exists());
    menu.activate_storage(StorageAction::RequestClear);
    assert_ne!(menu.nav.dialog, Some(MenuDialog::StorageDelete));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn connected_session_refuses_pack_deletion() {
    let root = fixture();
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.layout.user_data_root = root.clone();
    let cache = menu.layout.resource_pack_cache_dir();
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("pack.mcpack"), b"pack").unwrap();
    refresh(&mut menu);
    menu.play.session.owns_directory = true;
    menu.activate_storage(StorageAction::DeletePack(0));
    assert_eq!(menu.nav.dialog, Some(MenuDialog::StorageError));
    menu.activate_storage(StorageAction::ConfirmDelete);
    wait_storage(&mut menu);
    assert!(cache.join("pack.mcpack").exists());
    menu.play.session.owns_directory = false;
    menu.activate_storage(StorageAction::DeletePack(0));
    menu.activate(launcher::menu::MenuAction::DismissDialog);
    menu.activate_storage(StorageAction::ConfirmDelete);
    wait_storage(&mut menu);
    assert!(cache.join("pack.mcpack").exists());
    fs::remove_dir_all(root).unwrap();
}

/// Drives the nonblocking inventory publication after a request or confirmed deletion.
fn wait_storage(menu: &mut MenuRuntime) {
    test_time::eventually("storage inventory", || {
        menu.poll_storage();
        !menu.preferences.storage.loading
    });
}

/// Requests a scan and waits for its completed inventory before exercising row actions.
fn refresh(menu: &mut MenuRuntime) {
    menu.refresh_storage();
    wait_storage(menu);
}

#[test]
fn returning_from_world_storage_consumes_the_transition_before_scan_completion() {
    let root = fixture();
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.layout.user_data_root = root.clone();
    Arc::make_mut(&mut menu.preferences.storage).return_from_world = true;
    menu.finish_storage_world(launcher::local_worlds::Screen::List);
    assert!(!menu.preferences.storage.return_from_world);
    assert!(menu.preferences.storage.loading);
    menu.finish_storage_world(launcher::local_worlds::Screen::List);
    wait_storage(&mut menu);
    menu.finish_storage_world(launcher::local_worlds::Screen::List);
    assert!(!menu.preferences.storage.loading);
    fs::remove_dir_all(root).unwrap();
}

/// A catalog entry whose creation date is newer than its last play time.
fn saved_world(id: &str) -> World {
    World {
        id: id.into(),
        name: format!("Save {id}"),
        game_mode: GameMode::Survival,
        generator: Generator::Normal,
        difficulty: Difficulty::Normal,
        backend: Backend::Bds,
        seed: 0,
        options: Default::default(),
        options_unavailable: false,
        created_unix: 172_800,
        last_played_unix: 86_400,
        size_bytes: 0,
    }
}

#[test]
fn storage_world_metadata_follows_catalog_edits_in_inventory_order() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    let mut worlds = LocalWorlds::default();
    let mut catalog: Vec<_> = (0..1000).map(|i| saved_world(&i.to_string())).collect();
    let storage = Arc::make_mut(&mut menu.preferences.storage);
    let selected = catalog.len() - 1;
    storage.selected_world = Some(selected);
    storage.worlds = catalog
        .iter()
        .rev()
        .map(|world| StorageItem {
            path: PathBuf::from("worlds").join(&world.id),
            bytes: 42,
            ..Default::default()
        })
        .collect();
    worlds.apply(Event::Listed(catalog.clone()));
    menu.sync_storage_worlds(&mut worlds);
    let previous = menu.preferences.storage.clone();
    for (item, world) in previous.worlds.iter().zip(catalog.iter().rev()) {
        assert_eq!(item.name, world.name);
        assert_eq!(item.game_type, "Survival");
        assert_eq!(item.date, "1/3/1970");
        assert_eq!(item.last_played, world.created_unix);
        assert_eq!(item.bytes, 42);
    }
    menu.sync_storage_worlds(&mut worlds);
    assert!(Arc::ptr_eq(&previous, &menu.preferences.storage));

    catalog[0].name = "Renamed".into();
    worlds.apply(Event::Listed(catalog.clone()));
    menu.sync_storage_worlds(&mut worlds);
    assert_eq!(menu.preferences.storage.worlds[selected].name, "Renamed");
    catalog[0].game_mode = GameMode::Creative;
    worlds.apply(Event::Listed(catalog.clone()));
    menu.sync_storage_worlds(&mut worlds);
    assert_eq!(
        menu.preferences.storage.worlds[selected].game_type,
        "Creative"
    );
    catalog[0].last_played_unix = 259_200;
    worlds.apply(Event::Listed(catalog));
    menu.sync_storage_worlds(&mut worlds);
    assert_eq!(menu.preferences.storage.worlds[selected].date, "1/4/1970");
    assert_eq!(menu.preferences.storage.selected_world, Some(selected));
}

#[test]
fn conflicting_catalog_duplicates_refresh_all_matches_from_the_first_entry() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    let mut worlds = LocalWorlds::default();
    let first = saved_world("A");
    let mut other = first.clone();
    other.name = "Other".into();
    worlds.apply(Event::Listed(vec![first, other, saved_world("")]));
    let storage = Arc::make_mut(&mut menu.preferences.storage);
    storage.worlds = ["A", "a", "", "missing", "A"]
        .map(|path| StorageItem {
            path: path.into(),
            name: "Save A".into(),
            game_type: "Survival".into(),
            last_played: 172_800,
            date: "From disk".into(),
            ..Default::default()
        })
        .into();
    menu.sync_storage_worlds(&mut worlds);
    let items = &menu.preferences.storage.worlds;
    for i in [0, 4] {
        assert_eq!(items[i].name, "Save A");
        assert_eq!(items[i].date, "1/3/1970");
    }
    for item in &items[1..4] {
        assert_eq!(item.date, "From disk");
    }
}

#[cfg(any(unix, windows))]
#[test]
fn non_utf8_world_directory_does_not_match_a_replacement_character() {
    #[cfg(unix)]
    let invalid = <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(vec![0xff]);
    #[cfg(windows)]
    let invalid = <std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&[0xd800]);
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    let mut worlds = LocalWorlds::default();
    worlds.apply(Event::Listed(vec![saved_world("\u{fffd}")]));
    Arc::make_mut(&mut menu.preferences.storage)
        .worlds
        .push(StorageItem {
            path: invalid.into(),
            ..Default::default()
        });
    let previous = menu.preferences.storage.clone();
    menu.sync_storage_worlds(&mut worlds);
    assert!(Arc::ptr_eq(&previous, &menu.preferences.storage));
}

#[test]
fn pending_world_delete_survives_an_empty_inventory() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    let mut worlds = LocalWorlds::default();
    worlds.apply(Event::Listed(vec![saved_world("A"), saved_world("B")]));
    Arc::make_mut(&mut menu.preferences.storage).world_request = Some("B".into());
    menu.sync_storage_worlds(&mut worlds);
    assert_eq!(worlds.menu().screen(), Screen::ConfirmDelete);
    assert_eq!(worlds.menu().selected().unwrap().id, "B");
    assert!(menu.preferences.storage.world_request.is_none());
}
