use {
    super::MenuRuntime,
    launcher::menu::{
        MenuAction, MenuScreen,
        server_list::{ServerGroup, ServerRow},
    },
};

#[cfg(feature = "developer-control")]
#[test]
fn explicit_test_auth_applies_only_to_the_pending_join() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    let auth_cache = std::path::PathBuf::from("/test/private-token.json");
    menu.use_auth_cache_for_pending_join(auth_cache.clone());
    assert!(menu.take_join_intent().is_none());
    menu.request_connect("example.invalid:19132".into());
    menu.use_auth_cache_for_pending_join(auth_cache.clone());
    let join = menu.take_join_intent().unwrap();
    assert_eq!(join.auth_cache, Some(auth_cache));
    assert!(menu.launcher_auth_cache().is_none());
    menu.request_connect("127.0.0.1:19132".into());
    assert!(menu.take_join_intent().unwrap().auth_cache.is_none());
}

/// Every join route preserves its provisioning cause in the diagnostic log.
#[test]
fn join_failures_log_their_complete_provisioning_diagnostic() {
    for (launcher, local_world) in [(true, false), (true, true), (false, false)] {
        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = bevy::log::tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(log.as_file().try_clone().unwrap())
            .finish();
        let mut menu = MenuRuntime::new(launcher, 2, "Player".into());
        if local_world {
            menu.request_local_world_join("Fixture world".into(), false);
        } else {
            menu.request_connect("127.0.0.1:19132".into());
        }
        menu.take_join_intent().unwrap();
        menu.begin_join_progress("fixture", local_world);
        let diagnostic = "Could not start fixture: missing core at /test/missing-core";
        bevy::log::tracing::subscriber::with_default(subscriber, || {
            bevy::log::tracing::callsite::rebuild_interest_cache();
            menu.show_join_failure(diagnostic.into());
        });
        let logged = std::fs::read_to_string(log.path()).unwrap();
        assert!(
            logged.contains(diagnostic),
            "complete cause must remain in the log"
        );
        if local_world || !launcher {
            assert_eq!(menu.view().message.as_deref(), Some(diagnostic));
        } else {
            assert!(menu.view().can_reconnect);
        }
    }
}

#[test]
fn reconnect_retries_the_consumed_destination_twice_and_preserves_origin() {
    for (origin, address) in [
        (MenuScreen::Servers, "127.0.0.1:19132"),
        (MenuScreen::Social, "realm_id/42"),
        (MenuScreen::Play, "friend_xuid/42"),
        (MenuScreen::Home, "gathering/42"),
    ] {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.activate(MenuAction::Navigate(origin));
        menu.request_connect(address.into());
        let first = menu.take_join_intent().unwrap();
        for _ in 0..2 {
            menu.show_world();
            assert!(menu.absorb_session_failure("network session failed: closed"));
            assert!(menu.view().can_reconnect);
            assert_eq!(menu.view().focused_action, Some(MenuAction::Reconnect));
            menu.activate_focused();
            let retry = menu
                .take_join_intent()
                .expect("reconnect queues a fresh join");
            assert_eq!(retry.address, first.address);
            assert_eq!(retry.auth_cache, first.auth_cache);
            assert!(!retry.requires_server_trust);
            assert!(!retry.local_world);
            assert!(menu.view().disconnect_message.is_none());
        }
        menu.show_after_disconnect();
        assert_eq!(menu.screen(), origin);
    }
}

#[test]
fn failed_connection_offers_retry_without_entering_a_world() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.request_connect("127.0.0.1:19132".into());
    menu.take_join_intent().unwrap();
    menu.show_join_failure("Could not connect: refused".into());
    assert!(menu.view().disconnect_message.is_some());
    assert!(menu.view().can_reconnect);
}

#[test]
fn local_join_failure_keeps_its_world_error_without_retry() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.request_local_world_join("Local world".into(), false);
    menu.take_join_intent().unwrap();
    menu.begin_join_progress("Local world", true);
    menu.show_join_failure("Could not open local world".into());
    assert_eq!(
        menu.view().message.as_deref(),
        Some("Could not open local world")
    );
    assert!(menu.view().disconnect_message.is_none());
    assert!(!menu.view().can_reconnect);
}

