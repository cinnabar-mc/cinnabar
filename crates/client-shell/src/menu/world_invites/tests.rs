use std::time::Duration;

use launcher::menu::{MenuAction, MenuFriendCard, auth::AuthState, view::MenuRealmCard};
use launcher_host::account_control::AccountEvent;

use super::*;

/// A signed-in core whose invites the test sets and whose dismissals it records.
struct Core {
    generation: u64,
    xuid: &'static str,
    auth: AuthState,
    invites: Option<Vec<WorldInvite>>,
    dismissed: Vec<u64>,
}

impl Default for Core {
    fn default() -> Self {
        Self {
            generation: 1,
            xuid: "100",
            auth: AuthState::Authenticated,
            invites: None,
            dismissed: Vec::new(),
        }
    }
}

impl AccountControl for Core {
    fn account_status(&mut self) -> Option<AuthState> {
        Some(self.auth.clone())
    }
    fn account_xuid(&mut self) -> Option<String> {
        Some(self.xuid.to_owned())
    }
    fn account_generation(&mut self) -> Option<u64> {
        Some(self.generation)
    }
    fn realms(&mut self) -> Option<Vec<MenuRealmCard>> {
        None
    }
    fn friends(&mut self) -> Option<Vec<MenuFriendCard>> {
        None
    }
    fn sign_out(&mut self) -> bool {
        true
    }
    fn poll_event(&mut self) -> Option<AccountEvent> {
        None
    }
    fn world_invites(&mut self) -> Option<Vec<WorldInvite>> {
        self.invites.take()
    }
    fn dismiss_world_invite(&mut self, invite: &WorldInvite) {
        self.dismissed.push(invite.id);
    }
}

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
}

fn invite(id: u64, expires: Option<u64>) -> WorldInvite {
    WorldInvite {
        id,
        gamertag: format!("gamer{id}"),
        xuid: id.to_string(),
        expires: expires.map(at),
    }
}

/// A menu paused over a world with these invites delivered, newest first.
fn paused(core: &mut Core, invites: Vec<WorldInvite>) -> MenuRuntime {
    let mut menu = MenuRuntime::new(true, 2, "Host".to_owned());
    menu.show_world();
    menu.open_pause();
    deliver(&mut menu, core, invites);
    menu
}

fn deliver(menu: &mut MenuRuntime, core: &mut Core, invites: Vec<WorldInvite>) {
    core.invites = Some(invites);
    menu.sync_account_control(core);
}

fn open_drawer(menu: &mut MenuRuntime) {
    menu.activate(MenuAction::Navigate(MenuScreen::Friends));
}

fn rows(menu: &MenuRuntime) -> Vec<MenuAction> {
    menu.focus_actions()
        .into_iter()
        .filter(|action| {
            matches!(
                action,
                MenuAction::JoinWorldInvite(_) | MenuAction::DismissWorldInvite(_)
            )
        })
        .collect()
}

fn notices(menu: &mut MenuRuntime) -> Vec<String> {
    std::iter::from_fn(|| menu.take_world_invite_notice()).collect()
}

#[test]
fn a_pending_invite_joins_by_its_opaque_id() {
    let mut core = Core::default();
    let mut menu = paused(&mut core, vec![invite(7, None)]);
    menu.activate(MenuAction::JoinWorldInvite(7));
    assert!(menu.take_join_intent().is_none(), "the drawer is closed");
    open_drawer(&mut menu);
    menu.activate(MenuAction::JoinWorldInvite(8));
    assert!(menu.take_join_intent().is_none(), "no such invite");
    menu.activate(MenuAction::JoinWorldInvite(7));
    assert_eq!(
        menu.take_join_intent().unwrap().address,
        "world_invite/0000000000000007"
    );
}

#[test]
fn a_dismissed_invite_leaves_at_once_and_focus_moves_to_the_next_dismiss() {
    let mut core = Core::default();
    let mut menu = paused(&mut core, vec![invite(1, None), invite(2, None)]);
    open_drawer(&mut menu);
    menu.activate(MenuAction::DismissWorldInvite(1));
    assert_eq!(
        rows(&menu),
        [
            MenuAction::JoinWorldInvite(2),
            MenuAction::DismissWorldInvite(2)
        ]
    );
    assert_eq!(
        menu.view().focused_action,
        Some(MenuAction::DismissWorldInvite(2))
    );
    assert_eq!(menu.view().social_count(), 1);
    menu.sync_account_control(&mut core);
    menu.sync_account_control(&mut core);
    assert_eq!(core.dismissed, [1], "the core is told once");
    menu.activate(MenuAction::DismissWorldInvite(2));
    assert!(rows(&menu).is_empty());
    assert!(menu.view().focused_action.is_some());
}

