use super::*;

#[test]
fn social_search_only_offers_the_first_resolvable_world_per_host() {
    let friends = [
        ("", "Arena"),
        ("bad", "Arena"),
        ("+7", "Arena"),
        ("7", "Village"),
        ("7", "Arena"),
    ]
    .map(|(xuid, world_name)| MenuFriendCard {
        xuid: xuid.into(),
        world_name: world_name.into(),
        gamertag: "Host".into(),
        members: String::new(),
        max_members: 0,
        destination: Default::default(),
    });
    let signed_in = AuthState::Authenticated;
    assert_eq!(
        matching_friend_worlds(&friends, &signed_in, "").collect::<Vec<_>>(),
        [(7, &friends[3])]
    );
    assert!(
        matching_friend_worlds(&friends, &signed_in, " arena ")
            .next()
            .is_none()
    );
    for expired in [
        AuthState::SignedOut,
        AuthState::Checking,
        AuthState::Failed("Sign in again.".into()),
    ] {
        assert!(
            matching_friend_worlds(&friends, &expired, "")
                .next()
                .is_none(),
            "{expired:?} offers cached worlds"
        );
    }
}

fn friend(xuid: &str, gamertag: &str, online: bool) -> Friend {
    Friend {
        xuid: xuid.into(),
        gamertag: gamertag.into(),
        online,
        picture_path: format!("{xuid}.png"),
    }
}

/// A signed-in view: River hosts Arena, Alex and Sam are online and Robin is offline.
fn view() -> MenuView {
    let mut view = MenuView::new(true, "Player".into());
    view.auth_state = AuthState::Authenticated;
    view.friends = vec![MenuFriendCard {
        xuid: "7".into(),
        gamertag: "River".into(),
        world_name: "Arena".into(),
        members: String::new(),
        max_members: 0,
        destination: Default::default(),
    }]
    .into();
    std::sync::Arc::make_mut(&mut view.social).set_people(Some(vec![
        friend("7", "River", true),
        friend("8", "Alex", true),
        friend("+9", "Invalid", true),
        friend("9", "Sam", true),
        friend("10", "Robin", false),
    ]));
    view
}

/// The XUIDs of the listed worlds, online and offline friends.
fn listed(view: &MenuView) -> [Vec<u64>; 3] {
    [
        view.joinable_friend_worlds()
            .map(|(xuid, _)| xuid)
            .collect(),
        view.social_people(Section::Online)
            .map(|(xuid, _)| xuid)
            .collect(),
        view.social_people(Section::Offline)
            .map(|(xuid, _)| xuid)
            .collect(),
    ]
}

#[test]
fn search_covers_every_list_and_a_host_appears_only_with_their_world() {
    let mut view = view();
    for (query, expected) in [
        ("", [vec![7], vec![8, 9], vec![10]]),
        (" ARENA ", [vec![7], vec![], vec![]]),
        ("r", [vec![7], vec![], vec![10]]),
        ("sam", [vec![], vec![9], vec![]]),
        ("nobody", [vec![], vec![], vec![]]),
    ] {
        view.friend_query = query.into();
        assert_eq!(listed(&view), expected, "{query:?}");
    }
    view.friend_query.clear();
    view.friends = Default::default();
    assert_eq!(listed(&view), [vec![], vec![7, 8, 9], vec![10]]);
}

#[test]
fn an_expired_sign_in_hides_worlds_and_friends() {
    let mut view = view();
    view.auth_state = AuthState::Failed("Sign in again.".into());
    assert!(listed(&view).iter().all(Vec::is_empty));
}

#[test]
fn a_failed_request_keeps_the_friends_until_an_answer_replaces_them() {
    let mut social = SocialState::default();
    assert_eq!(social.people_status, FeedStatus::Loading);
    social.set_people(Some(vec![friend("8", "Alex", true)]));
    social.set_people(None);
    assert_eq!(social.people_status, FeedStatus::Failed);
    assert_eq!(social.picture("8"), "8.png");
    social.set_people(Some(Vec::new()));
    assert_eq!(social.people_status, FeedStatus::Ready);
    assert_eq!(social.picture("8"), "");
}

fn invite(id: u64, gamertag: &str) -> WorldInvite {
    WorldInvite {
        id,
        gamertag: gamertag.into(),
        xuid: String::new(),
        expires: None,
    }
}

#[test]
fn invites_share_the_drawers_search_and_sign_in_filter() {
    let mut view = view();
    std::sync::Arc::make_mut(&mut view.social).invites =
        vec![invite(1, "Alex"), invite(2, "River")];
    let shown = |view: &MenuView| -> Vec<u64> {
        view.pending_world_invites()
            .map(|invite| invite.id)
            .collect()
    };
    assert_eq!((shown(&view), view.social_count()), (vec![1, 2], 3));
    view.friend_query = " riv ".into();
    assert_eq!((shown(&view), view.social_count()), (vec![2], 3));
    view.auth_state = AuthState::Failed("Sign in again.".into());
    assert_eq!((shown(&view), view.social_count()), (vec![], 0));
}

#[test]
fn invite_ids_round_trip_only_in_the_cores_spelling() {
    assert_eq!(WorldInvite::parse_id("00000000000000ff"), Some(255));
    assert_eq!(WorldInvite::address(255), "world_invite/00000000000000ff");
    for bad in [
        "",
        "ff",
        "00000000000000FF",
        "+0000000000000ff",
        "000000000000000ff",
    ] {
        assert_eq!(WorldInvite::parse_id(bad), None, "{bad:?}");
    }
}
