use launcher::menu::{
    auth::AuthState,
    invite::{Action, Friend},
    view::MenuRealmCard,
};
use launcher_host::account_control::AccountEvent;

use super::*;

/// A signed-in core whose first account has one joinable world, and whose answers the test sets.
#[derive(Default)]
struct Core {
    generation: u64,
    worlds_status: FeedStatus,
    people: Option<Result<Vec<Friend>, ()>>,
    shown: bool,
    requests: usize,
    sent: Vec<Vec<String>>,
}

impl AccountControl for Core {
    fn account_status(&mut self) -> Option<AuthState> {
        Some(AuthState::Authenticated)
    }
    fn account_generation(&mut self) -> Option<u64> {
        Some(self.generation)
    }
    fn realms(&mut self) -> Option<Vec<MenuRealmCard>> {
        None
    }
    fn friends(&mut self) -> Option<Vec<MenuFriendCard>> {
        (self.generation == 0).then(|| {
            vec![MenuFriendCard {
                xuid: "1".into(),
                gamertag: "River".into(),
                world_name: "Arena".into(),
                members: String::new(),
                max_members: 0,
                destination: Default::default(),
            }]
        })
    }
    fn friend_worlds_status(&mut self) -> FeedStatus {
        self.worlds_status
    }
    fn sign_out(&mut self) -> bool {
        true
    }
    fn poll_event(&mut self) -> Option<AccountEvent> {
        None
    }
    fn set_people_shown(&mut self, shown: bool) {
        self.shown = shown;
    }
    fn request_people(&mut self) {
        self.requests += 1;
    }
    fn people(&mut self) -> Option<Result<Vec<Friend>, ()>> {
        self.people.take()
    }
    fn send_invites(&mut self, xuids: Vec<String>) {
        self.sent.push(xuids);
    }
}

fn friend(xuid: &str, online: bool) -> Friend {
    Friend {
        xuid: xuid.into(),
        gamertag: format!("gamer{xuid}"),
        online,
        picture_path: String::new(),
    }
}

/// The drawer open over a hosted world, listing friend 1's world, 2 online and 3 offline.
fn drawer(core: &mut Core) -> MenuRuntime {
    let mut menu = MenuRuntime::new(true, 2, "Host".to_owned());
    menu.catalog.feeds.profile.xuid = "2535400000000009".to_owned();
    menu.request_local_world_join("Home".to_owned(), true);
    menu.play.intents.join = None;
    menu.show_world();
    menu.open_pause();
    menu.activate(MenuAction::Navigate(MenuScreen::Friends));
    core.worlds_status = FeedStatus::Ready;
    core.people = Some(Ok(vec![
        friend("1", true),
        friend("2", true),
        friend("3", false),
    ]));
    menu.sync_account_control(core);
    menu
}

fn rows(menu: &MenuRuntime) -> Vec<MenuAction> {
    menu.focus_actions()
        .into_iter()
        .filter(|action| {
            matches!(
                action,
                MenuAction::JoinSocialFriend(_) | MenuAction::SocialFriend(_)
            )
        })
        .collect()
}

#[test]
fn an_open_drawer_keeps_the_friends_fresh_and_focuses_each_row() {
    let mut core = Core::default();
    let mut menu = drawer(&mut core);
    assert!(core.shown);
    assert_eq!(
        rows(&menu),
        [
            MenuAction::JoinSocialFriend(1),
            MenuAction::SocialFriend(2),
            MenuAction::SocialFriend(3)
        ]
    );
    menu.activate(MenuAction::SocialFriend(2));
    assert_eq!(menu.screen(), MenuScreen::Friends);
    assert!(!menu.is_connecting());
    menu.activate(MenuAction::AddBack);
    menu.sync_account_control(&mut core);
    assert!(!core.shown);
}