/// Pressing Enter must never answer a row that slid under the focus.
#[test]
fn arriving_and_expiring_invites_keep_focus_on_its_control() {
    let mut core = Core::default();
    let mut menu = paused(&mut core, vec![invite(1, None)]);
    open_drawer(&mut menu);
    let join = MenuAction::JoinWorldInvite(1);
    let actions = menu.focus_actions();
    menu.nav.focused = actions.iter().position(|action| *action == join).unwrap();
    deliver(
        &mut menu,
        &mut core,
        vec![invite(2, Some(50)), invite(1, None)],
    );
    assert_eq!(menu.view().focused_action, Some(join));
    menu.expire_world_invites(at(50));
    assert_eq!(menu.view().focused_action, Some(join));
    assert_eq!(rows(&menu).len(), 2);
}

#[test]
fn invites_expire_at_their_own_time_without_a_new_list() {
    let mut core = Core::default();
    let mut menu = paused(
        &mut core,
        vec![invite(1, Some(100)), invite(2, None), invite(3, Some(200))],
    );
    menu.expire_world_invites(at(99));
    assert_eq!(menu.view().social_count(), 3);
    menu.expire_world_invites(at(100));
    assert_eq!(menu.view().social_count(), 2);
    assert_eq!(notices(&mut menu), ["gamer3", "gamer2"]);
}

#[test]
fn each_invite_is_announced_once_unless_the_player_already_saw_it() {
    let mut core = Core::default();
    let mut menu = paused(&mut core, vec![invite(2, None), invite(1, None)]);
    assert_eq!(notices(&mut menu), ["gamer1", "gamer2"], "oldest first");
    deliver(
        &mut menu,
        &mut core,
        vec![invite(3, None), invite(2, None), invite(1, None)],
    );
    assert_eq!(notices(&mut menu), ["gamer3"]);

    // Opening the drawer shows invite 4, and dismissing 5 there answers it.
    open_drawer(&mut menu);
    deliver(&mut menu, &mut core, vec![invite(5, None), invite(4, None)]);
    menu.activate(MenuAction::DismissWorldInvite(5));
    assert!(notices(&mut menu).is_empty());

    // A restarted core lists the same invites under a new generation, with the drawer closed.
    menu.activate(MenuAction::AddBack);
    core.generation = 0;
    deliver(&mut menu, &mut core, vec![invite(4, None), invite(3, None)]);
    assert!(notices(&mut menu).is_empty());
}

#[test]
fn another_account_starts_without_the_old_ones_invites_dismissals_or_notices() {
    let mut core = Core::default();
    let mut menu = paused(&mut core, vec![invite(1, None), invite(2, None)]);
    open_drawer(&mut menu);
    menu.activate(MenuAction::DismissWorldInvite(1));
    core.generation += 1;
    core.xuid = "200";
    menu.sync_account_control(&mut core);
    assert!(core.dismissed.is_empty(), "sent under another account");
    assert!(menu.view().social.invites.is_empty());
    assert_eq!(menu.view().social_count(), 0);
    menu.activate(MenuAction::AddBack);
    deliver(&mut menu, &mut core, vec![invite(2, None)]);
    assert_eq!(notices(&mut menu), ["gamer2"]);

    menu.account.sign_out_requested = true;
    menu.sync_account_control(&mut core);
    assert!(menu.view().social.invites.is_empty());
}

#[test]
fn an_expired_sign_in_hides_invites_everywhere() {
    let mut core = Core::default();
    let mut menu = paused(&mut core, vec![invite(1, None)]);
    open_drawer(&mut menu);
    core.auth = AuthState::Failed("Sign in again.".into());
    menu.sync_account_control(&mut core);
    assert_eq!(menu.view().social_count(), 0);
    assert!(rows(&menu).is_empty());
    menu.activate(MenuAction::JoinWorldInvite(1));
    menu.activate(MenuAction::DismissWorldInvite(1));
    menu.sync_account_control(&mut core);
    assert!(menu.take_join_intent().is_none() && core.dismissed.is_empty());
    assert!(notices(&mut menu).is_empty());
}

