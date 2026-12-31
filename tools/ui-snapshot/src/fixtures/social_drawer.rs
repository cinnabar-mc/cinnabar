//! The Cinnabar Social drawer with anonymous friends.

use super::{Arc, Fixture, GUI_SCALE, MenuScreen, MenuView, SIZE, State};
use launcher::menu::{
    MenuFriendCard,
    auth::AuthState,
    invite::Friend,
    social::{FeedStatus, SocialState, WorldInvite},
};

fn drawer(worlds: Vec<MenuFriendCard>, social: SocialState) -> MenuView {
    let mut view = MenuView::new(true, "Player".into());
    view.screen = MenuScreen::Friends;
    view.auth_state = AuthState::Authenticated;
    view.friends = worlds.into();
    view.social = Arc::new(social);
    view
}

fn world() -> MenuFriendCard {
    MenuFriendCard {
        gamertag: "RiverBuilder".into(),
        world_name: "Cliffside survival".into(),
        members: "3/8 players".into(),
        xuid: "1".into(),
        max_members: 8,
        destination: Default::default(),
    }
}

/// Three online and four offline friends, two of them without a gamerpic.
fn people() -> Vec<Friend> {
    [
        ("1", "RiverBuilder", true, true),
        ("2", "AmberFox", true, true),
        ("3", "CopperKite", true, false),
        ("4", "BirchHollow", false, true),
        ("5", "LanternMoth", false, true),
        ("6", "PebbleScout", false, false),
        ("7", "TallGrassTom", false, true),
    ]
    .map(|(xuid, gamertag, online, picture)| Friend {
        xuid: xuid.into(),
        gamertag: gamertag.into(),
        online,
        picture_path: if picture {
            format!("gamerpic-{xuid}")
        } else {
            String::new()
        },
    })
    .into()
}

fn listed(worlds_status: FeedStatus) -> SocialState {
    SocialState {
        worlds_status,
        people_status: FeedStatus::Ready,
        people: people(),
        invites: Vec::new(),
    }
}

/// Invites from a friend with a gamerpic and from a player without one.
fn invites() -> Vec<WorldInvite> {
    [(1, "AmberFox", "2"), (2, "MapleHarbor", "")]
        .map(|(id, gamertag, xuid)| WorldInvite {
            id,
            gamertag: gamertag.into(),
            xuid: xuid.into(),
            expires: None,
        })
        .into()
}

pub(super) const STATES: &[State] = &[
    State {
        name: "cinnabar-social-hosting",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = drawer(vec![world()], listed(FeedStatus::Ready));
            view.over_world = true;
            view.hosting = true;
            Fixture::Menu(Box::new(view))
        },
    },
    State {
        name: "cinnabar-social-world-invites",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut social = listed(FeedStatus::Ready);
            social.invites = invites();
            let mut view = drawer(vec![world()], social);
            view.over_world = true;
            view.hosting = true;
            Fixture::Menu(Box::new(view))
        },
    },
    State {
        name: "cinnabar-social-pause-invites",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut social = listed(FeedStatus::Ready);
            social.invites = invites();
            let mut view = drawer(vec![world()], social);
            view.screen = MenuScreen::Pause;
            view.over_world = true;
            Fixture::Menu(Box::new(view))
        },
    },
    State {
        name: "cinnabar-social-friends",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || Fixture::Menu(Box::new(drawer(Vec::new(), listed(FeedStatus::Ready)))),
    },
    State {
        name: "cinnabar-social-worlds-failed",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || Fixture::Menu(Box::new(drawer(vec![world()], listed(FeedStatus::Failed)))),
    },
    State {
        name: "cinnabar-social-loading",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || Fixture::Menu(Box::new(drawer(Vec::new(), SocialState::default()))),
    },
];
