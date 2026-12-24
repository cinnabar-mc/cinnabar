//! Return navigation is exercised through the input system and painted controls.

use crate::ui_resources::UiPresentationResource;
use bevy::{
    input::keyboard::Key,
    prelude::*,
    window::{CursorOptions, PrimaryWindow},
};
use client_ui::ui_runtime::{UiRuntime, presentation::UiPresentationRuntime};
use {
    crate::menu::{
        MenuClipboard, MenuRuntime,
        input::{drive_menu_input, mode::MenuInputMode},
    },
    launcher::menu::{MenuAction, MenuScreen, settings_options::SettingId},
};

/// Paints the current screen and lets input consume its enabled controls.
fn draw(app: &mut App) {
    let view = app.world().resource::<MenuRuntime>().view();
    app.world_mut()
        .resource_scope(|world, mut presentation: Mut<UiPresentationResource>| {
            presentation.set_menu_view(Some(view));
            presentation
                .build(
                    world.resource::<client_state::PlayerRuntime>(),
                    &UiRuntime::new(1),
                    0,
                    [1280, 720],
                    ui::DpiScale::new(1.0).unwrap(),
                )
                .unwrap();
        });
    app.update();
}

/// Creates an isolated menu with the installed carrier, or names the missing fixture.
fn fixture(test: &str) -> Option<(App, Entity)> {
    let Some(presentation) = client_ui::test_support::engine_presentation() else {
        eprintln!("skipping {test}: missing installed UI carrier; make assets");
        return None;
    };
    Some(fixture_with(presentation))
}

/// Creates an isolated menu drawn by `presentation`.
fn fixture_with(presentation: UiPresentationRuntime) -> (App, Entity) {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_message::<bevy::input::keyboard::KeyboardInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<Touches>()
        .init_resource::<MenuClipboard>()
        .insert_resource(MenuRuntime::new(true, 2, "BugTest".into()))
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .add_systems(Update, drive_menu_input);
    let window = app
        .world_mut()
        .spawn((
            Window {
                focused: true,
                ..Default::default()
            },
            CursorOptions::default(),
            PrimaryWindow,
        ))
        .id();
    draw(&mut app);
    (app, window)
}

/// Sends a real menu keyboard event without OS input.
fn key(app: &mut App, window: Entity, key_code: KeyCode) {
    app.world_mut()
        .write_message(bevy::input::keyboard::KeyboardInput {
            key_code,
            logical_key: Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified),
            state: bevy::input::ButtonState::Pressed,
            text: None,
            repeat: false,
            window,
        });
    app.update();
    draw(app);
}

#[test]
fn keyboard_back_restores_the_visible_home_control() {
    let Some((mut app, window)) = fixture("keyboard_back_restores_the_visible_home_control") else {
        return;
    };
    for screen in [MenuScreen::Settings, MenuScreen::Play] {
        let action = MenuAction::Navigate(screen);
        {
            let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
            menu.nav.input_mode = MenuInputMode::Keyboard;
            menu.focus_pointer(action);
        }
        key(&mut app, window, KeyCode::Enter);
        assert_eq!(app.world().resource::<MenuRuntime>().screen(), screen);
        key(&mut app, window, KeyCode::Escape);
        let view = app.world().resource::<MenuRuntime>().view();
        assert_eq!(view.screen, MenuScreen::Home);
        assert_eq!(view.focused_action, Some(action));
        assert!(view.navigation_focus_visible);
        assert!(
            app.world()
                .resource::<UiPresentationResource>()
                .visible_menu_actions()
                .any(|visible| Some(visible) == view.focused_action)
        );
    }
}

