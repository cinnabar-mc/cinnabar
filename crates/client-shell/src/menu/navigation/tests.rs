use {
    super::super::MenuRuntime,
    launcher::menu::auth::AuthState,
    launcher::menu::view::MenuRealmCard,
    launcher::menu::{MenuAction, MenuField, MenuFriendCard, MenuScreen},
    launcher_host::account_control::{AccountControl, AccountEvent},
};

#[test]
fn chat_settings_back_returns_to_the_world_without_pause() {
    use launcher::menu::settings_sections::SettingSection;

    let mut menu = MenuRuntime::new(false, 2, "Player".into());
    menu.open_chat_settings();
    assert!(menu.is_visible());
    assert_eq!(menu.screen(), MenuScreen::Settings);
    assert_eq!(menu.settings_section(), Some(SettingSection::Chat));
    assert!(menu.over_world());
    assert!(!menu.uses_panorama());
    menu.activate(MenuAction::SearchSettings);
    menu.edit_text("chat");
    menu.activate(MenuAction::AddBack);
    assert!(!menu.is_visible());

    menu.open_pause();
    menu.activate(MenuAction::PauseSettings);
    assert!(menu.view().settings_query.is_empty());
    menu.activate(MenuAction::AddBack);
    assert!(menu.is_visible());
    assert_eq!(menu.screen(), MenuScreen::Pause);

    menu.show_home();
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    assert!(menu.uses_panorama());
    menu.activate(MenuAction::AddBack);
    assert!(menu.is_visible());
    assert_eq!(menu.screen(), MenuScreen::Home);
}

#[test]
fn social_privacy_returns_through_the_drawer_to_pause() {
    use launcher::menu::settings_sections::SettingSection;
    let mut menu = MenuRuntime::new(false, 2, "Player".into());
    menu.open_pause();
    menu.activate(MenuAction::Navigate(MenuScreen::Friends));
    assert_eq!(menu.screen(), MenuScreen::Friends);
    assert!(menu.over_world());
    menu.activate(MenuAction::SocialSettings);
    assert_eq!(menu.settings_section(), Some(SettingSection::Discord));
    menu.activate(MenuAction::AddBack);
    assert_eq!(menu.screen(), MenuScreen::Friends);
    menu.activate(MenuAction::AddBack);
    assert_eq!(menu.screen(), MenuScreen::Pause);
}

#[test]
fn a_social_join_still_targets_the_painted_friend_after_catalog_reordering() {
    let mut menu = join_from(MenuScreen::Play);
    menu.account.control_auth = Some(AuthState::Authenticated);
    menu.open_pause();
    menu.activate(MenuAction::Navigate(MenuScreen::Friends));
    let cards = [("2", "Alex"), ("1", "River"), ("+2", "Invalid")]
        .into_iter()
        .map(|(xuid, gamertag)| launcher::menu::MenuFriendCard {
            xuid: xuid.into(),
            gamertag: gamertag.into(),
            world_name: "Arena".into(),
            members: String::new(),
            max_members: 0,
            destination: Default::default(),
        })
        .collect::<Vec<_>>();
    menu.catalog.friends.replace(cards.clone());
    let join = menu
        .focus_actions()
        .into_iter()
        .find(|action| matches!(action, MenuAction::JoinSocialFriend(_)))
        .unwrap();
    menu.catalog.friends.replace(Vec::new());
    menu.activate(join);
    assert!(menu.take_join_intent().is_none());
    menu.catalog
        .friends
        .replace(cards.into_iter().rev().collect());
    menu.activate(join);
    assert_eq!(
        menu.take_join_intent().unwrap().address,
        format!("{}2", launcher::menu::FRIEND_ADDRESS_PREFIX),
    );
}

/// A core that stops reporting friends once its sign-in expires, leaving the menu's list cached.
struct ExpiringAccount {
    signed_in: bool,
}

