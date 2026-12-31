//! Small in-memory fixtures for overflow and scrolling review regressions.
use super::paint::Canvas;
use launcher::graphics_backend::Platform;
use launcher::menu::{InboxItem, LocalWorldCard, MenuFriendCard, MenuLanCard, MenuRealmCard};
use std::collections::HashMap;
use std::sync::Arc;
use ui_engine::scroll::ScrollArea;
use ui_engine::test_support::fixture_font;
use {
    super::*,
    launcher::menu::{MenuAction, MenuView},
};

/// Draws one route without installed carriers or texture files.
pub(super) fn paint(
    offsets: HashMap<String, f32>,
    draw: impl FnOnce(&mut Canvas<'_>),
) -> (Vec<ScrollArea>, Vec<(MenuAction, UiRect)>, Vec<UiNode>) {
    let (mut nodes, mut next, mut layouts) =
        (Vec::new(), 1, ui::TextLayoutCache::new(128, 1024 * 1024));
    let font = fixture_font();
    let metrics = TextMetrics::for_viewport([1280, 720], ui::DpiScale::new(1.0).unwrap(), Some(2));
    let mut canvas = Canvas::new(&mut nodes, &mut next, &mut layouts, &font, metrics, 0, None);
    canvas.offsets = offsets;
    draw(&mut canvas);
    let (scrolls, hits) = (canvas.scrolls, canvas.hits);
    (scrolls, hits, nodes)
}

/// Makes enough friends to overflow either list.
fn friends_view() -> MenuView {
    let mut view = launcher::menu::MenuView::new(true, "Test".into());
    view.friends = (0..40)
        .map(|index| MenuFriendCard {
            gamertag: format!("Friend {index}"),
            world_name: "World".into(),
            members: "1/8".into(),
            xuid: index.to_string(),
            max_members: 8,
        })
        .collect();
    view
}

#[test]
fn android_keeps_picker_actions_for_resources_and_mods() {
    use launcher::menu::settings_sections::SettingSection;

    for (section, import) in [
        (
            SettingSection::GlobalTexturePack,
            MenuAction::GlobalResources(launcher::global_resources::Action::Import),
        ),
        (
            SettingSection::Mods,
            MenuAction::Mods(launcher::mods::Action::Import),
        ),
    ] {
        let mut view = crate::test_support::settings_view(section.definition().name);
        Arc::make_mut(&mut view.settings_options).set_platform(Platform::Android);
        let storage = Arc::make_mut(&mut view.storage);
        storage.accepts_file_drops = false;
        storage.opens_folders = false;
        let (_, hits, _) = paint(HashMap::new(), |canvas| {
            settings::draw(
                canvas,
                &view,
                [1280.0, 720.0],
                &|_| None,
                None,
                &mut Default::default(),
            )
            .unwrap();
        });
        assert!(hits.iter().any(|(action, _)| *action == import));
    }
}

#[test]
fn world_import_requires_a_file_picker() {
    use launcher::menu::LocalWorldAction;

    for (platform, can_import) in [(Platform::Android, true), (Platform::Ios, false)] {
        let mut view = MenuView::new(true, "Test".into());
        Arc::make_mut(&mut view.settings_options).set_platform(platform);
        let (_, hits, _) = paint(HashMap::new(), |canvas| {
            play::draw_tab(canvas, &view, [1280.0, 720.0], &HashMap::new(), 0).unwrap();
        });
        let has = |action| {
            hits.iter()
                .any(|(hit, _)| *hit == MenuAction::LocalWorld(action))
        };
        assert!(has(LocalWorldAction::BeginCreate));
        assert!(has(LocalWorldAction::OpenTemplates));
        assert_eq!(has(LocalWorldAction::Import), can_import, "{platform:?}");
    }
}

#[test]
fn wardrobe_imports_require_a_file_picker() {
    use launcher::dressing_room::{Action, DressingRoomSection, STARTER_SKIN_NAMES};

    for (platform, imported, imports) in [
        (Platform::Android, false, 2),
        (Platform::Ios, false, 0),
        (Platform::Ios, true, 0),
    ] {
        let mut view = crate::test_support::dressing_room_view(
            STARTER_SKIN_NAMES.len() + usize::from(imported),
        );
        Arc::make_mut(&mut view.settings_options).set_platform(platform);
        if imported {
            crate::test_support::add_capes(&mut view);
        }
        for (section, import, select) in [
            (
                DressingRoomSection::Skins,
                Action::Import,
                Action::Select(view.dressing_room.skins.len() - 1),
            ),
            (
                DressingRoomSection::Capes,
                Action::ImportCape,
                Action::SelectCape(view.dressing_room.capes.len().checked_sub(1)),
            ),
        ] {
            Arc::make_mut(&mut view.dressing_room).section = section;
            // Fit the toolbar and the empty collection's second import button.
            let (_, hits, _) = paint(HashMap::new(), |canvas| {
                dressing_room::draw(canvas, &view, [1280.0, 1600.0]).unwrap();
            });
            let count = |action| {
                hits.iter()
                    .filter(|(hit, _)| *hit == MenuAction::DressingRoom(action))
                    .count()
            };
            assert!(count(select) > 0);
            assert_eq!(count(import), imports, "{platform:?} {section:?}");
        }
    }
}

#[test]
fn review_friend_list_registers_its_full_scroll_extent() {
    let mut view = friends_view();
    view.auth_state = launcher::menu::auth::AuthState::Authenticated;
    let (scrolls, _, _) = paint(HashMap::new(), |c| {
        friends::draw(c, &view, [1280.0, 720.0]).unwrap()
    });
    let area = scrolls
        .iter()
        .find(|area| area.max > 0.0)
        .expect("overflow friends need a viewport");
    let (_, hits, _) = paint(HashMap::from([(area.key.clone(), area.max)]), |c| {
        friends::draw(c, &view, [1280.0, 720.0]).unwrap()
    });
    assert!(
        hits.iter()
            .any(|(action, _)| *action == MenuAction::JoinSocialFriend(39))
    );
}

#[test]
fn review_inbox_list_registers_its_full_scroll_extent() {
    let mut view = friends_view();
    view.feeds.home.inbox = (0..40)
        .map(|index| InboxItem {
            header: index.to_string(),
            body: "Message".into(),
            category: "News".into(),
            unread: index < 20,
            ..Default::default()
        })
        .collect();
    let (scrolls, _, _) = paint(HashMap::new(), |c| {
        inbox::draw(c, &view, [1280.0, 720.0], &|_| None).unwrap()
    });
    assert!(scrolls.iter().any(|area| area.max > 0.0));
}

#[test]
fn review_world_list_reveals_the_last_entry() {
    let view = friends_view();
    let (scrolls, _, _) = paint(HashMap::new(), |c| {
        play::draw(c, &view, [1280.0, 720.0], &HashMap::new()).unwrap()
    });
    let area = scrolls
        .iter()
        .find(|area| area.max > 0.0)
        .expect("overflow worlds need a viewport");
    let (_, hits, _) = paint(HashMap::from([(area.key.clone(), area.max)]), |c| {
        play::draw(c, &view, [1280.0, 720.0], &HashMap::new()).unwrap()
    });
    assert!(
        hits.iter()
            .any(|(action, _)| *action == MenuAction::PlayFriend(39))
    );
}

/// LAN worlds list between friends' worlds and local worlds, each row joining its own world.
#[test]
fn review_lan_worlds_list_after_friends_and_before_local_worlds() {
    let mut view = MenuView::new(true, "Test".into());
    view.friends = vec![MenuFriendCard {
        gamertag: "Friend".into(),
        world_name: "Shared".into(),
        members: "1/8 players".into(),
        xuid: "1".into(),
        max_members: 8,
    }]
    .into();
    view.lan_worlds = vec![MenuLanCard {
        level_name: "LAN World".into(),
        server_name: "Host".into(),
        game_mode: "Creative".into(),
        hardcore: false,
        players: "1/8 players".into(),
        address: "lan/12345".into(),
    }]
    .into();
    view.local_worlds = vec![LocalWorldCard {
        name: "Mine".into(),
        game_mode: "Survival".into(),
        world_type: String::new(),
        server: String::new(),
        date: String::new(),
        size: String::new(),
        thumbnail: None,
    }]
    .into();
    let (_, hits, _) = paint(HashMap::new(), |c| {
        play::draw(c, &view, [1280.0, 720.0], &HashMap::new()).unwrap()
    });
    let top = |wanted: MenuAction| {
        hits.iter()
            .find(|(action, _)| *action == wanted)
            .map(|(_, rect)| rect.min().y())
            .unwrap_or_else(|| panic!("{wanted:?} has no row"))
    };
    let (friend, lan, local) = (
        top(MenuAction::PlayFriend(0)),
        top(MenuAction::PlayLan(0)),
        top(MenuAction::PlayLocalWorld(0)),
    );
    assert!(
        friend < lan && lan < local,
        "rows at {friend}, {lan}, {local}"
    );
}

#[test]
fn review_realm_list_reveals_the_last_entry() {
    let mut view = friends_view();
    view.realms = (0..40)
        .map(|index| MenuRealmCard {
            name: index.to_string(),
            state: "OPEN".into(),
            target: String::new(),
            address: String::new(),
            owner: "Test".into(),
            online_players: 0,
            max_players: 10,
            days_left: 1,
            expired: false,
            member: false,
        })
        .collect();
    let render = |c: &mut Canvas<'_>| {
        let grid = grid::Grid::new(c.r(1.0), 1280.0);
        play_realms::draw(c, &view, &grid, [0.0, 100.0, 1280.0, 700.0]).unwrap();
    };
    let (scrolls, _, _) = paint(HashMap::new(), render);
    let area = scrolls
        .iter()
        .find(|area| area.max > 0.0)
        .expect("overflow realms need a viewport");
    let (_, hits, _) = paint(HashMap::from([(area.key.clone(), area.max)]), render);
    assert!(
        hits.iter()
            .any(|(action, _)| *action == MenuAction::SelectRealm(39))
    );
}

