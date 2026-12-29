//! Fingers on the server list's section headers, through the live menu input system.

use bevy::{
    input::touch::{TouchInput, TouchPhase, touch_screen_input_system},
    prelude::*,
    window::WindowResolution,
};
use client_ui::ui_runtime::UiRuntime;
use launcher::menu::server_list::{ServerListAction, ServerRow};
use launcher::menu::settings_options::SettingId;
use launcher::menu::{MenuAction, MenuScreen, MenuServerCard};
use ui::DpiScale;

use super::*;
use crate::menu::ServerGroup;

const PHYSICAL: [u32; 2] = [1280, 720];

fn header(group: ServerGroup) -> MenuAction {
    MenuAction::ServerList(ServerListAction::Toggle(group))
}

/// No insets, then a display whose cutout pushes the menu right and down.
fn safe_areas() -> [ui::SafeArea; 2] {
    [[0.0; 4], [60.0, 12.0, 0.0, 0.0]]
        .map(|[left, top, right, bottom]| ui::SafeArea::new(left, top, right, bottom).unwrap())
}

/// The painted Servers tab with more saved servers than fit, then one featured server.
fn fixture(safe_area: ui::SafeArea) -> (App, Entity) {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.set_named_option(SettingId::ScreenAnimations, 0);
    menu.catalog.servers = (0..30)
        .map(|index| launcher::menu::SavedServer {
            name: format!("Server {index}"),
            address: format!("127.0.0.{index}:19132"),
            favorite: false,
            last_joined_unix: 0,
        })
        .collect();
    menu.catalog.featured = vec![MenuServerCard {
        name: "Featured".into(),
        address: "featured.test:19132".into(),
        caption: String::new(),
        image_path: String::new(),
        icon: None,
    }]
    .into();
    menu.activate(MenuAction::Navigate(MenuScreen::Servers));
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_message::<KeyboardInput>()
        .add_message::<MouseButtonInput>()
        .add_message::<TouchInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<Touches>()
        .init_resource::<MenuClipboard>()
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .insert_resource(menu)
        .insert_resource(UiPresentationResource(Box::new(
            client_ui::test_support::mini_engine_presentation(),
        )))
        .add_systems(PreUpdate, touch_screen_input_system)
        .add_systems(Update, drive_menu_input);
    let window = app
        .world_mut()
        .spawn((
            Window {
                focused: true,
                resolution: WindowResolution::new(PHYSICAL[0], PHYSICAL[1]),
                ..Default::default()
            },
            CursorOptions::default(),
            PrimaryWindow,
        ))
        .id();
    app.world_mut()
        .resource_mut::<UiPresentationResource>()
        .set_safe_area(safe_area);
    draw(&mut app);
    (app, window)
}

fn draw(app: &mut App) {
    let view = app.world().resource::<MenuRuntime>().view();
    app.world_mut()
        .resource_scope(|world, mut presentation: Mut<UiPresentationResource>| {
            presentation.set_menu_view(Some(view));
            presentation
                .build(
                    world.resource::<client_state::PlayerRuntime>(),
                    &UiRuntime::new(1),
                    0,
                    PHYSICAL,
                    DpiScale::new(1.0).unwrap(),
                )
                .unwrap();
        });
}

fn touch(app: &mut App, window: Entity, position: Vec2, phase: TouchPhase) {
    app.world_mut().write_message(TouchInput {
        phase,
        position,
        window,
        force: None,
        id: 7,
    });
    app.update();
    draw(app);
}

fn bounds(app: &App, action: MenuAction) -> Option<ui::UiRect> {
    app.world()
        .resource::<UiPresentationResource>()
        .menu_action_bounds(action)
}

/// The left part of `group`'s header, away from its grip.
fn label(app: &App, group: ServerGroup) -> Vec2 {
    let header = bounds(app, header(group)).unwrap();
    Vec2::new(
        header.min().x() + 20.0,
        (header.min().y() + header.max().y()) * 0.5,
    )
}

/// The centres of the grip and of the chevron right of it in `group`'s header.
fn tools(app: &App, group: ServerGroup) -> [Vec2; 2] {
    let header = bounds(app, header(group)).unwrap();
    let rem = header.height() / 3.2;
    [4.2, 2.2].map(|right| Vec2::new(header.max().x() - right * rem, label(app, group).y))
}

fn listed(app: &App) -> Vec<ServerGroup> {
    let menu = app.world().resource::<MenuRuntime>();
    let preferences = menu.preferences.settings_options.server_list();
    menu.catalog.server_rows().listed_groups(preferences)
}

fn collapsed(app: &App, group: ServerGroup) -> bool {
    app.world()
        .resource::<MenuRuntime>()
        .preferences
        .settings_options
        .server_list()
        .collapsed(group)
}

#[test]
fn a_swipe_off_the_grip_scrolls_the_list_without_toggling_or_moving_a_section() {
    for safe_area in safe_areas() {
        let (app, _) = fixture(safe_area);
        let [grip, chevron] = tools(&app, ServerGroup::Saved);
        // Window coordinates taken for menu ones would place this finger on the grip.
        let inset = Vec2::new(safe_area.left().max(40.0), safe_area.top());
        for start in [label(&app, ServerGroup::Saved), chevron, grip - inset] {
            let (mut app, window) = fixture(safe_area);
            let row = MenuAction::SelectServer(ServerRow::new(ServerGroup::Saved, 4));
            let before = bounds(&app, row).unwrap();
            touch(&mut app, window, start, TouchPhase::Started);
            for moved in [40.0, 80.0] {
                touch(&mut app, window, start - Vec2::Y * moved, TouchPhase::Moved);
            }
            touch(&mut app, window, start - Vec2::Y * 80.0, TouchPhase::Ended);
            let after = bounds(&app, row).unwrap();
            assert!(
                after.min().y() < before.min().y() - 40.0,
                "{safe_area:?} from {start}: {before:?} -> {after:?}"
            );
            assert!(!collapsed(&app, ServerGroup::Saved));
            assert_eq!(listed(&app), [ServerGroup::Saved, ServerGroup::Featured]);
        }
    }
}

#[test]
fn tapping_a_section_header_toggles_it_and_dragging_its_grip_moves_it() {
    for safe_area in safe_areas() {
        let (mut app, window) = fixture(safe_area);
        let tap = label(&app, ServerGroup::Saved);
        touch(&mut app, window, tap, TouchPhase::Started);
        assert!(
            !collapsed(&app, ServerGroup::Saved),
            "a tap acts on release"
        );
        touch(&mut app, window, tap, TouchPhase::Ended);
        assert!(collapsed(&app, ServerGroup::Saved));

        let [grip, _] = tools(&app, ServerGroup::Saved);
        let below = bounds(&app, header(ServerGroup::Featured)).unwrap();
        let drop = Vec2::new(grip.x, below.max().y() + 20.0);
        touch(&mut app, window, grip, TouchPhase::Started);
        touch(&mut app, window, drop, TouchPhase::Moved);
        touch(&mut app, window, drop, TouchPhase::Ended);
        assert_eq!(
            listed(&app),
            [ServerGroup::Featured, ServerGroup::Saved],
            "{safe_area:?}"
        );
        assert!(collapsed(&app, ServerGroup::Saved), "a drag never toggles");
    }
}
