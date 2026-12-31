use super::*;
use crate::destructive_tests::label;
use crate::review_tests::paint;
use launcher::menu::MenuScreen;
use launcher::menu::view::MenuFriendCard;
use std::collections::HashMap;
use std::sync::Arc;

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
            destination: Default::default(),
        },
        MenuFriendCard {
            gamertag: "Player Two".into(),
            world_name: "Arena".into(),
            members: String::new(),
            xuid: "2".into(),
            max_members: 0,
            destination: Default::default(),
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

fn window() -> ui::UiRect {
    let point = |x, y| ui::UiPoint::new(x, y).unwrap();
    ui::UiRect::new(point(0.0, 0.0), point(1920.0, 1080.0)).unwrap()
}

/// The drawer's text without spaces.
fn text(view: &MenuView) -> String {
    let (_, _, nodes) = paint(HashMap::new(), |canvas| {
        draw(canvas, view, [1920.0, 1080.0]).unwrap();
    });
    label(&nodes, window())
}

fn friend(xuid: &str, gamertag: &str, online: bool) -> Friend {
    Friend {
        xuid: xuid.into(),
        gamertag: gamertag.into(),
        online,
        picture_path: String::new(),
    }
}

fn set_status(view: &mut MenuView, worlds: FeedStatus, people: FeedStatus) {
    let social = Arc::make_mut(&mut view.social);
    social.worlds_status = worlds;
    social.people_status = people;
}

/// The two worlds with one friend online and one offline beside their hosts.
fn mixed() -> MenuView {
    let mut view = view();
    Arc::make_mut(&mut view.social).people = vec![
        friend("1", "Player One", true),
        friend("3", "Player Three", true),
        friend("4", "Player Four", false),
    ];
    set_status(&mut view, FeedStatus::Ready, FeedStatus::Ready);
    view
}

fn assert_in_order(text: &str, parts: &[&str]) {
    let mut from = 0;
    for part in parts {
        let found = text[from..].find(part);
        from += found.unwrap_or_else(|| panic!("{part} is missing or early in {text}"));
    }
}

#[test]
fn worlds_come_before_online_and_offline_friends_and_hosts_are_not_repeated() {
    let text = text(&mixed());
    assert_in_order(
        &text,
        &[
            "Joinableworlds(2)",
            "PlayerOne",
            "PlayerTwo",
            "Online(1)",
            "PlayerThree",
            "Offline(1)",
            "PlayerFour",
        ],
    );
    assert_eq!(text.matches("PlayerOne").count(), 1);
}

#[test]
fn friends_show_without_any_joinable_world() {
    for (online, heading, absent) in [
        (true, "Online(1)", "Offline"),
        (false, "Offline(1)", "Online"),
    ] {
        let mut view = view();
        view.friends = Default::default();
        Arc::make_mut(&mut view.social).people = vec![friend("3", "Player Three", online)];
        set_status(&mut view, FeedStatus::Ready, FeedStatus::Ready);
        let text = text(&view);
        assert_in_order(&text, &[heading, "PlayerThree"]);
        assert!(!text.contains(absent), "{text}");
        assert!(!text.contains("Joinable"), "{text}");
    }
}

#[test]
fn search_filters_every_section() {
    let mut view = mixed();
    for (query, shown) in [
        ("arena", "PlayerTwo"),
        ("three", "PlayerThree"),
        ("FOUR", "PlayerFour"),
    ] {
        view.friend_query = query.into();
        let text = text(&view);
        for name in ["PlayerOne", "PlayerTwo", "PlayerThree", "PlayerFour"] {
            assert_eq!(text.contains(name), name == shown, "{query}: {text}");
        }
    }
    view.friend_query = "nobody".into();
    assert!(text(&view).contains("Nomatchingfriendorworld."));
}

/// Empty claims wait for both requests, and a failed one is named instead.
#[test]
fn an_empty_drawer_says_what_is_loading_missing_or_failed() {
    use FeedStatus::{Failed, Loading, Ready};

    let mut view = view();
    view.friends = Default::default();
    for (worlds, people, expected) in [
        (Loading, Loading, "LoadingyourXboxfriends..."),
        (Ready, Loading, "LoadingyourXboxfriends..."),
        (Loading, Ready, "Lookingforfriends'worlds..."),
        (Ready, Ready, "NoXboxfriendsyet."),
        (Failed, Ready, "Couldn'tloadfriends'worlds."),
        (Ready, Failed, "Couldn'tloadyourXboxfriends."),
        (Failed, Failed, "Couldn'tloadyourXboxfriendsortheirworlds."),
    ] {
        set_status(&mut view, worlds, people);
        let text = text(&view);
        assert!(text.contains(expected), "{worlds:?}/{people:?}: {text}");
        assert_eq!(
            text.contains("NoXboxfriends"),
            (worlds, people) == (Ready, Ready),
            "{text}"
        );
    }
    view.friend_query = "nobody".into();
    set_status(&mut view, Loading, Ready);
    assert!(!text(&view).contains("Nomatching"));
}

#[test]
fn a_failed_request_keeps_the_rows_that_loaded() {
    let mut view = mixed();
    set_status(&mut view, FeedStatus::Failed, FeedStatus::Ready);
    assert_in_order(
        &text(&view),
        &["Couldn'trefreshfriends'worlds.", "PlayerTwo", "PlayerThree"],
    );
    set_status(&mut view, FeedStatus::Ready, FeedStatus::Ready);
    assert!(!text(&view).contains("Couldn't"));
}

/// A gamerpic replaces the silhouette only once its file is packed.
#[test]
fn only_a_loaded_gamerpic_is_drawn() {
    const PAGE: u16 = 77;
    let artwork = HashMap::from([(
        "loaded.png".to_owned(),
        ui::IconRef {
            color_mask: None,
            page: PAGE,
            uv: [0, 0, 64, 64],
            glint: false,
        },
    )]);
    let mut view = mixed();
    for (path, drawn) in [("loaded.png", 1), ("pending.png", 0), ("", 0)] {
        Arc::make_mut(&mut view.social).people[2].picture_path = path.into();
        let (mut nodes, mut next) = (Vec::new(), 1);
        let mut layouts = ui::TextLayoutCache::new(128, 1024 * 1024);
        let font = ui_engine::test_support::fixture_font();
        let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
            Some(2),
        );
        let mut canvas = Canvas::new(&mut nodes, &mut next, &mut layouts, &font, metrics, 0, None);
        canvas.artwork = Some(&artwork);
        draw(&mut canvas, &view, [1920.0, 1080.0]).unwrap();
        let pictures = nodes.iter().filter(|node| {
            matches!(node.visual(), ui::UiVisual::Sprite { texture_page, .. } if *texture_page == PAGE)
        });
        assert_eq!(pictures.count(), drawn, "{path:?}");
    }
}