#[test]
fn gamepad_back_restores_home_without_changing_pointer_outline_admission() {
    let Some((mut app, window)) =
        fixture("gamepad_back_restores_home_without_changing_pointer_outline_admission")
    else {
        return;
    };
    let action = MenuAction::Navigate(MenuScreen::Settings);
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.nav.input_mode = MenuInputMode::Mouse;
        menu.activate(action);
    }
    draw(&mut app);
    key(&mut app, window, KeyCode::Escape);
    assert!(
        !app.world()
            .resource::<MenuRuntime>()
            .view()
            .navigation_focus_visible
    );
    let pad = app.world_mut().spawn(Gamepad::default()).id();
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.nav.input_mode = MenuInputMode::Gamepad;
        menu.focus_pointer(action);
    }
    app.world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .press(GamepadButton::South);
    app.update();
    app.world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .clear();
    draw(&mut app);
    assert_eq!(
        app.world().resource::<MenuRuntime>().screen(),
        MenuScreen::Settings
    );
    app.world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .press(GamepadButton::East);
    app.update();
    app.world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .clear();
    draw(&mut app);
    let view = app.world().resource::<MenuRuntime>().view();
    assert_eq!(view.focused_action, Some(action));
    assert!(view.navigation_focus_visible && view.gamepad_input);
}

#[test]
fn profile_return_preserves_available_focus_and_falls_back_when_removed() {
    for available in [true, false] {
        let mut menu = MenuRuntime::new(true, 2, "BugTest".into());
        menu.account.control_auth = Some(launcher::menu::auth::AuthState::Authenticated);
        menu.catalog.feeds.profile.loaded = true;
        menu.catalog.feeds.profile.avatar_loaded = true;
        menu.catalog.feeds.profile.featured_screenshot_loaded = true;
        menu.activate(MenuAction::Navigate(MenuScreen::Profile));
        menu.nav.input_mode = MenuInputMode::Keyboard;
        let action = MenuAction::Navigate(MenuScreen::DressingRoom);
        menu.focus_pointer(action);
        menu.activate_focused();
        assert_eq!(menu.screen(), MenuScreen::DressingRoom);
        menu.catalog.feeds.profile.loaded = available;
        menu.activate(MenuAction::AddBack);
        assert_eq!(menu.screen(), MenuScreen::Profile);
        assert_eq!(
            menu.view().focused_action,
            Some(if available {
                action
            } else {
                MenuAction::AddBack
            })
        );
    }
}

#[test]
fn first_settings_entry_keeps_its_painted_entry_focus() {
    let Some((mut app, window)) = fixture("first_settings_entry_keeps_its_painted_entry_focus")
    else {
        return;
    };
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.nav.input_mode = MenuInputMode::Keyboard;
        menu.focus_pointer(MenuAction::Navigate(MenuScreen::Settings));
    }
    key(&mut app, window, KeyCode::Enter);
    let view = app.world().resource::<MenuRuntime>().view();
    assert_eq!(view.focused_action, Some(MenuAction::SearchSettings));
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .visible_menu_actions()
            .any(|action| Some(action) == view.focused_action)
    );
}

#[test]
fn changed_account_controls_and_modal_ownership_keep_focus_available() {
    let Some((mut app, window)) =
        fixture("changed_account_controls_and_modal_ownership_keep_focus_available")
    else {
        return;
    };
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.nav.input_mode = MenuInputMode::Keyboard;
        menu.focus_pointer(MenuAction::StartSignIn);
    }
    assert_eq!(
        app.world().resource::<MenuRuntime>().view().focused_action,
        Some(MenuAction::StartSignIn)
    );
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.enter(MenuScreen::Settings);
        menu.account.control_auth = Some(launcher::menu::auth::AuthState::Authenticated);
    }
    draw(&mut app);
    key(&mut app, window, KeyCode::Escape);
    let view = app.world().resource::<MenuRuntime>().view();
    assert_ne!(view.focused_action, Some(MenuAction::StartSignIn));
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .visible_menu_actions()
            .any(|action| Some(action) == view.focused_action)
    );
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        menu.go_back();
        menu.activate(MenuAction::OpenExitDialog);
    }
    draw(&mut app);
    let view = app.world().resource::<MenuRuntime>().view();
    assert_eq!(view.focused_action, Some(MenuAction::ConfirmExit));
}

#[test]
fn home_entry_and_navigation_select_only_painted_enabled_controls() {
    let Some((mut app, _)) =
        fixture("home_entry_and_navigation_select_only_painted_enabled_controls")
    else {
        return;
    };
    assert_eq!(
        app.world().resource::<MenuRuntime>().view().focused_action,
        Some(MenuAction::Navigate(MenuScreen::Play))
    );
    let actions: Vec<_> = app
        .world()
        .resource::<UiPresentationResource>()
        .visible_menu_actions()
        .collect();
    for _ in 0..actions.len() * 2 {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.move_focus(1);
        assert!(actions.contains(&menu.view().focused_action.unwrap()));
    }
}

