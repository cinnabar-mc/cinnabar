//! Menu flows at the session boundary: death and respawn, local worlds, disconnect wording.
use {
    super::MenuRuntime,
    launcher::menu::{
        MenuAction, MenuScreen,
        server_list::{ServerGroup, ServerRow},
    },
};

#[test]
fn quit_cancel_and_close_dismiss_without_exiting_and_preserve_cancel_navigation() {
    for action in [MenuAction::DismissDialog, MenuAction::CloseExitDialog] {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.activate(MenuAction::OpenExitDialog);
        menu.nav.hovered = Some(action);
        menu.focus_pointer(action);
        let view = menu.view();
        assert_eq!(view.hovered, Some(action));
        assert_eq!(view.focused_action, Some(MenuAction::DismissDialog));
        menu.move_focus(-1);
        assert_eq!(menu.view().focused_action, Some(MenuAction::ConfirmExit));
        menu.activate(action);
        assert!(menu.nav.dialog.is_none());
        assert!(menu.is_visible());
        assert!(!menu.play.intents.exit);

        menu.activate(MenuAction::OpenExitDialog);
        menu.move_focus(1);
        menu.activate_focused();
        assert!(menu.nav.dialog.is_none());
        assert!(!menu.play.intents.exit);
    }
}

#[test]
fn death_controls_wait_before_accepting_input() {
    let mut menu = MenuRuntime::new(false, 2, "Steve".into());
    menu.open_death();
    assert!(!menu.view().death_controls_visible);
    assert_eq!(menu.view().focused_action, None);
    menu.activate(MenuAction::Respawn);
    assert!(!menu.send_respawn_request(|| true));
    menu.activate(MenuAction::OpenDeathQuit);
    assert_eq!(menu.view().dialog, None);
    menu.advance_death_controls(super::death::DEATH_CONTROLS_DELAY_SECONDS / 2.0);
    assert!(!menu.view().death_controls_visible);
    menu.activate(MenuAction::Respawn);
    assert!(!menu.send_respawn_request(|| panic!("controls are still hidden")));
    menu.advance_death_controls(super::death::DEATH_CONTROLS_DELAY_SECONDS / 2.0);
    assert!(menu.view().death_controls_visible);
    assert_eq!(menu.view().focused_action, Some(MenuAction::Respawn));
    menu.activate(MenuAction::Respawn);
    assert!(menu.send_respawn_request(|| true));
    assert!(!menu.view().death_controls_visible);
    menu.activate(MenuAction::OpenDeathQuit);
    assert_eq!(menu.view().dialog, None, "loading owns the route");
}

#[test]
fn death_control_delay_ignores_invalid_time_and_restarts_for_a_later_death() {
    let mut menu = MenuRuntime::new(false, 2, "Steve".into());
    menu.open_death();
    for delta in [f64::NAN, f64::INFINITY, -1.0, 0.0] {
        menu.advance_death_controls(delta);
        assert!(!menu.view().death_controls_visible);
    }
    menu.advance_death_controls(super::death::DEATH_CONTROLS_DELAY_SECONDS);
    assert!(menu.view().death_controls_visible);
    menu.note_player_alive();
    menu.open_death();
    assert!(!menu.view().death_controls_visible);
}