impl AccountControl for ExpiringAccount {
    fn account_status(&mut self) -> Option<AuthState> {
        Some(if self.signed_in {
            AuthState::Authenticated
        } else {
            AuthState::Failed("Sign in again.".into())
        })
    }
    fn realms(&mut self) -> Option<Vec<MenuRealmCard>> {
        None
    }
    fn friends(&mut self) -> Option<Vec<MenuFriendCard>> {
        self.signed_in.then(|| {
            vec![MenuFriendCard {
                xuid: "2".into(),
                gamertag: "Alex".into(),
                world_name: "Arena".into(),
                members: String::new(),
                max_members: 0,
                destination: Default::default(),
            }]
        })
    }
    fn sign_out(&mut self) -> bool {
        false
    }
    fn poll_event(&mut self) -> Option<AccountEvent> {
        None
    }
}

/// Joining a cached friend after the sign-in expires must not drop the world being played.
#[test]
fn an_expired_sign_in_hides_cached_friends_and_refuses_their_joins() {
    let mut menu = join_from(MenuScreen::Play);
    menu.open_pause();
    menu.activate(MenuAction::Navigate(MenuScreen::Friends));
    let mut account = ExpiringAccount { signed_in: true };
    menu.sync_account_control(&mut account);
    let join = MenuAction::JoinSocialFriend(2);
    assert_eq!(menu.view().joinable_friend_worlds().count(), 1);
    assert!(menu.focus_actions().contains(&join));

    account.signed_in = false;
    menu.sync_account_control(&mut account);
    assert_eq!(menu.catalog.friends.len(), 1, "the list stays cached");
    assert_eq!(menu.view().joinable_friend_worlds().count(), 0);
    assert!(!menu.focus_actions().contains(&join));
    menu.activate(join);
    assert!(!menu.is_connecting());
    assert!(menu.take_join_intent().is_none());
    assert!(!menu.take_disconnect_request());
    assert_eq!(menu.screen(), MenuScreen::Friends);
    assert!(menu.over_world());

    account.signed_in = true;
    menu.sync_account_control(&mut account);
    menu.activate(join);
    assert!(menu.is_connecting(), "signing in again restores the join");
}

#[test]
fn a_loaded_self_profile_can_open_dressing_room_from_keyboard_focus() {
    let mut menu = MenuRuntime::new(true, 2, "BugTest".into());
    menu.account.control_auth = Some(launcher::menu::auth::AuthState::Authenticated);
    menu.catalog.feeds.profile.loaded = true;
    menu.catalog.feeds.profile.avatar_loaded = true;
    menu.catalog.feeds.profile.featured_screenshot_loaded = true;
    menu.activate(MenuAction::Navigate(MenuScreen::Profile));
    let action = MenuAction::Navigate(MenuScreen::DressingRoom);
    menu.focus_pointer(action);
    assert_eq!(menu.view().focused_action, Some(action));
    menu.activate_focused();
    assert_eq!(menu.screen(), MenuScreen::DressingRoom);
    menu.activate(MenuAction::AddBack);
    assert_eq!(menu.screen(), MenuScreen::Profile);
}

fn join_from(screen: MenuScreen) -> MenuRuntime {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(screen));
    menu.request_connect("fixture.invalid".into());
    assert!(menu.take_join_intent().is_some());
    menu.show_home();
    menu.show_connecting();
    menu.show_world();
    menu
}

#[test]
fn quitting_reveals_each_originating_play_page_with_a_way_back_home() {
    for origin in [MenuScreen::Play, MenuScreen::Social, MenuScreen::Servers] {
        let mut menu = join_from(origin);
        menu.open_pause();
        menu.activate(MenuAction::PauseSettings);
        menu.show_after_disconnect();
        assert_eq!(menu.screen(), origin);
        assert!(menu.is_visible());
        assert!(menu.uses_panorama());
        assert!(menu.view().message.is_none());
        menu.activate(MenuAction::AddBack);
        assert_eq!(menu.screen(), MenuScreen::Home);
    }
}