#[test]
fn keyboard_navigation_reaches_and_saves_the_recent_replay_from_pause() {
    let (mut app, window) = fixture_with(client_ui::test_support::mini_engine_presentation());
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.activate(MenuAction::SettingsOption(
            SettingId::RecordReplays.index() as u16,
            1,
        ));
        menu.set_visible(false);
        menu.open_pause();
    }
    draw(&mut app);
    let save = MenuAction::Replays(launcher::replays::Action::SaveRecent);
    let steps = app
        .world()
        .resource::<UiPresentationResource>()
        .visible_menu_actions()
        .position(|action| action == save)
        .unwrap();
    for _ in 0..steps {
        key(&mut app, window, KeyCode::Tab);
    }
    assert_eq!(
        app.world().resource::<MenuRuntime>().view().focused_action,
        Some(save)
    );
    key(&mut app, window, KeyCode::Enter);
    assert_eq!(
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .take_replay_requests(),
        [launcher::replays::Action::SaveRecent]
    );
}

#[test]
fn newer_keyboard_navigation_survives_the_deferred_return_validation() {
    let Some((mut app, window)) =
        fixture("newer_keyboard_navigation_survives_the_deferred_return_validation")
    else {
        return;
    };
    let home_actions: Vec<_> = app
        .world()
        .resource::<UiPresentationResource>()
        .visible_menu_actions()
        .collect();
    let settings_at = home_actions
        .iter()
        .position(|action| *action == MenuAction::Navigate(MenuScreen::Settings))
        .unwrap();
    let next_control = home_actions[(settings_at + 1) % home_actions.len()];
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .activate(MenuAction::Navigate(MenuScreen::Settings));
    draw(&mut app);
    for key_code in [KeyCode::Escape, KeyCode::Tab] {
        app.world_mut()
            .write_message(bevy::input::keyboard::KeyboardInput {
                key_code,
                logical_key: Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified),
                state: bevy::input::ButtonState::Pressed,
                text: None,
                repeat: false,
                window,
            });
    }
    app.update();
    let selected = app.world().resource::<MenuRuntime>().view().focused_action;
    assert_eq!(selected, Some(next_control));
    draw(&mut app);
    assert_eq!(
        app.world().resource::<MenuRuntime>().view().focused_action,
        selected
    );
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .visible_menu_actions()
            .any(|action| Some(action) == selected)
    );
}

#[test]
fn borrowed_popup_ownership_matches_the_presented_prompt() {
    use launcher::menu::{MenuDialog, auth::AuthState};
    for auth in [
        AuthState::SignedOut,
        AuthState::Checking,
        AuthState::AwaitingCode {
            uri: "https://example.invalid".into(),
            code: "TEST-CODE".into(),
        },
        AuthState::Failed("Try again".into()),
        AuthState::Authenticated,
    ] {
        for requested in [false, true] {
            for context in 0..7 {
                let mut menu = MenuRuntime::new(true, 2, "BugTest".into());
                menu.account.control_auth = Some(auth.clone());
                menu.account.sign_in_requested = requested;
                match context {
                    1 => menu.nav.dialog = Some(MenuDialog::Exit),
                    2 => menu.nav.dialog = Some(MenuDialog::Accounts),
                    3 => menu.play.session.connecting = true,
                    4 => menu.play.disconnect_message = Some("Disconnected".into()),
                    5 => menu.push_join_request(1, "Placeholder".into(), std::time::Duration::ZERO),
                    6 => menu.account.presentation_accounts = true,
                    _ => {}
                }
                assert_eq!(
                    menu.navigation_popup_open(),
                    menu.view().popup_open(),
                    "auth={auth:?}, requested={requested}, context={context}"
                );
                assert_eq!(
                    menu.input_owner(),
                    menu.view().input_owner(),
                    "auth={auth:?}, requested={requested}, context={context}"
                );
            }
        }
    }
}

