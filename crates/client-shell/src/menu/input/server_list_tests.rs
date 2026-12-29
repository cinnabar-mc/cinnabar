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

/// The painted Servers tab with more saved servers than fit, then one featured server.
fn fixture() -> (App, Entity) {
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
fn a_swipe_from_a_section_header_scrolls_the_list_without_toggling_or_moving_it() {
    let (mut app, window) = fixture();
    let first = MenuAction::SelectServer(ServerRow::new(ServerGroup::Saved, 4));
    let before = bounds(&app, first).unwrap();
    let start = label(&app, ServerGroup::Saved);
    touch(&mut app, window, start, TouchPhase::Started);
    for moved in [40.0, 80.0] {
        touch(&mut app, window, start - Vec2::Y * moved, TouchPhase::Moved);
    }
    touch(&mut app, window, start - Vec2::Y * 80.0, TouchPhase::Ended);
    let after = bounds(&app, first).unwrap();
    assert!(
        after.min().y() < before.min().y() - 40.0,
        "{before:?} -> {after:?}"
    );
    assert!(!collapsed(&app, ServerGroup::Saved));
    assert_eq!(listed(&app), [ServerGroup::Saved, ServerGroup::Featured]);
}

#[test]
fn tapping_a_section_header_toggles_it_and_dragging_its_grip_moves_it() {
    let (mut app, window) = fixture();
    let tap = label(&app, ServerGroup::Saved);
    touch(&mut app, window, tap, TouchPhase::Started);
    assert!(
        !collapsed(&app, ServerGroup::Saved),
        "a tap acts on release"
    );
    touch(&mut app, window, tap, TouchPhase::Ended);
    assert!(collapsed(&app, ServerGroup::Saved));

    let grabbed = bounds(&app, header(ServerGroup::Saved)).unwrap();
    let below = bounds(&app, header(ServerGroup::Featured)).unwrap();
    // The grip sits just left of the chevron at the header's right end.
    let grip = Vec2::new(grabbed.max().x() - 40.0, label(&app, ServerGroup::Saved).y);
    let drop = Vec2::new(grip.x, below.max().y() + 20.0);
    touch(&mut app, window, grip, TouchPhase::Started);
    touch(&mut app, window, drop, TouchPhase::Moved);
    touch(&mut app, window, drop, TouchPhase::Ended);
    assert_eq!(listed(&app), [ServerGroup::Featured, ServerGroup::Saved]);
    assert!(collapsed(&app, ServerGroup::Saved), "a drag never toggles");
}
