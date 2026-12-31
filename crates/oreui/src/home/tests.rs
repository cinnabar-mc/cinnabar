use super::super::review_tests::paint;
use std::collections::HashMap;
use ui::UiVisual;
use {
    super::*,
    launcher::menu::{MenuAction, MenuScreen, MenuView},
    ui::IconRef,
};

mod fit;

/// A signed-in home view with a stable identity and no downloaded artwork.
fn view() -> MenuView {
    let mut view = MenuView::new(true, "Fallback".into());
    view.auth_state = launcher::menu::auth::AuthState::Authenticated;
    view.feeds.profile.gamertag = "ActualPlayer".into();
    view
}

/// Returns `node`'s top-left corner in screen space by adding every ancestor's offset.
fn screen_origin(nodes: &[ui::UiNode], node: &ui::UiNode) -> [f32; 2] {
    let mut point = [node.bounds().min().x(), node.bounds().min().y()];
    let mut parent = node.parent();
    while let Some(id) = parent {
        let ancestor = nodes.iter().find(|candidate| candidate.id() == id).unwrap();
        point[0] += ancestor.bounds().min().x();
        point[1] += ancestor.bounds().min().y();
        parent = ancestor.parent();
    }
    point
}

#[test]
fn marketplace_browsing_is_hidden_with_or_without_an_account() {
    for auth in [
        launcher::menu::auth::AuthState::SignedOut,
        launcher::menu::auth::AuthState::Authenticated,
    ] {
        let mut view = view();
        view.auth_state = auth;
        for size in [[1280.0, 720.0], [480.0, 340.0]] {
            let (_, hits, nodes) = paint(HashMap::new(), |canvas| {
                draw(canvas, &view, size, None).unwrap();
            });
            assert!(
                !hits
                    .iter()
                    .any(|(action, _)| matches!(action, MenuAction::Mods(_)))
            );
            let text = nodes
                .iter()
                .filter_map(|node| match node.visual() {
                    UiVisual::Text { layout, .. } => Some(
                        layout
                            .glyphs()
                            .iter()
                            .map(|glyph| glyph.codepoint)
                            .collect::<String>(),
                    ),
                    _ => None,
                })
                .collect::<String>();
            assert!(!text.to_ascii_lowercase().contains("marketplace"));
            assert!(
                hits.iter()
                    .any(|(action, _)| *action == MenuAction::Navigate(MenuScreen::Settings))
            );
        }
    }
}

#[test]
fn desktop_preview_stays_between_the_identity_and_dressing_room_action() {
    let view = view();
    let mut preview = None;
    let (_, hits, nodes) = paint(HashMap::new(), |c| {
        preview = draw(c, &view, [1280.0, 720.0], None).unwrap();
    });
    let preview = preview.expect("desktop home shows the character");
    let wardrobe = hits
        .iter()
        .find(|(action, _)| *action == MenuAction::Navigate(MenuScreen::DressingRoom))
        .unwrap()
        .1;
    assert!(preview.control[0] >= wardrobe.min().x());
    assert!(preview.control[2] <= wardrobe.max().x());
    assert!(preview.control[3] < wardrobe.min().y());
    assert!(preview.control[3] - preview.control[1] > 100.0);
    let identity = nodes.iter().find(|node| matches!(node.visual(), UiVisual::Text { layout, .. }
        if layout.glyphs().iter().map(|g| g.codepoint).collect::<String>().replace(' ', "") == "ActualPlayer")).unwrap();
    assert!(identity.bounds().max().y() < preview.control[1]);
}