/// Paints an event with an original badge and keeps its temporary image alive.
fn event_fixture(test: &str) -> Option<(App, Entity, tempfile::TempDir)> {
    let (mut app, window) = fixture(test)?;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("badge.png");
    image::RgbaImage::from_pixel(4, 4, image::Rgba([80, 220, 70, 255]))
        .save(&path)
        .unwrap();
    let badge = path.to_string_lossy().into_owned();
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .catalog
        .feeds
        .home
        .live_event = Some(launcher::menu::LiveEventCard {
        button_text: "Live event".into(),
        badge_path: badge.clone(),
        ..Default::default()
    });
    {
        let mut presentation = app.world_mut().resource_mut::<UiPresentationResource>();
        presentation.sync_menu_artwork(vec![(badge, 512)]);
        presentation.finish_menu_artwork();
    }
    draw(&mut app);
    draw(&mut app);
    assert_eq!(
        app.world()
            .resource::<UiPresentationResource>()
            .visible_menu_actions()
            .filter(|action| *action == MenuAction::OpenLiveEvent)
            .count(),
        2,
        "fixture must paint both event link and loaded badge"
    );
    Some((app, window, directory))
}

#[test]
fn a_loaded_event_badge_does_not_trap_keyboard_navigation() {
    let Some((mut app, window, _badge)) =
        event_fixture("a_loaded_event_badge_does_not_trap_keyboard_navigation")
    else {
        return;
    };
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.nav.input_mode = MenuInputMode::Keyboard;
        menu.focus_pointer(MenuAction::OpenLiveEvent);
    }
    key(&mut app, window, KeyCode::Tab);
    let selected = app.world().resource::<MenuRuntime>().view().focused_action;
    assert_ne!(selected, Some(MenuAction::OpenLiveEvent));
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .visible_menu_actions()
            .any(|action| Some(action) == selected)
    );
}

#[test]
fn a_loaded_event_badge_does_not_trap_gamepad_navigation() {
    let Some((mut app, _, _badge)) =
        event_fixture("a_loaded_event_badge_does_not_trap_gamepad_navigation")
    else {
        return;
    };
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .focus_pointer(MenuAction::OpenLiveEvent);
    let pad = app.world_mut().spawn(Gamepad::default()).id();
    app.world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .press(GamepadButton::DPadDown);
    app.update();
    app.world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .clear();
    draw(&mut app);
    let view = app.world().resource::<MenuRuntime>().view();
    assert_ne!(view.focused_action, Some(MenuAction::OpenLiveEvent));
    assert!(view.navigation_focus_visible && view.gamepad_input);
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .visible_menu_actions()
            .any(|action| Some(action) == view.focused_action)
    );
}

#[test]
fn arrow_down_from_add_server_walks_the_server_list_and_stops_at_its_end() {
    let Some((mut app, window)) =
        fixture("arrow_down_from_add_server_walks_the_server_list_and_stops_at_its_end")
    else {
        return;
    };
    const SAVED: usize = 12;
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        for index in 0..SAVED {
            menu.catalog
                .servers
                .push(launcher::menu::view::SavedServer {
                    name: format!("Server {index}"),
                    address: format!("127.0.0.{index}:19132"),
                    favorite: false,
                    last_joined_unix: 0,
                });
        }
        menu.activate(MenuAction::Navigate(MenuScreen::Servers));
    }
    draw(&mut app);
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.nav.input_mode = MenuInputMode::Keyboard;
        menu.focus_pointer(MenuAction::PlayAddServer);
        assert_eq!(menu.view().focused_action, Some(MenuAction::PlayAddServer));
    }
    let mut rows = Vec::new();
    for _ in 0..SAVED * 2 {
        key(&mut app, window, KeyCode::ArrowDown);
        let focused = app.world().resource::<MenuRuntime>().view().focused_action;
        match focused {
            Some(MenuAction::SelectSaved(index)) => {
                rows.push(index);
                assert!(
                    app.world()
                        .resource::<UiPresentationResource>()
                        .menu_action_bounds(MenuAction::SelectSaved(index))
                        .is_some(),
                    "focused row {index} is scrolled into view"
                );
            }
            Some(MenuAction::ServerList(_)) => {}
            other => panic!("left the list at {other:?}"),
        }
    }
    rows.dedup();
    assert_eq!(rows, (0..SAVED).collect::<Vec<_>>());
    assert_eq!(
        app.world().resource::<MenuRuntime>().view().focused_action,
        Some(MenuAction::SelectSaved(SAVED - 1)),
        "focus stops at the bottom of the list instead of wrapping"
    );
}