#[test]
fn a_replacement_join_retains_the_original_play_page() {
    let mut menu = join_from(MenuScreen::Servers);
    menu.request_connect("replacement.invalid".into());
    assert!(menu.take_join_intent().is_some());
    menu.show_home();
    menu.show_connecting();
    menu.show_world();
    menu.show_after_disconnect();
    assert_eq!(menu.screen(), MenuScreen::Servers);
}

#[test]
fn quitting_a_local_world_reveals_worlds() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Play));
    menu.request_local_world_join("Local fixture".into(), false);
    assert!(menu.take_join_intent().is_some());
    menu.show_world();
    menu.open_pause();
    menu.show_after_disconnect();
    assert_eq!(menu.screen(), MenuScreen::Play);
}

#[test]
fn joining_from_a_server_form_returns_to_the_page_that_opened_it() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Servers));
    menu.activate(MenuAction::PlayAddServer);
    menu.request_connect("fixture.invalid".into());
    assert!(menu.take_join_intent().is_some());
    menu.show_world();
    menu.show_after_disconnect();
    assert_eq!(menu.screen(), MenuScreen::Servers);
}

#[test]
fn cancellation_returns_to_the_origin_and_clears_the_queued_join() {
    for origin in [MenuScreen::Play, MenuScreen::Social, MenuScreen::Servers] {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.activate(MenuAction::Navigate(origin));
        menu.request_connect("fixture.invalid".into());
        menu.cancel_join();
        assert_eq!(menu.screen(), origin);
        assert!(!menu.is_connecting());
        assert!(menu.take_join_intent().is_none());
    }
}

#[test]
fn a_new_launcher_join_replaces_the_previous_origin() {
    let mut menu = join_from(MenuScreen::Servers);
    menu.show_after_disconnect();
    menu.activate(MenuAction::Navigate(MenuScreen::Social));
    menu.request_connect("fixture.invalid".into());
    assert!(menu.take_join_intent().is_some());
    menu.show_world();
    menu.show_after_disconnect();
    assert_eq!(menu.screen(), MenuScreen::Social);
}

#[test]
fn a_session_without_a_play_page_keeps_its_existing_return_defaults() {
    for launcher in [false, true] {
        let mut menu = MenuRuntime::new(launcher, 2, "Player".into());
        menu.show_world();
        menu.open_pause();
        menu.show_after_disconnect();
        assert_eq!(menu.screen(), MenuScreen::Home);
    }
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.request_connect("fixture.invalid".into());
    menu.cancel_join();
    assert_eq!(menu.screen(), MenuScreen::Play);
}

#[test]
fn tab_shortcuts_step_through_play_tabs_and_stop_at_each_end() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Play));
    menu.step_play_tab(-1);
    assert_eq!(menu.screen(), MenuScreen::Play);
    menu.step_play_tab(1);
    assert_eq!(menu.screen(), MenuScreen::Social);
    menu.step_play_tab(1);
    assert_eq!(menu.screen(), MenuScreen::Servers);
    menu.step_play_tab(1);
    assert_eq!(menu.screen(), MenuScreen::Servers);
    menu.step_play_tab(-1);
    assert_eq!(menu.screen(), MenuScreen::Social);
    menu.activate(MenuAction::AddBack);
    assert_eq!(menu.screen(), MenuScreen::Home);
}

#[test]
fn tab_shortcuts_do_nothing_off_the_play_screen_or_under_a_dialog() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.step_play_tab(1);
    assert_eq!(menu.screen(), MenuScreen::Home);
    menu.activate(MenuAction::Navigate(MenuScreen::Play));
    menu.activate(MenuAction::OpenExitDialog);
    menu.step_play_tab(1);
    assert_eq!(menu.screen(), MenuScreen::Play);
}
/// `[` and `]` type into a focused text field, so they must not also switch tabs.
#[test]
fn tab_shortcuts_leave_the_tabs_alone_while_a_text_field_has_focus() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Play));
    menu.focus_field(MenuField::Name);
    assert_eq!(menu.text.field, Some(MenuField::Name));
    menu.step_play_tab(1);
    assert_eq!(menu.screen(), MenuScreen::Play);
}