#[test]
fn settings_background_follows_the_world_or_launcher_below() {
    let mut menu = MenuRuntime::new(true, 2, "Tester".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    assert!(
        menu.uses_panorama(),
        "launcher Settings keeps the title background"
    );

    menu.show_world();
    menu.open_pause();
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    assert!(menu.over_world());
    assert!(
        !menu.uses_panorama(),
        "Settings opened from pause retains the live world background"
    );
    let player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let ui = client_ui::ui_runtime::UiRuntime::new(1);
    let presentation = client_ui::test_support::mini_engine_presentation();
    assert!(crate::screen_policy::renders_game(
        &player,
        Some(&ui),
        Some(&menu),
        Some(&presentation)
    ));
    assert!(crate::screen_policy::absorbs_input(
        &player,
        Some(&ui),
        Some(&menu),
        Some(&presentation)
    ));
    assert!(crate::screen_policy::renders_game(
        &player,
        None,
        Some(&menu),
        None
    ));
    menu.go_back();
    assert_eq!(menu.screen(), MenuScreen::Pause);
    assert!(!menu.uses_panorama());

    menu.show_world();
    menu.open_death();
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    assert!(
        !menu.uses_panorama(),
        "Settings above death retains the world"
    );
    menu.show_home();
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    assert!(
        menu.uses_panorama(),
        "returning home restores the title background"
    );
}

#[test]
fn world_entry_loading_hides_partial_terrain_while_the_menu_is_closed() {
    let mut menu = MenuRuntime::new(true, 2, "Tester".into());
    menu.show_world();
    let player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let ui = client_ui::ui_runtime::UiRuntime::new(1);
    let mut presentation = client_ui::test_support::mini_engine_presentation();
    for stage in [
        ui::LoadingStage::Connecting,
        ui::LoadingStage::BuildingTerrain,
    ] {
        presentation.set_loading_stage(Some(stage));
        assert!(
            !crate::screen_policy::renders_game(
                &player,
                Some(&ui),
                Some(&menu),
                Some(&presentation)
            ),
            "{stage:?} must hide unfinished terrain beneath the panorama"
        );
    }
    presentation.set_loading_stage(None);
    assert!(crate::screen_policy::renders_game(
        &player,
        Some(&ui),
        Some(&menu),
        Some(&presentation)
    ));
}

#[test]
fn death_screen_opens_once_per_death_and_requests_respawn() {
    let mut menu = MenuRuntime::new(false, 2, "Steve".to_owned());
    menu.open_death();
    assert!(menu.is_visible());
    assert_eq!(menu.view().screen, MenuScreen::Death);
    menu.advance_death_controls(super::death::DEATH_CONTROLS_DELAY_SECONDS);
    menu.activate(MenuAction::Respawn);
    assert!(menu.is_visible());
    assert!(menu.view().death_loading);
    assert!(menu.send_respawn_request(|| true));
    assert!(
        !menu.send_respawn_request(|| true),
        "the request is consumed once"
    );
    menu.open_death();
    assert!(
        menu.view().death_loading,
        "the same death cannot replace the loading state"
    );
    menu.note_player_alive();
    assert!(!menu.is_visible());
    menu.open_death();
    assert!(menu.is_visible(), "a later death shows it again");
}

#[test]
fn immediate_respawn_sends_once_and_waits_for_authoritative_recovery() {
    let mut menu = MenuRuntime::new(false, 2, "Steve".into());
    menu.open_death_with_rules(true);
    assert!(menu.view().death_loading);
    assert!(menu.send_respawn_request(|| true));
    menu.open_death_with_rules(true);
    assert!(!menu.send_respawn_request(|| true));
    menu.note_player_alive();
    menu.open_death_with_rules(false);
    assert!(!menu.view().death_loading);
    assert!(!menu.send_respawn_request(|| true));
}

#[test]
fn death_replaces_a_world_menu_and_session_end_retires_pending_respawn() {
    let mut menu = MenuRuntime::new(true, 2, "Steve".into());
    menu.show_world();
    menu.open_pause();
    menu.open_death();
    assert_eq!(menu.screen(), MenuScreen::Death);
    menu.advance_death_controls(super::death::DEATH_CONTROLS_DELAY_SECONDS);
    menu.activate(MenuAction::Respawn);
    menu.show_after_disconnect();
    assert!(!menu.send_respawn_request(|| true));
    menu.show_world();
    menu.open_death();
    assert_eq!(menu.screen(), MenuScreen::Death);
    assert!(!menu.view().death_loading);
}

#[test]
fn death_main_menu_requires_confirmation_and_cancel_preserves_death() {
    let mut menu = MenuRuntime::new(false, 2, "Steve".into());
    menu.open_death();
    menu.advance_death_controls(super::death::DEATH_CONTROLS_DELAY_SECONDS);
    menu.activate(MenuAction::OpenDeathQuit);
    assert_eq!(
        menu.view().dialog,
        Some(launcher::menu::MenuDialog::DeathQuit)
    );
    assert!(!menu.take_disconnect_request());
    menu.go_back();
    assert_eq!(menu.view().dialog, None);
    assert_eq!(menu.screen(), MenuScreen::Death);
    assert!(menu.is_visible());
    assert!(!menu.take_disconnect_request());
    menu.activate(MenuAction::ConfirmDeathQuit);
    assert!(!menu.take_disconnect_request());
    menu.activate(MenuAction::OpenDeathQuit);
    menu.activate(MenuAction::ConfirmDeathQuit);
    assert!(menu.take_disconnect_request());
    assert!(!menu.take_disconnect_request());
    assert!(!menu.is_visible());
}

#[test]
fn local_world_choices_reach_the_worlds_module() {
    let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
    menu.activate(MenuAction::PlayLocalWorld(0));
    assert_eq!(
        menu.take_local_world_request(),
        None,
        "no world at that index"
    );
    menu.set_local_worlds(vec![launcher::menu::view::LocalWorldCard::default()]);
    menu.activate(MenuAction::PlayLocalWorld(0));
    assert_eq!(menu.take_local_world_request(), Some(0));
}

// The port box edits its own value and joins the host as `host:port`; a typed port wins.
#[test]
fn server_draft_joins_the_separate_port_box() {
    let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
    menu.activate(MenuAction::PlayAddServer);
    assert_eq!(menu.view().port, "19132");
    assert_eq!(menu.draft_endpoint(), "", "an empty host stays empty");
    menu.activate(MenuAction::AddPort);
    assert_eq!(menu.view().field, Some(launcher::menu::MenuField::Port));
    menu.text.address.set_text("play.example");
    menu.text.port.set_text("19133");
    assert_eq!(menu.draft_endpoint(), "play.example:19133");
    menu.text.address.set_text("play.example:25565");
    assert_eq!(menu.draft_endpoint(), "play.example:25565");
    menu.text.address.set_text("::1");
    assert_eq!(menu.draft_endpoint(), "[::1]:19133");
    menu.text.address.set_text("play.example");
    menu.text.port.clear();
    assert_eq!(menu.draft_endpoint(), "play.example");
}

// A raw NetherNet target has no port: the prefilled port box must not be appended to its ID.
#[test]
fn server_draft_keeps_a_raw_nethernet_target_without_the_port() {
    use bridge::contract::{NETHERNET_SIGNALING_JSONRPC, NETHERNET_TARGET_PREFIX};
    let target = format!("{NETHERNET_TARGET_PREFIX}{NETHERNET_SIGNALING_JSONRPC}/1234567890");
    let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
    menu.activate(MenuAction::PlayAddServer);
    assert_eq!(menu.view().port, launcher::menu::DEFAULT_PORT);
    menu.text.address.set_text(&target);
    assert_eq!(menu.draft_endpoint(), target);
}

#[test]
fn add_server_focus_skips_disabled_actions_and_tracks_the_footer_order() {
    let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
    menu.activate(MenuAction::PlayAddServer);
    assert_eq!(
        menu.focus_actions(),
        vec![
            MenuAction::AddName,
            MenuAction::AddAddress,
            MenuAction::AddPort,
            MenuAction::AddBack,
        ]
    );
    menu.text.name.set_text("My server");
    menu.text.address.set_text("example.test");
    assert_eq!(
        menu.focus_actions(),
        vec![
            MenuAction::AddName,
            MenuAction::AddAddress,
            MenuAction::AddPort,
            MenuAction::AddBack,
            MenuAction::AddSave,
            MenuAction::AddSaveConnect,
        ]
    );
}

#[test]
fn device_code_focus_starts_on_open_link_and_error_focus_starts_on_retry() {
    let mut menu = MenuRuntime::new(true, 2, "Offline Player".into());
    for mode in [
        super::input::mode::MenuInputMode::Keyboard,
        super::input::mode::MenuInputMode::Gamepad,
    ] {
        menu.nav.input_mode = mode;
        for screen in [MenuScreen::Home, MenuScreen::Settings] {
            menu.nav.screen = screen;
            menu.preferences.settings_input.actions = vec![MenuAction::Navigate(MenuScreen::Home)];
            let bounds = ui::UiRect::new(
                ui::UiPoint::new(0.0, 0.0).unwrap(),
                ui::UiPoint::new(100.0, 100.0).unwrap(),
            )
            .unwrap();
            menu.refresh_settings_focus_geometry(
                &[],
                &[launcher::menu::view::SettingsFocusLandmark {
                    id: 0,
                    parent: None,
                    bounds,
                    scroll_axis: None,
                    delegate: None,
                    delegate_landmark: None,
                    remember: false,
                    trap: false,
                    focus_control_disabled: false,
                }],
            );
            for dialog in [None, Some(launcher::menu::MenuDialog::Accounts)] {
                menu.nav.dialog = dialog;
                menu.catalog.feeds.account_adding = dialog.is_some();
                menu.account.sign_in_requested = true;
                menu.account.control_auth = Some(launcher::menu::auth::AuthState::Checking);
                assert_eq!(menu.focus_actions(), vec![MenuAction::CancelSignIn]);
                menu.account.control_auth = Some(launcher::menu::auth::AuthState::AwaitingCode {
                    uri: "https://example.invalid".into(),
                    code: "TEST-CODE".into(),
                });
                assert_eq!(menu.view().focused_action, Some(MenuAction::OpenSignInLink));
                assert!(menu.view().navigation_focus_visible);
                assert_eq!(
                    menu.view().gamepad_input,
                    matches!(mode, super::input::mode::MenuInputMode::Gamepad)
                );
                menu.move_directional_focus(launcher::menu::view::SettingsFocusAxis::Vertical, 1);
                assert_eq!(menu.view().focused_action, Some(MenuAction::CancelSignIn));
                menu.move_directional_focus(launcher::menu::view::SettingsFocusAxis::Vertical, -1);
                menu.account.control_auth = Some(launcher::menu::auth::AuthState::Failed(
                    "Your sign-in code expired. Try again.".into(),
                ));
                assert_eq!(menu.view().focused_action, Some(MenuAction::StartSignIn));
            }
        }
    }
}

#[test]
fn disconnect_controls_keep_focus_over_a_pending_sign_in() {
    let mut menu = MenuRuntime::new(true, 2, "Offline Player".into());
    menu.account.control_auth = Some(launcher::menu::auth::AuthState::AwaitingCode {
        uri: "https://example.invalid".into(),
        code: "TEST-CODE".into(),
    });
    menu.play.disconnect_message = Some("Offline error".into());
    assert!(!menu.focus_actions().contains(&MenuAction::OpenSignInLink));
    assert!(!menu.view().sign_in_prompt_open());
}

#[test]
fn back_cancels_the_device_prompt_before_screen_navigation() {
    let mut menu = MenuRuntime::new(true, 2, "Offline Player".into());
    menu.account.control_auth = Some(launcher::menu::auth::AuthState::AwaitingCode {
        uri: "https://example.invalid".into(),
        code: "TEST-CODE".into(),
    });
    menu.go_back();
    assert_eq!(
        menu.view().auth_state,
        launcher::menu::auth::AuthState::SignedOut
    );
    assert_eq!(menu.screen(), MenuScreen::Home);
    assert!(!menu.account.auth_restart_requested);
}

const KICK: &str =
    "server disconnected: We've detected movement cheats (network read failed: closed)";

#[test]
fn death_respawn_requests_cannot_cross_session_replacement() {
    for transition in 0..3 {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.show_world();
        assert!(menu.open_death_with_rules(true));
        assert!(menu.send_respawn_request(|| true));
        match transition {
            0 => {
                assert!(menu.absorb_session_failure("network session failed: closed"));
            }
            1 => menu.show_connecting(),
            _ => menu.show_transfer("example.invalid"),
        }
        menu.advance_death_controls(10.0);
        assert!(!menu.send_respawn_request(|| panic!("stale session request")));
        assert!(!menu.death.death_shown);
        assert!(!menu.death.death_loading);
    }
}

#[test]
fn launcher_shows_the_server_reason_on_the_disconnect_screen() {
    use launcher::menu::disconnect::{DisconnectBody, describe};
    let mut menu = MenuRuntime::new(true, 2, "Player".to_owned());
    assert!(menu.absorb_session_failure(KICK));
    let error = menu.view().disconnect_message.unwrap();
    assert_eq!(
        describe(&error).body,
        DisconnectBody::Server("We've detected movement cheats".to_owned())
    );
}

#[test]
fn launcher_words_a_transport_failure_as_vanilla_does() {
    use launcher::menu::disconnect::{DisconnectBody, describe};
    let mut menu = MenuRuntime::new(true, 2, "Player".to_owned());
    assert!(menu.absorb_session_failure("network session failed: closed"));
    let error = menu.view().disconnect_message.unwrap();
    assert_eq!(
        describe(&error).body,
        DisconnectBody::Key("disconnect.closed")
    );
}

// Saving, editing, cancelling or deleting a server keeps the Servers tab, as vanilla pops the form.
#[test]
fn adding_a_server_selects_it_over_the_previous_selection() {
    let root = client_ui::test_support::pack_harness::scratch_dir("server-select");
    use launcher::install_layout::{InstallEnvironment, Platform};
    let layout = launcher::install_layout::InstallLayout::resolve(
        Platform::Linux,
        &InstallEnvironment {
            executable: root.join("target/debug/cinnabar"),
            user_root: None,
            home: Some(root.join("home")),
            local_app_data: None,
            xdg_config_home: None,
            xdg_data_home: None,
            xdg_runtime_dir: None,
        },
    )
    .unwrap();
    let mut menu = MenuRuntime::new_with_layout(
        true,
        Some(2),
        "Steve".to_owned(),
        layout,
        crate::player_skin::LocalPlayerSkin::generated_default("Steve"),
    );
    menu.activate(MenuAction::Navigate(MenuScreen::Servers));
    for (name, address) in [("First", "127.0.0.1"), ("Second", "127.0.0.2")] {
        menu.activate(MenuAction::PlayAddServer);
        menu.text.name.set_text(name);
        menu.text.address.set_text(address);
        menu.activate(MenuAction::AddSave);
    }
    let saved = |index| ServerRow::new(ServerGroup::Saved, index);
    menu.catalog.feeds.select(saved(0));
    menu.activate(MenuAction::PlayAddServer);
    menu.text.name.set_text("Third");
    menu.text.address.set_text("127.0.0.3");
    menu.activate(MenuAction::AddSave);
    assert_eq!(menu.catalog.servers[2].name, "Third");
    assert_eq!(menu.view().feeds.selected_server, Some(saved(2)));
    menu.catalog.saves.flush();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn server_form_returns_to_the_servers_tab() {
    let root = client_ui::test_support::pack_harness::scratch_dir("server-tab");
    use launcher::install_layout::{InstallEnvironment, Platform};
    let layout = launcher::install_layout::InstallLayout::resolve(
        Platform::Linux,
        &InstallEnvironment {
            executable: root.join("target/debug/cinnabar"),
            user_root: None,
            home: Some(root.join("home")),
            local_app_data: None,
            xdg_config_home: None,
            xdg_data_home: None,
            xdg_runtime_dir: None,
        },
    )
    .unwrap();
    let mut menu = MenuRuntime::new_with_layout(
        true,
        Some(2),
        "Steve".to_owned(),
        layout,
        crate::player_skin::LocalPlayerSkin::generated_default("Steve"),
    );
    menu.activate(MenuAction::Navigate(MenuScreen::Servers));
    menu.activate(MenuAction::PlayAddServer);
    menu.text.name.set_text("Local");
    menu.text.address.set_text("127.0.0.1");
    menu.activate(MenuAction::AddSave);
    assert_eq!(menu.screen(), MenuScreen::Servers, "add returns to Servers");
    assert_eq!(menu.catalog.servers.len(), 1);
    assert_eq!(menu.catalog.servers[0].name, "Local");

    menu.activate(MenuAction::EditSaved(0));
    menu.text.name.set_text("Renamed");
    menu.activate(MenuAction::AddSave);
    assert_eq!(
        menu.screen(),
        MenuScreen::Servers,
        "edit returns to Servers"
    );
    assert_eq!(menu.catalog.servers[0].name, "Renamed");

    menu.activate(MenuAction::PlayAddServer);
    menu.activate(MenuAction::AddBack);
    assert_eq!(
        menu.screen(),
        MenuScreen::Servers,
        "cancel returns to Servers"
    );

    menu.activate(MenuAction::RemoveSavedDialog(0));
    menu.activate(MenuAction::ConfirmRemoveSaved(0));
    assert_eq!(
        menu.screen(),
        MenuScreen::Servers,
        "delete stays on Servers"
    );
    assert!(menu.catalog.servers.is_empty());
    menu.catalog.saves.flush();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn home_realms_route_remains_reachable_from_keyboard_focus() {
    let realms = MenuAction::Navigate(MenuScreen::Social);
    let servers = MenuAction::Navigate(MenuScreen::Servers);
    for directional in [false, true] {
        let mut menu = MenuRuntime::new(true, 2, "Tester".into());
        menu.focus_pointer(realms);
        assert_eq!(menu.view().focused_action, Some(realms));
        if directional {
            menu.move_directional_focus(launcher::menu::view::SettingsFocusAxis::Horizontal, 1);
        } else {
            menu.move_focus(1);
        }
        assert_eq!(menu.view().focused_action, Some(servers));
        menu.focus_pointer(realms);
        menu.activate_focused();
        assert_eq!(menu.screen(), MenuScreen::Social);
    }
}

#[test]
fn death_cancels_a_pending_settings_key_capture() {
    let mut menu = MenuRuntime::new(true, 2, "Steve".into());
    menu.show_world();
    menu.open_pause();
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    menu.preferences.settings.key_remap = Some(0);
    menu.open_death();
    assert_eq!(menu.screen(), MenuScreen::Death);
    assert!(
        menu.preferences.settings.key_remap.is_none(),
        "death input cannot change a hidden binding"
    );
}

#[test]
fn death_retries_respawn_after_outbound_backpressure() {
    let mut menu = MenuRuntime::new(false, 2, "Steve".into());
    menu.open_death();
    menu.advance_death_controls(super::death::DEATH_CONTROLS_DELAY_SECONDS);
    menu.activate(MenuAction::Respawn);
    assert!(!menu.send_respawn_request(|| false));
    assert!(menu.view().death_loading);
    assert!(
        menu.send_respawn_request(|| true),
        "a full queue must retain the request"
    );
    assert!(!menu.send_respawn_request(|| panic!("already enqueued")));
}

#[test]
fn death_snapshots_immediate_respawn_when_opened() {
    let mut menu = MenuRuntime::new(false, 2, "Steve".into());
    menu.open_death_with_rules(false);
    menu.open_death_with_rules(true);
    assert!(
        !menu.view().death_loading,
        "rule changes apply to the next death"
    );
    assert!(!menu.send_respawn_request(|| panic!("no immediate request")));
    menu.note_player_alive();
    menu.open_death_with_rules(true);
    assert!(menu.view().death_loading);
    assert!(menu.send_respawn_request(|| true));
}

#[test]
fn death_respawn_retries_while_waiting_and_stops_on_recovery() {
    let mut menu = MenuRuntime::new(false, 2, "Steve".into());
    menu.open_death_with_rules(true);
    assert!(menu.send_respawn_request(|| true));
    menu.advance_death_controls(0.5);
    assert!(!menu.send_respawn_request(|| panic!("progress wait is not a retry")));
    menu.advance_death_controls(0.999);
    assert!(!menu.send_respawn_request(|| panic!("retry interval has not elapsed")));
    menu.advance_death_controls(0.001);
    assert!(menu.send_respawn_request(|| true));
    menu.advance_death_controls(1.0);
    assert!(!menu.send_respawn_request(|| false));
    assert!(menu.send_respawn_request(|| true));
    menu.note_player_alive();
    menu.advance_death_controls(10.0);
    assert!(!menu.send_respawn_request(|| panic!("recovery cancels retries")));
}

#[test]
fn death_game_menu_returns_to_the_same_ready_death() {
    let mut menu = MenuRuntime::new(false, 2, "Steve".into());
    menu.open_death();
    menu.activate(MenuAction::OpenDeathGameMenu);
    assert_eq!(menu.screen(), MenuScreen::Death);
    menu.advance_death_controls(super::death::DEATH_CONTROLS_DELAY_SECONDS);
    menu.activate(MenuAction::OpenDeathGameMenu);
    assert_eq!(menu.screen(), MenuScreen::Pause);
    assert!(menu.over_world());
    assert!(!menu.take_disconnect_request());
    menu.activate(MenuAction::PauseResume);
    assert_eq!(menu.screen(), MenuScreen::Death);
    assert!(menu.view().death_controls_visible);
    assert!(!menu.view().death_loading);
    assert_eq!(menu.view().death_presentation.return_seconds, Some(0.0));
}

#[test]
fn death_hardcore_exit_retains_progress_and_never_queues_respawn() {
    let mut menu = MenuRuntime::new(false, 2, "Steve".into());
    menu.open_death();
    menu.death.death_presentation.hardcore = true;
    menu.activate(MenuAction::DeathExitWorld);
    assert!(!menu.take_disconnect_request());
    menu.advance_death_controls(super::death::DEATH_CONTROLS_DELAY_SECONDS);
    assert_eq!(menu.view().focused_action, Some(MenuAction::DeathExitWorld));
    menu.activate(MenuAction::DeathExitWorld);
    assert!(menu.view().death_loading);
    assert!(menu.view().death_presentation.exiting_world);
    assert!(menu.is_visible());
    assert!(menu.take_disconnect_request());
    menu.advance_death_controls(10.0);
    assert!(!menu.send_respawn_request(|| panic!("exit is not a respawn")));
    menu.show_after_disconnect();
    assert!(!menu.view().death_presentation.active);
}

#[test]
fn pointer_opened_dialogs_accept_keyboard_confirmation_and_navigation() {
    for remove_saved in [false, true] {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.catalog
            .servers
            .push(launcher::menu::view::SavedServer {
                name: "Local".to_owned(),
                address: "127.0.0.1:19132".to_owned(),
                favorite: false,
                last_joined_unix: 0,
            });
        menu.nav.focused = 6;
        let (open, confirm) = if remove_saved {
            (
                MenuAction::RemoveSavedDialog(0),
                MenuAction::ConfirmRemoveSaved(0),
            )
        } else {
            (MenuAction::OpenExitDialog, MenuAction::ConfirmExit)
        };
        menu.activate(open);
        assert_eq!(menu.view().focused_action, Some(confirm));
        menu.move_focus(1);
        assert_eq!(menu.view().focused_action, Some(MenuAction::DismissDialog));
        menu.move_focus(-1);
        menu.activate_focused();
        assert!(menu.nav.dialog.is_none());
        if remove_saved {
            assert!(menu.catalog.servers.is_empty());
        } else {
            assert!(menu.play.intents.exit);
        }
    }
}
