use super::*;
use crate::review_tests::paint;
use launcher::menu::MenuScreen;
use launcher::menu::view::MenuFriendCard;
use std::collections::HashMap;

/// Search is editable and filtered rows retain the original catalog's join identity.
#[test]
fn search_has_an_input_target_and_filters_without_renumbering_friends() {
    let mut view = MenuView::new(true, "Player".into());
    view.screen = MenuScreen::Friends;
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