#[test]
fn review_short_profile_is_scrollable() {
    let mut view = launcher::menu::MenuView::new(true, "Test".into());
    view.auth_state = launcher::menu::auth::AuthState::Authenticated;
    view.feeds.profile.loaded = true;
    let (scrolls, _, _) = paint(HashMap::new(), |c| {
        let size = [c.r(60.0), c.r(40.0)];
        profile::draw(c, &view, size, None, &HashMap::new()).unwrap();
    });
    assert!(
        scrolls.iter().any(|area| area.max > 0.0),
        "narrow profile needs scrolling"
    );
}

#[test]
fn review_short_world_settings_are_scrollable() {
    let mut view = launcher::menu::MenuView::new(true, "Test".into());
    use bridge::{Backend, GameMode};
    use launcher::local_worlds::world::{Difficulty, Generator, World};
    let mut worlds = launcher::local_worlds::WorldsMenu::default();
    worlds.apply(launcher::local_worlds::Event::Listed(vec![World {
        options: Default::default(),
        id: "test".into(),
        name: "World".into(),
        game_mode: GameMode::Survival,
        generator: Generator::Flat,
        difficulty: Difficulty::Normal,
        backend: Backend::LegacyDragonfly,
        seed: 1,
        created_unix: 0,
        last_played_unix: 0,
        options_unavailable: false,
        size_bytes: 0,
    }]));
    worlds.update(launcher::local_worlds::Input::BeginEdit(0));
    view.local = worlds.view();
    let (scrolls, _, _) = paint(HashMap::new(), |c| {
        world_settings::draw(
            c,
            &view,
            [1280.0, 300.0],
            launcher::local_worlds::Screen::Edit,
        )
        .unwrap()
    });
    assert!(
        scrolls.iter().any(|area| area.max > 0.0),
        "short world settings need scrolling"
    );
}