/// Keyboard and gamepad focus must reach friends below the fold, which have nothing to press.
#[test]
fn every_friend_is_a_focus_target_in_reading_order() {
    let mut view = mixed();
    Arc::make_mut(&mut view.social).people = (10..70)
        .map(|xuid| friend(&xuid.to_string(), "Friend", xuid < 40))
        .collect();
    let mut focused = Vec::new();
    paint(HashMap::new(), |canvas| {
        canvas.capture_focus = true;
        draw(canvas, &view, [1920.0, 1080.0]).unwrap();
        focused.extend(
            canvas
                .focus_hits
                .iter()
                .filter_map(|(action, _)| match action {
                    MenuAction::JoinSocialFriend(xuid) | MenuAction::SocialFriend(xuid) => {
                        Some(*xuid)
                    }
                    _ => None,
                }),
        );
    });
    assert_eq!(
        focused,
        [1, 2].into_iter().chain(10..70).collect::<Vec<_>>()
    );
}

#[test]
fn focusing_a_friend_below_the_fold_scrolls_their_row_into_view() {
    let mut view = mixed();
    Arc::make_mut(&mut view.social).people = (10..50)
        .map(|xuid| friend(&xuid.to_string(), &format!("Player {xuid}"), false))
        .collect();
    let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
        [1280, 720],
        ui::DpiScale::new(1.0).unwrap(),
        Some(2),
    );
    let mut screen = crate::OreUiScreen::default();
    let mut scrolls = ui_engine::menu_scroll::MenuScrolls::default();
    let mut painted = |view: &MenuView| {
        let frame = crate::accessibility_tests::paint_with_scrolls(
            &mut screen,
            view,
            metrics,
            [1280.0, 720.0],
            &mut scrolls,
        );
        let areas = screen.take_paint().unwrap().scrolls;
        let list = areas.iter().find(|area| area.key == "friends_list");
        let list = list.unwrap();
        // Scrolled rows are placed relative to their viewport.
        let point = |x, y| ui::UiPoint::new(x, y).unwrap();
        let shown = point(list.viewport.width(), list.viewport.height());
        let shown = ui::UiRect::new(point(0.0, 0.0), shown).unwrap();
        (list.offset, label(&frame.nodes, shown))
    };
    view.focused_action = Some(MenuAction::SearchFriends);
    let (offset, text) = painted(&view);
    assert_eq!(offset, 0.0);
    assert!(
        text.contains("PlayerOne") && !text.contains("Player49"),
        "{text}"
    );
    view.focused_action = Some(MenuAction::SocialFriend(49));
    let (offset, text) = painted(&view);
    assert!(offset > 0.0);
    assert!(text.contains("Player49"), "{text}");
}

