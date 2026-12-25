//! Play tab shortcuts leave local-world startup and its return page alone.

use super::*;
use launcher::menu::{MenuAction, MenuScreen};

#[test]
fn tab_shortcuts_during_local_world_startup_preserve_the_worlds_return_page() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Play));
    menu.worlds.local_ui.view.screen = launcher::local_worlds::model::Screen::Opening;
    menu.worlds.local_ui.view.progress = Some(launcher::local_worlds::progress::progress(
        None,
        "Local fixture",
    ));
    assert!(!menu.is_connecting());
    menu.step_play_tab(1);
    assert_eq!(menu.screen(), MenuScreen::Play);
    menu.request_local_world_join("Local fixture".into(), false);
    assert!(menu.take_join_intent().is_some());
    menu.show_world();
    menu.open_pause();
    menu.show_after_disconnect();
    assert_eq!(menu.screen(), MenuScreen::Play);
}

#[test]
fn a_chosen_card_selects_the_world_in_the_module() {
    let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
    let mut worlds = LocalWorlds::default();
    menu.sync_local_worlds(&mut worlds, false);
    assert!(menu.view().local_worlds.is_empty());
    menu.activate(MenuAction::PlayLocalWorld(0));
    assert_eq!(menu.take_local_world_request(), None);
}

/// Keyboard and gamepad focus cannot reach the tab or navigation behind the import modal.
#[test]
fn importing_blocks_focus_behind_its_modal() {
    let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
    menu.activate(MenuAction::Navigate(MenuScreen::Play));
    menu.worlds.local_ui.view.screen = Screen::Importing;
    assert_eq!(menu.focus_actions(), Vec::<MenuAction>::new());
    menu.move_focus(1);
    menu.activate_focused();
    assert_eq!(menu.view().screen, MenuScreen::Play);
    assert!(
        menu.worlds.local_ui.actions.is_empty(),
        "nothing reached the module"
    );
}

/// Back during a saved world's Docker probe must reach the module, or a late verdict joins it.
#[test]
fn back_during_the_docker_probe_reaches_the_module() {
    use launcher::local_worlds::world::{Prefs, UnavailableReason, World, WorldStatus};
    use launcher::local_worlds::{Event, Input, WorldsMenu};

    let mut worlds = WorldsMenu::default();
    worlds.apply(Event::Listed(vec![World {
        id: "saved".into(),
        name: "Saved".into(),
        game_mode: Default::default(),
        generator: Default::default(),
        difficulty: Default::default(),
        backend: bridge::Backend::Bds,
        seed: 1,
        created_unix: 0,
        last_played_unix: 0,
        size_bytes: 0,
        options: Default::default(),
        options_unavailable: false,
    }]));
    worlds.apply(Event::Prefs(
        Prefs::default(),
        WorldStatus {
            state: bridge::WorldState::Idle,
            world_id: None,
            backend: None,
            paused: false,
            pause_supported: true,
            error: None,
            setup: None,
            backend_unavailable_reason: Some(UnavailableReason::DockerMissing),
            max_players: None,
        },
    ));
    assert!(!worlds.update(Input::Play).is_empty());
    let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
    menu.activate(MenuAction::Navigate(MenuScreen::Play));
    menu.worlds.local_ui.view = worlds.view();
    menu.worlds.local_ui.actions.clear();
    menu.go_back();
    assert_eq!(menu.worlds.local_ui.actions, vec![LocalWorldAction::Back]);
}