#[test]
fn brand_sits_above_translucent_panels_and_footer_names_game_and_protocol() {
    let view = view();
    let (_, _, nodes) = paint(HashMap::new(), |c| {
        c.title_artwork = Some(IconRef {
            color_mask: None,
            page: 18,
            uv: [0, 0, 400, 80],
            glint: false,
        });
        draw(c, &view, [1280.0, 720.0], None).unwrap();
    });
    let logo = nodes
        .iter()
        .find(|node| {
            matches!(
                node.visual(),
                UiVisual::Sprite {
                    texture_page: 18,
                    ..
                }
            )
        })
        .unwrap();
    let panels = nodes.iter().filter(|node| node.parent().is_none()
        && matches!(node.visual(), UiVisual::Solid { color, .. } if color[..3] == NEUTRAL80.fill[..3] && color[3] < 255))
        .collect::<Vec<_>>();
    assert!(!panels.is_empty());
    for panel in panels {
        assert!(logo.bounds().max().y() < panel.bounds().min().y());
    }
    let text = nodes
        .iter()
        .filter_map(|node| match node.visual() {
            UiVisual::Text { layout, .. } => Some(
                layout
                    .glyphs()
                    .iter()
                    .map(|g| g.codepoint)
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect::<String>()
        .replace(' ', "");
    assert!(text.contains(&format!(
        "{}{}",
        launcher::PRODUCT_NAME,
        launcher::PRODUCT_VERSION
    )));
    assert!(text.contains(protocol::GAME_VERSION));
    assert!(text.contains(&format!(
        "Minecraft{}/Protocol{}",
        protocol::GAME_VERSION,
        protocol::PROTOCOL_VERSION
    )));
}

#[test]
fn compact_and_short_home_keep_all_actions_reachable() {
    let view = view();
    for size in [[480.0, 640.0], [480.0, 340.0], [960.0, 340.0]] {
        let mut preview = None;
        let mut targets = Vec::new();
        let (scrolls, _, _) = paint(HashMap::new(), |c| {
            c.capture_focus = true;
            preview = draw(c, &view, size, None).unwrap();
            targets = c.focus_hits.clone();
        });
        assert!(preview.is_none(), "short screens prioritize usable actions");
        assert!(scrolls.is_empty(), "home actions fit without scrolling");
        for action in [
            MenuAction::Navigate(MenuScreen::Play),
            MenuAction::Navigate(MenuScreen::Servers),
            MenuAction::Navigate(MenuScreen::Settings),
            MenuAction::Navigate(MenuScreen::Social),
            MenuAction::Navigate(MenuScreen::DressingRoom),
            MenuAction::OpenAccounts,
            MenuAction::Navigate(MenuScreen::Friends),
            MenuAction::Navigate(MenuScreen::Inbox),
            MenuAction::OpenExitDialog,
        ] {
            let target = targets
                .iter()
                .find(|(found, _)| *found == action)
                .unwrap()
                .1;
            let (_, hits, _) = paint(HashMap::new(), |c| {
                draw(c, &view, size, None).unwrap();
            });
            let bounds = hits
                .iter()
                .find(|(found, _)| *found == action)
                .unwrap_or_else(|| panic!("missing {action:?} at {size:?}; hits: {hits:?}"))
                .1;
            assert_eq!(bounds, target, "{action:?} must be fully visible");
            assert!(bounds.min().y() >= 0.0 && bounds.max().y() <= size[1]);
            assert!(bounds.min().x() >= 0.0 && bounds.max().x() <= size[0]);
            for (i, (_, a)) in hits.iter().enumerate() {
                for (_, b) in &hits[i + 1..] {
                    assert!(
                        a.max().x() <= b.min().x()
                            || b.max().x() <= a.min().x()
                            || a.max().y() <= b.min().y()
                            || b.max().y() <= a.min().y()
                    );
                }
            }
        }
    }
}

/// The Social badge counts the invites and worlds its drawer offers, not the raw cached lists.
#[test]
fn social_badge_counts_only_the_drawers_invites_and_joinable_worlds() {
    let mut view = view();
    view.friends = ["7", "7", "", "bad", "+8", "9"]
        .into_iter()
        .map(|xuid| launcher::menu::MenuFriendCard {
            gamertag: "Host".into(),
            world_name: "World".into(),
            members: String::new(),
            xuid: xuid.into(),
            max_members: 0,
            destination: Default::default(),
        })
        .collect();
    let badge = |view: &MenuView| {
        let (_, hits, nodes) = paint(HashMap::new(), |c| {
            draw(c, view, [1280.0, 720.0], None).unwrap();
        });
        let social = MenuAction::Navigate(MenuScreen::Friends);
        let bounds = hits.iter().find(|(found, _)| *found == social).unwrap().1;
        crate::destructive_tests::label(&nodes, bounds)
    };
    assert_eq!(view.joinable_friend_worlds().count(), 2);
    assert_eq!(badge(&view), "Social(2)");
    std::sync::Arc::make_mut(&mut view.social).invites =
        vec![launcher::menu::social::WorldInvite {
            id: 1,
            gamertag: "Sender".into(),
            xuid: String::new(),
            expires: None,
        }];
    assert_eq!(badge(&view), "Social(3)");
    view.friend_query = "nobody".into();
    assert_eq!(badge(&view), "Social(3)", "a left-over search hides none");
    view.auth_state = launcher::menu::auth::AuthState::Failed("Sign in again.".into());
    assert_eq!(badge(&view), "Social");
}

#[test]
fn signed_out_home_has_a_direct_sign_in_action() {
    let mut view = view();
    view.auth_state = launcher::menu::auth::AuthState::SignedOut;
    let (_, hits, _) = paint(HashMap::new(), |c| {
        draw(c, &view, [1280.0, 720.0], None).unwrap();
    });
    assert!(
        hits.iter()
            .any(|(action, _)| *action == MenuAction::StartSignIn)
    );
    let signin = hits
        .iter()
        .find(|(action, _)| *action == MenuAction::StartSignIn)
        .unwrap()
        .1;
    let wardrobe = hits
        .iter()
        .find(|(action, _)| *action == MenuAction::Navigate(MenuScreen::DressingRoom))
        .unwrap()
        .1;
    let friends = hits
        .iter()
        .find(|(action, _)| *action == MenuAction::Navigate(MenuScreen::Friends))
        .unwrap()
        .1;
    assert!(signin.min().y() > wardrobe.max().y());
    assert_eq!(signin.min().y(), friends.min().y());
    assert!(
        hits.iter()
            .any(|(action, _)| *action == MenuAction::Navigate(MenuScreen::Play))
    );

    view.feeds
        .accounts
        .push(launcher::accounts::AccountProfile {
            id: "1".into(),
            gamertag: "Saved player".into(),
            picture_path: None,
        });
    let (_, saved_hits, _) = paint(HashMap::new(), |c| {
        draw(c, &view, [1280.0, 720.0], None).unwrap();
    });
    assert!(
        saved_hits
            .iter()
            .any(|(action, _)| *action == MenuAction::OpenAccounts)
    );
}

#[test]
fn update_ready_notice_leaves_quit_and_play_reachable() {
    let mut view = view();
    view.updates.ready = Some(launcher::menu::updates::Ready {
        release: update_manifest::build::Build {
            version: "2.0.0".into(),
            number: 2,
            channel: Some(update_manifest::channel::Channel::Beta),
        },
        switching: false,
        writable: true,
        protocol_required: false,
    });
    let (_, hits, nodes) = paint(HashMap::new(), |canvas| {
        draw(canvas, &view, [1280.0, 720.0], None).unwrap();
    });
    assert!(
        hits.iter()
            .any(|(action, _)| *action == MenuAction::OpenExitDialog)
    );
    assert!(
        hits.iter()
            .any(|(action, _)| *action == MenuAction::Navigate(MenuScreen::Play))
    );
    let text = nodes
        .iter()
        .filter_map(|node| match node.visual() {
            UiVisual::Text { layout, .. } => Some(
                layout
                    .glyphs()
                    .iter()
                    .map(|glyph| glyph.codepoint)
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect::<String>()
        .replace(' ', "");
    assert!(text.contains("Updateavailable"));
    assert!(
        hits.iter()
            .any(|(action, _)| *action
                == MenuAction::Update(launcher::menu::updates::Action::Restart))
    );
    assert!(
        !hits.iter().any(
            |(action, _)| *action == MenuAction::Update(launcher::menu::updates::Action::Later)
        )
    );
}

#[test]
fn idle_realms_action_paints_the_same_button_face_as_servers() {
    let view = view();
    let (_, hits, nodes) = paint(HashMap::new(), |c| {
        draw(c, &view, [1280.0, 720.0], None).unwrap();
    });
    let visible_fills = |action| {
        let area = hits.iter().find(|(found, _)| *found == action).unwrap().1;
        let mut fills = nodes
            .iter()
            .filter_map(|node| match node.visual() {
                UiVisual::Solid { color, .. } if color[3] > 0 => {
                    let [x, y] = screen_origin(&nodes, node);
                    let inside = x >= area.min().x() - 0.5
                        && y >= area.min().y() - 0.5
                        && x + node.bounds().width() <= area.max().x() + 0.5
                        && y + node.bounds().height() <= area.max().y() + 0.5;
                    inside.then_some(*color)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        fills.sort_unstable();
        fills.dedup();
        fills
    };
    let servers = visible_fills(MenuAction::Navigate(MenuScreen::Servers));
    assert!(!servers.is_empty());
    assert_eq!(
        visible_fills(MenuAction::Navigate(MenuScreen::Social)),
        servers
    );
}
