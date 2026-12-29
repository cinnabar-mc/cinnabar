//! The public directory's rows in the menu, and which play is offered for counting.

use super::MenuRuntime;
use launcher::menu::{
    MenuAction, MenuScreen,
    server_directory::ServerDirectory,
    server_list::{ServerGroup, ServerRow},
    settings_options::SettingId,
};
use launcher_host::account_control::{AccountControl, AccountEvent};
use std::sync::Arc;

/// One server listed as a partner and as popular.
pub(super) fn directory() -> ServerDirectory {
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

/// A new directory keeps the player's pick and pings its rows beside the others.
#[test]
fn a_refreshed_directory_keeps_the_pick_and_joins_the_ping_list() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.enter(MenuScreen::Servers);
    menu.sync_account_control(&mut Delivery(Some(directory())));
    assert_eq!(
        menu.nav.dialog, None,
        "new listings never interrupt the player"
    );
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
    let pong = || bridge::ServerPing {
        address: "play.example.org:19132".into(),
        online: true,
        ..Default::default()
    };
    menu.catalog.apply_ping(pong());
    assert!(menu.catalog.feeds.pings.contains_key(&pong().address));
    menu.sync_account_control(&mut Delivery(Some(ServerDirectory::default())));
    assert_eq!(menu.catalog.feeds.selected_server, None);
    assert!(menu.catalog.refresh_ping_targets().is_empty());
    menu.catalog.apply_ping(pong());
    assert!(
        menu.catalog.feeds.pings.is_empty(),
        "a delisted server keeps no pong, not even a late one"
    );
}

/// A menu whose directory lists one server as a partner and as popular.
fn listed_menu() -> MenuRuntime {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.catalog.feeds.directory = Arc::new(directory());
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
    Arc::make_mut(&mut menu.preferences.settings_options)
        .set(SettingId::CountServerPlay.index(), 0);
    assert_eq!(menu.played(true), None);
}