fn invites(count: u64) -> Vec<WorldInvite> {
    (1..=count)
        .map(|id| WorldInvite {
            id,
            gamertag: format!("Sender{id}"),
            xuid: String::new(),
            expires: None,
        })
        .collect()
}

#[test]
fn invites_lead_the_drawer_with_join_and_dismiss_targets() {
    let mut view = mixed();
    Arc::make_mut(&mut view.social).invites = invites(2);
    let shown = text(&view);
    let order = [
        "Worldinvites(2)",
        "Sender1",
        "Sender2",
        "Joinableworlds(2)",
        "Online(",
    ];
    let found: Vec<_> = order.iter().map(|part| shown.find(part)).collect();
    assert!(
        found.iter().all(Option::is_some) && found.is_sorted(),
        "{found:?}: {shown}"
    );
    assert!(
        shown.contains("Invitedyou") && shown.contains("Dismiss"),
        "{shown}"
    );

    let (_, hits, _) = paint(HashMap::new(), |canvas| {
        draw(canvas, &view, [1920.0, 1080.0]).unwrap();
    });
    let bounds = |action| hits.iter().find(|(found, _)| *found == action).unwrap().1;
    let join = bounds(MenuAction::JoinWorldInvite(2));
    let dismiss = bounds(MenuAction::DismissWorldInvite(2));
    assert!(join.max().x() < dismiss.min().x());
    assert_eq!(join.min().y(), dismiss.min().y());

    view.friend_query = "sender2".into();
    assert!(text(&view).contains("Worldinvites(1)"));
    view.friend_query = "nobody".into();
    let shown = text(&view);
    assert!(
        shown.contains("Nomatching") && !shown.contains("Worldinvites"),
        "{shown}"
    );
    view.friend_query.clear();
    view.auth_state = AuthState::SignedOut;
    assert!(!text(&view).contains("Sender"));
}

/// Invites past the fold must stay reachable without a pointer.
#[test]
fn every_invite_is_a_focus_target_above_the_worlds() {
    let mut view = mixed();
    Arc::make_mut(&mut view.social).invites = invites(40);
    let mut focused = Vec::new();
    paint(HashMap::new(), |canvas| {
        canvas.capture_focus = true;
        draw(canvas, &view, [1280.0, 720.0]).unwrap();
        focused.extend(canvas.focus_hits.iter().map(|(action, _)| *action));
    });
    let first = focused
        .iter()
        .position(|action| *action == MenuAction::JoinWorldInvite(1))
        .unwrap();
    let expected = (1..=40).flat_map(|id| {
        [
            MenuAction::JoinWorldInvite(id),
            MenuAction::DismissWorldInvite(id),
        ]
    });
    assert!(focused[first..].iter().copied().take(80).eq(expected));
    assert_eq!(focused[first + 80], MenuAction::JoinSocialFriend(1));
}