#[test]
fn server_focus_moves_through_the_pin_to_play_and_back() {
    let Some((mut app, window)) = fixture("server_focus_moves_through_the_pin_to_play_and_back")
    else {
        return;
    };
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        for index in 0..6 {
            menu.catalog
                .servers
                .push(launcher::menu::view::SavedServer {
                    name: format!("Server {index}"),
                    address: format!("127.0.0.{index}:19132"),
                    favorite: false,
                    last_joined_unix: 0,
                });
        }
        menu.activate(MenuAction::Navigate(MenuScreen::Servers));
        menu.activate(MenuAction::SelectSaved(3));
    }
    draw(&mut app);
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.nav.input_mode = MenuInputMode::Keyboard;
        menu.focus_pointer(MenuAction::SelectSaved(3));
    }
    let focused = |app: &App| app.world().resource::<MenuRuntime>().view().focused_action;
    use KeyCode::{ArrowLeft, ArrowRight, Enter};
    use MenuAction::{PlaySaved, SelectSaved, ToggleFavorite};
    for (input, expected) in [
        (ArrowRight, ToggleFavorite(3)),
        (Enter, ToggleFavorite(3)),
        (ArrowRight, PlaySaved(3)),
        (ArrowRight, PlaySaved(3)),
        (ArrowLeft, ToggleFavorite(3)),
        (ArrowLeft, SelectSaved(3)),
        (ArrowLeft, SelectSaved(3)),
        (ArrowRight, ToggleFavorite(3)),
        (ArrowRight, PlaySaved(3)),
    ] {
        key(&mut app, window, input);
        assert_eq!(focused(&app), Some(expected), "after {input:?}");
    }
    assert!(app.world().resource::<MenuRuntime>().catalog.servers[3].favorite);
}

#[test]
fn left_and_right_cross_the_play_tabs_and_up_from_the_list_reaches_them() {
    let Some((mut app, window)) =
        fixture("left_and_right_cross_the_play_tabs_and_up_from_the_list_reaches_them")
    else {
        return;
    };
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.activate(MenuAction::Navigate(MenuScreen::Servers));
    }
    draw(&mut app);
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.nav.input_mode = MenuInputMode::Keyboard;
        menu.focus_pointer(MenuAction::Navigate(MenuScreen::Servers));
    }
    let focused = |app: &App| app.world().resource::<MenuRuntime>().view().focused_action;
    let tab = |screen| Some(MenuAction::Navigate(screen));
    for (key_code, expected) in [
        (KeyCode::ArrowLeft, MenuScreen::Social),
        (KeyCode::ArrowLeft, MenuScreen::Play),
        (KeyCode::ArrowLeft, MenuScreen::Play),
        (KeyCode::ArrowRight, MenuScreen::Social),
        (KeyCode::ArrowRight, MenuScreen::Servers),
        (KeyCode::ArrowRight, MenuScreen::Servers),
    ] {
        key(&mut app, window, key_code);
        assert_eq!(focused(&app), tab(expected), "after {key_code:?}");
    }
    key(&mut app, window, KeyCode::ArrowLeft);
    key(&mut app, window, KeyCode::Enter);
    assert_eq!(
        app.world().resource::<MenuRuntime>().screen(),
        MenuScreen::Social
    );
    assert_eq!(
        focused(&app),
        tab(MenuScreen::Social),
        "focus stays on the tab bar"
    );
    key(&mut app, window, KeyCode::ArrowRight);
    key(&mut app, window, KeyCode::Enter);
    assert_eq!(
        app.world().resource::<MenuRuntime>().screen(),
        MenuScreen::Servers
    );
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.focus_pointer(MenuAction::PlayAddServer);
    }
    key(&mut app, window, KeyCode::ArrowUp);
    assert_eq!(
        focused(&app),
        tab(MenuScreen::Play),
        "up reaches the tab above the list"
    );
    key(&mut app, window, KeyCode::ArrowUp);
    assert_eq!(
        focused(&app),
        tab(MenuScreen::Home),
        "up from the tabs reaches Back"
    );
    key(&mut app, window, KeyCode::ArrowDown);
    assert_eq!(
        focused(&app),
        tab(MenuScreen::Play),
        "down returns to the tab bar"
    );
}

