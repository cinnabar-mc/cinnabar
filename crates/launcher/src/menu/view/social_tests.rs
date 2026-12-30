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