#[test]
fn a_failed_refresh_reports_both_lists_and_keeps_their_rows() {
    let mut core = Core::default();
    let mut menu = drawer(&mut core);
    let listed = rows(&menu);
    core.worlds_status = FeedStatus::Failed;
    core.people = Some(Err(()));
    menu.sync_account_control(&mut core);
    let social = menu.view().social;
    assert_eq!(social.worlds_status, FeedStatus::Failed);
    assert_eq!(social.people_status, FeedStatus::Failed);
    assert_eq!(rows(&menu), listed);

    core.worlds_status = FeedStatus::Ready;
    core.people = Some(Ok(Vec::new()));
    menu.sync_account_control(&mut core);
    assert_eq!(menu.view().social.people_status, FeedStatus::Ready);
    assert_eq!(rows(&menu), [MenuAction::JoinSocialFriend(1)]);
}

/// Both screens read one answer, so a drawer refresh must not cost the player their picks.
#[test]
fn the_invite_screen_keeps_its_picks_when_the_drawer_refreshes() {
    let mut core = Core::default();
    let mut menu = drawer(&mut core);
    menu.activate(MenuAction::Invite(Action::Open));
    core.people = Some(Ok(vec![friend("2", true), friend("3", false)]));
    menu.sync_account_control(&mut core);
    menu.activate(MenuAction::Invite(Action::Toggle(Section::Offline, 0)));

    // The drawer's own refresh lands later: friend 3 came online, then a request failed.
    core.people = Some(Ok(vec![friend("3", true), friend("2", true)]));
    menu.sync_account_control(&mut core);
    core.people = Some(Err(()));
    menu.sync_account_control(&mut core);
    let invite = menu.view().invite.expect("invite screen state");
    assert_eq!(invite.selected_xuids(), ["3"]);
    assert!(!invite.failed());
    menu.activate(MenuAction::AddBack);
    assert_eq!(menu.screen(), MenuScreen::Friends);
    assert_eq!(menu.view().social.people.len(), 2);
}

/// The invite screen open over the drawer with online friend 2 picked.
fn picking(core: &mut Core) -> MenuRuntime {
    let mut menu = drawer(core);
    menu.activate(MenuAction::Invite(Action::Open));
    core.people = Some(Ok(vec![friend("2", true)]));
    menu.sync_account_control(core);
    menu.activate(MenuAction::Invite(Action::Toggle(Section::Online, 0)));
    menu
}

#[test]
fn an_account_change_and_a_sign_out_drop_the_old_friends() {
    let mut core = Core::default();
    let mut menu = picking(&mut core);
    let invite = menu.view().invite.expect("invite screen state");
    assert_eq!(invite.selected_xuids(), ["2"]);
    assert_eq!(menu.view().friends.len(), 1);
    core.generation += 1;
    core.worlds_status = FeedStatus::Loading;
    menu.sync_account_control(&mut core);
    let view = menu.view();
    assert!(view.friends.is_empty());
    assert_eq!(*view.social, SocialState::default());
    let invite = view.invite.expect("invite screen state");
    assert!(invite.loading() && invite.selected_count() == 0);
    assert_eq!(core.requests, 2, "the open screen asks for the new account");

    core.people = Some(Ok(vec![friend("2", true)]));
    menu.sync_account_control(&mut core);
    assert_eq!(menu.view().social.people.len(), 1);
    menu.account.sign_out_requested = true;
    menu.sync_account_control(&mut core);
    assert!(menu.view().social.people.is_empty());
}

#[test]
fn invites_picked_before_an_account_change_are_never_sent() {
    for changed in [false, true] {
        let mut core = Core::default();
        let mut menu = picking(&mut core);
        menu.activate(MenuAction::Invite(Action::Send));
        core.generation += u64::from(changed);
        menu.sync_account_control(&mut core);
        menu.sync_account_control(&mut core);
        assert_eq!(core.sent.len(), usize::from(!changed), "{:?}", core.sent);
    }
}