#[test]
fn down_from_play_reads_each_part_of_the_details() {
    let Some((mut app, window)) = fixture("down_from_play_reads_each_part_of_the_details") else {
        return;
    };
    const ACTIVITIES: usize = 3;
    let address = "featured.test:19132".to_owned();
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.catalog.featured = vec![launcher::menu::MenuServerCard {
            name: "Featured".into(),
            address: address.clone(),
            caption: String::new(),
            image_path: String::new(),
            icon: None,
        }]
        .into();
        menu.catalog.feeds.details.insert(
            address,
            launcher::menu::view::ServerDetails {
                description: "A server.".into(),
                news: "Patch notes.".into(),
                games: (0..ACTIVITIES)
                    .map(|index| launcher::menu::view::MenuGameCard {
                        title: format!("Activity {index}"),
                        description: "Something to do.".into(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            },
        );
        menu.catalog.feeds.selected_featured = Some(0);
        menu.activate(MenuAction::Navigate(MenuScreen::Servers));
    }
    draw(&mut app);
    let play = app
        .world()
        .resource::<UiPresentationResource>()
        .visible_menu_actions()
        .find(|action| matches!(action, MenuAction::PlayFeatured(_)))
        .expect("the details draw a Play button");
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.nav.input_mode = MenuInputMode::Keyboard;
        menu.focus_pointer(play);
    }
    use launcher::menu::view::ServerDetailPart::{Activity, Description, News};
    let parts = std::iter::once(Description)
        .chain((0..ACTIVITIES).map(Activity))
        .chain([News]);
    for part in parts {
        key(&mut app, window, KeyCode::ArrowDown);
        assert_eq!(
            app.world().resource::<MenuRuntime>().view().focused_action,
            Some(MenuAction::ServerDetail(part))
        );
    }
    key(&mut app, window, KeyCode::ArrowUp);
    assert_eq!(
        app.world().resource::<MenuRuntime>().view().focused_action,
        Some(MenuAction::ServerDetail(Activity(ACTIVITIES - 1)))
    );
}

#[test]
fn up_and_down_move_between_worlds_and_right_reaches_edit() {
    let Some((mut app, window)) = fixture("up_and_down_move_between_worlds_and_right_reaches_edit")
    else {
        return;
    };
    use launcher::menu::LocalWorldAction::Edit;
    const WORLDS: usize = 8;
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.set_local_worlds(
            (0..WORLDS)
                .map(|index| launcher::menu::view::LocalWorldCard {
                    name: format!("World {index}"),
                    game_mode: "survival".into(),
                    ..Default::default()
                })
                .collect(),
        );
        menu.activate(MenuAction::Navigate(MenuScreen::Play));
    }
    draw(&mut app);
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.nav.input_mode = MenuInputMode::Keyboard;
        menu.focus_pointer(MenuAction::PlayLocalWorld(0));
    }
    let focused = |app: &App| app.world().resource::<MenuRuntime>().view().focused_action;
    for index in 1..WORLDS {
        key(&mut app, window, KeyCode::ArrowDown);
        assert_eq!(focused(&app), Some(MenuAction::PlayLocalWorld(index)));
    }
    key(&mut app, window, KeyCode::ArrowDown);
    assert_eq!(
        focused(&app),
        Some(MenuAction::PlayLocalWorld(WORLDS - 1)),
        "focus stops at the last world"
    );
    key(&mut app, window, KeyCode::ArrowRight);
    assert_eq!(
        focused(&app),
        Some(MenuAction::LocalWorld(Edit(WORLDS - 1)))
    );
    key(&mut app, window, KeyCode::ArrowLeft);
    assert_eq!(focused(&app), Some(MenuAction::PlayLocalWorld(WORLDS - 1)));
    key(&mut app, window, KeyCode::ArrowRight);
    key(&mut app, window, KeyCode::ArrowUp);
    assert_eq!(
        focused(&app),
        Some(MenuAction::PlayLocalWorld(WORLDS - 2)),
        "up from Edit moves to the world above"
    );
}