#[test]
fn join_request_popup_keeps_input_priority_over_a_failure() {
    for answer in [Some(true), Some(false), None] {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.request_connect("127.0.0.1:19132".into());
        menu.take_join_intent().unwrap();
        menu.show_world();
        menu.push_join_request(42, "Alex".into(), std::time::Duration::ZERO);
        menu.absorb_session_failure("network session failed: closed");
        assert_eq!(menu.view().join_request_prompt(), Some("Alex"));
        assert_eq!(
            menu.focus_actions(),
            [
                MenuAction::JoinRequest(true),
                MenuAction::JoinRequest(false)
            ]
        );
        for hidden in [MenuAction::Reconnect, MenuAction::DismissDialog] {
            menu.activate(hidden);
            assert!(menu.take_join_intent().is_none());
            assert!(menu.view().disconnect_message.is_some());
            assert_eq!(menu.view().join_request_prompt(), Some("Alex"));
        }
        match answer {
            Some(true) => menu.activate_focused(),
            Some(false) => menu.activate(MenuAction::JoinRequest(false)),
            None => menu.go_back(),
        }
        assert_eq!(menu.take_join_reply(), Some((42, answer.unwrap_or(false))));
        assert!(menu.view().join_request_prompt().is_none());
        assert!(menu.view().disconnect_message.is_some());
        assert!(menu.view().can_reconnect);
        assert_eq!(menu.view().focused_action, Some(MenuAction::Reconnect));
        menu.activate_focused();
        assert_eq!(menu.take_join_intent().unwrap().address, "127.0.0.1:19132");
    }
}

#[test]
fn a_new_join_from_a_failure_still_accepts_loading_cancel() {
    for late_failure in [false, true] {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.request_connect("127.0.0.1:19132".into());
        menu.take_join_intent().unwrap();
        menu.absorb_session_failure("network session failed: closed");
        menu.request_connect("127.0.0.1:19133".into());
        assert!(menu.view().disconnect_message.is_none());
        if late_failure {
            menu.play.disconnect_message =
                Some("network session failed: late account event".into());
        }
        menu.catalog.feeds.join =
            launcher::menu::view::JoinProgress::new(launcher::menu::view::JoinKind::External);
        menu.catalog
            .feeds
            .join
            .observe(Some(launcher::menu::view::JoinStage::Packs {
                done: 0,
                total: 1,
                received_bytes: 1,
                total_bytes: 4,
            }));
        menu.activate(MenuAction::AddBack);
        assert!(
            menu.take_disconnect_request(),
            "loading Cancel must retire the new attempt"
        );
        assert!(menu.view().disconnect_message.is_none());
    }
}

#[test]
fn local_worlds_and_changed_accounts_cannot_retry_a_remote_destination() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.request_connect("127.0.0.1:19132".into());
    menu.take_join_intent().unwrap();
    menu.catalog.feeds.account_active_id = Some("replacement-account".into());
    menu.absorb_session_failure("network session failed: closed");
    assert!(!menu.view().can_reconnect);
    menu.activate(MenuAction::Reconnect);
    assert!(menu.take_join_intent().is_none());

    menu.request_local_world_join("Local world".into(), false);
    menu.take_join_intent().unwrap();
    menu.absorb_session_failure("network session failed: closed");
    assert!(!menu.view().can_reconnect);
    menu.activate(MenuAction::Reconnect);
    assert!(menu.take_join_intent().is_none());
}

#[test]
fn dismiss_and_escape_return_to_the_origin_without_a_stale_retry() {
    for escape in [false, true] {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.activate(MenuAction::Navigate(MenuScreen::Servers));
        menu.request_connect("127.0.0.1:19132".into());
        menu.take_join_intent().unwrap();
        menu.absorb_session_failure("network session failed: closed");
        if escape {
            menu.go_back();
        } else {
            menu.activate(MenuAction::DismissDialog);
        }
        assert!(menu.view().disconnect_message.is_none());
        assert_eq!(menu.screen(), MenuScreen::Servers);
        menu.activate(MenuAction::Reconnect);
        assert!(menu.take_join_intent().is_none());
    }
}