/// The painted drawer, as the menu follows it between frames.
struct Painted {
    presentation: Box<client_ui::ui_runtime::presentation::UiPresentationRuntime>,
    player: player_state::PlayerState,
}

impl Painted {
    fn new() -> Self {
        Self {
            presentation: Box::new(client_ui::test_support::mini_engine_presentation()),
            player: player_state::PlayerState::new(1),
        }
    }

    /// Paints a frame, lets the menu adopt its focus order and returns the focused control.
    fn frame(&mut self, menu: &mut MenuRuntime) -> Option<MenuAction> {
        let view = menu.view();
        client_ui::test_support::draw_menu_actions(&self.player, &mut self.presentation, &view);
        menu.refresh_presented_focus(&self.presentation);
        menu.view().focused_action
    }
}

/// Focus follows the last paint, which still lists a dismissed row; losing it there lands on Close,
/// and a second press then shuts the drawer.
#[test]
fn dismissing_in_a_painted_drawer_moves_focus_to_the_next_dismiss_then_past_the_invites() {
    let mut core = Core::default();
    let mut menu = paused(
        &mut core,
        vec![invite(1, None), invite(2, None), invite(3, None)],
    );
    open_drawer(&mut menu);
    let mut painted = Painted::new();
    painted.frame(&mut menu);
    assert_eq!(rows(&menu).len(), 6, "the paint publishes every row");
    menu.focus_pointer(MenuAction::DismissWorldInvite(1));
    for next in [2, 3] {
        menu.activate_focused();
        let next = Some(MenuAction::DismissWorldInvite(next));
        assert_eq!(menu.view().focused_action, next);
        assert_eq!(painted.frame(&mut menu), next);
    }
    menu.activate_focused();
    assert_eq!(painted.frame(&mut menu), Some(MenuAction::SearchFriends));
    assert_eq!(menu.screen(), MenuScreen::Friends);
    menu.sync_account_control(&mut core);
    assert_eq!(core.dismissed, [1, 2, 3]);
}

#[test]
fn a_painted_drawer_keeps_focus_as_invites_arrive_and_expire() {
    let mut core = Core::default();
    let mut menu = paused(&mut core, vec![invite(2, Some(50)), invite(1, None)]);
    open_drawer(&mut menu);
    let mut painted = Painted::new();
    painted.frame(&mut menu);
    let join = MenuAction::JoinWorldInvite(1);
    menu.focus_pointer(join);
    deliver(
        &mut menu,
        &mut core,
        vec![invite(3, None), invite(2, Some(50)), invite(1, None)],
    );
    assert_eq!(painted.frame(&mut menu), Some(join));
    menu.expire_world_invites(at(50));
    assert_eq!(menu.view().focused_action, Some(join));
    assert_eq!(painted.frame(&mut menu), Some(join));
}

#[test]
fn an_invite_the_search_hides_is_still_announced() {
    let mut core = Core::default();
    let mut menu = paused(&mut core, Vec::new());
    open_drawer(&mut menu);
    menu.activate(MenuAction::SearchFriends);
    menu.edit_text("gamer1");
    deliver(&mut menu, &mut core, vec![invite(2, None), invite(1, None)]);
    menu.activate(MenuAction::AddBack);
    assert_eq!(notices(&mut menu), ["gamer2"]);
}

/// A full toast queue leaves invites waiting, which must not outlive their expiry or account.
#[test]
fn waiting_notices_end_with_their_invite_or_account() {
    let mut core = Core::default();
    let mut menu = paused(
        &mut core,
        vec![invite(3, None), invite(2, Some(50)), invite(1, None)],
    );
    assert_eq!(menu.take_world_invite_notice().as_deref(), Some("gamer1"));
    menu.expire_world_invites(at(50));
    core.generation += 1;
    core.xuid = "200";
    deliver(&mut menu, &mut core, vec![invite(4, None)]);
    assert_eq!(notices(&mut menu), ["gamer4"]);
}
