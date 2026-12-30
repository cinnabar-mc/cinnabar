use {
    super::super::MenuRuntime,
    launcher::menu::{MenuAction, MenuField, MenuScreen},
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