#[test]
fn featured_presence_survives_join_adoption_and_clears_on_transfer() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.catalog.featured = vec![launcher::menu::MenuServerCard {
        name: "Featured".into(),
        address: "example.invalid".into(),
        caption: String::new(),
        image_path: String::new(),
        icon: None,
    }]
    .into();
    menu.activate(MenuAction::PlayCatalog(ServerRow::new(
        ServerGroup::Featured,
        0,
    )));
    let mut intent = menu.take_join_intent().unwrap();
    menu.remember_retry_target(&intent);
    assert!(menu.presence_is_featured());
    intent.address = "other.invalid".into();
    menu.remember_retry_target(&intent);
    assert!(!menu.presence_is_featured());
    intent.local_world = true;
    menu.remember_retry_target(&intent);
    assert!(menu.presence_address().is_none());
}

#[test]
fn remote_failure_projects_an_oreui_reason_and_keeps_navigation_actions() {
    use launcher::menu::{
        disconnect::{DisconnectBody, describe, from_server},
        flow::MenuFlow,
    };
    for gamepad in [false, true] {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.request_connect("example.invalid".into());
        menu.take_join_intent().unwrap();
        menu.show_world();
        let reason = "§cYou are banned.\n§fPlease contact the moderation team.";
        assert!(menu.absorb_session_failure(&from_server(reason)));
        let view = menu.view();
        assert_eq!(view.flow(), MenuFlow::Disconnect);
        assert_eq!(view.json_ui_menu_reference(), None);
        assert_eq!(
            describe(view.disconnect_message.as_deref().unwrap()).body,
            DisconnectBody::Server(reason.into())
        );
        assert_eq!(
            menu.focus_actions(),
            [MenuAction::Reconnect, MenuAction::DismissDialog]
        );
        if gamepad {
            menu.nav.input_mode = super::input::mode::MenuInputMode::Gamepad;
        }
        menu.activate_focused();
        assert_eq!(menu.take_join_intent().unwrap().address, "example.invalid");
        menu.show_join_failure(from_server(reason));
        menu.go_back();
        assert!(menu.view().disconnect_message.is_none());
    }
}

/// A menu whose directory lists one server as a partner and as popular, with reporting allowed.
fn listed_menu() -> MenuRuntime {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.catalog.feeds.directory = std::sync::Arc::new(super::play_reporting::tests::directory());
    std::sync::Arc::make_mut(&mut menu.preferences.settings_options).answer_play_reporting(true);
    menu
}

/// Sponsored play must never become popularity, even after the network moves the player to
/// another of its servers or the player retries; choosing the server another way is organic.
#[test]
fn a_partner_join_stays_placed_across_transfers_and_retries() {
    let mut menu = listed_menu();
    let placed = |menu: &MenuRuntime| menu.played(true).map(|played| played.placed);
    menu.activate(MenuAction::PlayCatalog(ServerRow::new(
        ServerGroup::Partner,
        0,
    )));
    let mut intent = menu.take_join_intent().unwrap();
    assert_eq!(placed(&menu), Some(true));
    assert!(!menu.presence_is_featured());
    intent.address = "lobby.islands.example:19140".into();
    menu.remember_retry_target(&intent);
    assert_eq!(placed(&menu), Some(true), "transfer");
    menu.absorb_session_failure("network session failed: closed");
    menu.activate(MenuAction::Reconnect);
    menu.take_join_intent().unwrap();
    assert_eq!(placed(&menu), Some(true), "retry");
    menu.activate(MenuAction::PlayCatalog(ServerRow::new(
        ServerGroup::Popular,
        0,
    )));
    menu.take_join_intent().unwrap();
    assert_eq!(
        placed(&menu),
        Some(false),
        "the player chose the popular row"
    );
}

/// Turning reporting off, leaving or a local world withholds the destination at once.
#[test]
fn play_is_offered_only_while_allowed_and_in_a_remote_session() {
    let mut menu = listed_menu();
    menu.request_connect("play.example.org".into());
    let connecting = menu.played(false).unwrap();
    assert_eq!(
        (connecting.address, connecting.in_world),
        ("play.example.org", false)
    );
    menu.take_join_intent().unwrap();
    assert!(menu.played(true).unwrap().in_world);
    assert_eq!(menu.played(false), None, "back in the menus");
    std::sync::Arc::make_mut(&mut menu.preferences.settings_options).set(
        launcher::menu::settings_options::COUNT_SERVER_PLAY_OPTION
            .id
            .index(),
        0,
    );
    assert_eq!(menu.played(true), None);
}
