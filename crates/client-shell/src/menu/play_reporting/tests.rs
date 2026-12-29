use super::*;
use launcher::menu::{MenuAction, server_directory::ServerDirectory, server_list::*};
use launcher_host::account_control::{AccountControl, AccountEvent};
use std::sync::Arc;

/// One server listed as a partner and as popular.
pub(in crate::menu) fn directory() -> ServerDirectory {
    let body = serde_json::json!({
        "revision": 1,
        "servers": [{
            "id": "islands", "name": "Islands", "summary": "Explore",
            "join_host": "play.example.org", "join_port": 19132,
            "match_hosts": ["play.example.org"], "match_suffixes": ["islands.example"],
            "experience_ids": [], "icon": "a".repeat(64)
        }],
        "placements": [{"server_id": "islands", "relationship": "partner"}],
        "popular": ["islands"]
    });
    ServerDirectory::parse(body.to_string().as_bytes()).unwrap()
}

/// Delivers one directory, as the worker does.
struct Delivery(Option<ServerDirectory>);

impl AccountControl for Delivery {
    fn account_status(&mut self) -> Option<launcher::menu::auth::AuthState> {
        None
    }
    fn realms(&mut self) -> Option<Vec<launcher::menu::MenuRealmCard>> {
        None
    }
    fn friends(&mut self) -> Option<Vec<launcher::menu::MenuFriendCard>> {
        None
    }
    fn sign_out(&mut self) -> bool {
        false
    }
    fn poll_event(&mut self) -> Option<AccountEvent> {
        None
    }
    fn server_directory(&mut self) -> Option<Arc<ServerDirectory>> {
        self.0.take().map(Arc::new)
    }
}

fn options(menu: &MenuRuntime) -> &launcher::menu::settings_options::SettingsOptions {
    &menu.preferences.settings_options
}

/// Nothing is reported before the player answers, and closing the notice is not an answer.
#[test]
fn the_notice_comes_before_any_report_and_returns_until_answered() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.enter(MenuScreen::Servers);
    assert_eq!(
        menu.nav.dialog, None,
        "there is nothing to report without a directory"
    );
    menu.sync_account_control(&mut Delivery(Some(directory())));
    assert_eq!(menu.nav.dialog, Some(MenuDialog::PlayReporting));
    assert!(!options(&menu).reports_play());
    menu.activate(MenuAction::DismissDialog);
    assert!(!options(&menu).reports_play());
    menu.enter(MenuScreen::Home);
    menu.enter(MenuScreen::Servers);
    assert_eq!(menu.nav.dialog, Some(MenuDialog::PlayReporting));
    menu.activate(MenuAction::PlayReporting(true));
    assert!(options(&menu).reports_play());
    menu.enter(MenuScreen::Home);
    menu.enter(MenuScreen::Servers);
    assert_eq!(menu.nav.dialog, None, "the notice shows once");
}

#[test]
fn one_press_turns_reporting_off_for_good() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.catalog.feeds.directory = Arc::new(directory());
    menu.enter(MenuScreen::Servers);
    menu.activate(MenuAction::PlayReporting(false));
    assert_eq!(menu.nav.dialog, None);
    assert!(!options(&menu).reports_play());
    assert!(menu.preferences.settings_dirty);
    menu.enter(MenuScreen::Home);
    menu.enter(MenuScreen::Servers);
    assert_eq!(menu.nav.dialog, None);
}

/// A new directory keeps the player's pick and pings its rows beside the others.
#[test]
fn a_refreshed_directory_keeps_the_pick_and_joins_the_ping_list() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.sync_account_control(&mut Delivery(Some(directory())));
    let popular = ServerRow::new(ServerGroup::Popular, 0);
    menu.activate(MenuAction::SelectServer(popular));
    let mut newer = directory();
    newer.revision = 2;
    menu.sync_account_control(&mut Delivery(Some(newer)));
    assert_eq!(menu.catalog.feeds.selected_server, Some(popular));
    assert_eq!(
        *menu.catalog.refresh_ping_targets(),
        ["play.example.org:19132"]
    );
    menu.sync_account_control(&mut Delivery(Some(ServerDirectory::default())));
    assert_eq!(menu.catalog.feeds.selected_server, None);
    assert!(menu.catalog.refresh_ping_targets().is_empty());
}
