use super::*;
use crate::destructive_tests::label;
use crate::review_tests::paint;
use launcher::menu::MenuScreen;
use launcher::menu::view::MenuFriendCard;
use std::collections::HashMap;

/// A signed-in drawer listing two friends' worlds.
fn view() -> MenuView {
    let mut view = MenuView::new(true, "Player".into());
    view.screen = MenuScreen::Friends;
    view.auth_state = AuthState::Authenticated;
    view.friends = vec![
        MenuFriendCard {
            gamertag: "Player One".into(),
            world_name: String::new(),
            members: String::new(),
            xuid: "1".into(),
            max_members: 0,
        },
        MenuFriendCard {
            gamertag: "Player Two".into(),
            world_name: "Arena".into(),
            members: String::new(),
            xuid: "2".into(),
            max_members: 0,
        },
    ]
    .into();
    view
}

/// Search is editable and filtered rows retain the original catalog's join identity.
#[test]
fn search_has_an_input_target_and_filters_without_renumbering_friends() {
    let mut view = view();
    for query in ["", "tWo", " arena ", "nobody"] {
        view.friend_query = query.into();
        let (_, hits, _) = paint(HashMap::new(), |canvas| {
            draw(canvas, &view, [1920.0, 1080.0]).unwrap();
        });
        let actions: Vec<_> = hits.into_iter().map(|(action, _)| action).collect();
        assert!(actions.contains(&MenuAction::SearchFriends));
        assert!(actions.contains(&MenuAction::AddBack));
        assert!(actions.contains(&MenuAction::SocialSettings));
        assert_eq!(
            actions.contains(&MenuAction::JoinSocialFriend(1)),
            query.is_empty()
        );
        assert_eq!(
            actions.contains(&MenuAction::JoinSocialFriend(2)),
            query != "nobody"
        );
    }
}

/// Friends cached before the sign-in expired give way to the sign-in hint.
#[test]
fn an_expired_sign_in_paints_the_hint_instead_of_cached_friends() {
    let mut view = view();
    let point = |x, y| ui::UiPoint::new(x, y).unwrap();
    let window = ui::UiRect::new(point(0.0, 0.0), point(1920.0, 1080.0)).unwrap();
    for auth in [
        AuthState::SignedOut,
        AuthState::Checking,
        AuthState::Failed("Sign in again.".into()),
    ] {
        view.auth_state = auth;
        let (_, hits, nodes) = paint(HashMap::new(), |canvas| {
            draw(canvas, &view, [1920.0, 1080.0]).unwrap();
        });
        assert!(
            !hits
                .iter()
                .any(|(action, _)| matches!(action, MenuAction::JoinSocialFriend(_)))
        );
        let text = label(&nodes, window);
        assert!(text.contains("SignintoseeXbox"), "{text}");
        assert!(!text.contains("PlayerOne"), "{text}");
    }
}
