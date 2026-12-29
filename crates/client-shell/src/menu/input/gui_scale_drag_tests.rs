use bevy::{
    input::touch::{TouchInput, TouchPhase, touch_screen_input_system},
    prelude::*,
    window::WindowResolution,
};
use launcher::menu::settings_options::SettingId;
use ui::{DpiScale, GuiScaleModifier, GuiScalePercent, UiRect};

use super::*;
use client_ui::ui_runtime::UiRuntime;
use {
    crate::settings_runtime::gui_scale::apply_gui_scale_setting,
    client_ui::test_support::engine_presentation,
    launcher::menu::{MenuAction, MenuScreen},
};

const PHYSICAL: [u32; 2] = [1920, 1080];

#[test]
fn option_slider_drag_keeps_capture_outside_track_and_releases() {
    let presentation = client_ui::test_support::mini_engine_presentation();
    check_option_slider_drag(presentation);
}

#[test]
fn installed_audio_slider_drag_keeps_capture_outside_track_and_releases() {
    let Some(presentation) = engine_presentation() else {
        eprintln!(
            "skipping installed_audio_slider_drag_keeps_capture_outside_track_and_releases: missing installed UI carrier; make assets"
        );
        return;
    };
    check_option_slider_drag(presentation);
}

fn check_option_slider_drag(presentation: UiPresentationRuntime) {
    use client_ui::test_support::{menu_hit_targets, settings_section_index};

    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    menu.activate(MenuAction::SettingsSection(
        settings_section_index("sound_forced_index").unwrap(),
    ));
    let index = launcher::menu::settings_options::SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == SettingId::MainVolume)
        .unwrap() as u16;
    menu.set_option(index, 50);
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_message::<KeyboardInput>()
        .add_message::<MouseButtonInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<Touches>()
        .init_resource::<MenuClipboard>()
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .insert_resource(menu)
        .insert_resource(UiPresentationResource(Box::new(presentation)))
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
    let view = app.world().resource::<MenuRuntime>().view();
    let player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let presentation = &mut *app.world_mut().resource_mut::<UiPresentationResource>();
    presentation.set_menu_view(Some(view));
    presentation
        .build(
            &player,
            &UiRuntime::new(1),
            0,
            PHYSICAL,
            DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    let middle = menu_hit_targets(presentation)
        .iter()
        .find_map(|(action, bounds)| {
            (*action == MenuAction::SettingsOption(index, 50)).then_some(Vec2::new(
                (bounds.min().x() + bounds.max().x()) * 0.5,
                (bounds.min().y() + bounds.max().y()) * 0.5,
            ))
        })
        .expect("rendered volume slider midpoint");
    let music_index = launcher::menu::settings_options::SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == SettingId::MusicVolume)
        .unwrap() as u16;
    let music_point = menu_hit_targets(presentation)
        .iter()
        .find_map(|(action, bounds)| {
            (*action == MenuAction::SettingsOption(music_index, 25)).then_some(Vec2::new(
                (bounds.min().x() + bounds.max().x()) * 0.5,
                (bounds.min().y() + bounds.max().y()) * 0.5,
            ))
        })
        .expect("rendered second slider quarter point");
    let music = app
        .world()
        .resource::<MenuRuntime>()
        .preferences
        .settings_options
        .value(SettingId::MusicVolume);
    let initial = app
        .world()
        .resource::<MenuRuntime>()
        .preferences
        .settings_options
        .value(SettingId::MainVolume);
    pointer(&mut app, window, Vec2::ZERO, Some(ButtonState::Pressed));
    pointer(&mut app, window, middle, None);
    assert_eq!(
        app.world()
            .resource::<MenuRuntime>()
            .preferences
            .settings_options
            .value(SettingId::MainVolume),
        initial,
        "pressing outside the slider cannot capture it by moving over it"
    );
    pointer(&mut app, window, music_point, None);
    let options = &app
        .world()
        .resource::<MenuRuntime>()
        .preferences
        .settings_options;
    assert_eq!(
        (
            options.value(SettingId::MainVolume),
            options.value(SettingId::MusicVolume)
        ),
        (initial, music),
        "a held outside press stays uncaptured over values that differ from the current ones"
    );
    pointer(&mut app, window, middle, Some(ButtonState::Released));
    pointer(&mut app, window, middle, Some(ButtonState::Pressed));
    assert_eq!(
        app.world()
            .resource::<MenuRuntime>()
            .preferences
            .settings_options
            .value(SettingId::MainVolume),
        50
    );
    pointer(&mut app, window, music_point, None);
    assert_eq!(
        app.world()
            .resource::<MenuRuntime>()
            .preferences
            .settings_options
            .value(SettingId::MainVolume),
        25,
        "dragging over another slider keeps updating the captured slider"
    );
    assert_eq!(
        app.world()
            .resource::<MenuRuntime>()
            .preferences
            .settings_options
            .value(SettingId::MusicVolume),
        music
    );
    pointer(&mut app, window, Vec2::ZERO, None);
    assert_eq!(
        app.world()
            .resource::<MenuRuntime>()
            .preferences
            .settings_options
            .value(SettingId::MainVolume),
        0,
        "held drag leaves the track vertically and clamps to its left end"
    );
    pointer(
        &mut app,
        window,
        Vec2::new(PHYSICAL[0] as f32 - 1.0, PHYSICAL[1] as f32 - 1.0),
        None,
    );
    assert_eq!(
        app.world()
            .resource::<MenuRuntime>()
            .preferences
            .settings_options
            .value(SettingId::MainVolume),
        100
    );
    assert_eq!(
        app.world()
            .resource::<MenuRuntime>()
            .preferences
            .settings_options
            .value(SettingId::MusicVolume),
        music
    );
    pointer(&mut app, window, middle, Some(ButtonState::Released));
    pointer(&mut app, window, Vec2::ZERO, None);
    assert_eq!(
        app.world()
            .resource::<MenuRuntime>()
            .preferences
            .settings_options
            .value(SettingId::MainVolume),
        100,
        "release prevents subsequent pointer movement from changing volume"
    );
}

fn frame(app: &mut App, action: MenuAction) -> UiRect {
    let view = app.world().resource::<MenuRuntime>().view();
    app.world_mut()
        .resource_scope(|world, mut presentation: Mut<UiPresentationResource>| {
            presentation.set_menu_view(Some(view));
            let pane = UiPoint::new(PHYSICAL[0] as f32 * 0.75, PHYSICAL[1] as f32 * 0.6).unwrap();
            for tick in 0..32_u64 {
                presentation
                    .build(
                        world.resource::<client_state::PlayerRuntime>(),
                        &UiRuntime::new(1),
                        tick * 250,
                        PHYSICAL,
                        DpiScale::new(1.0).unwrap(),
                    )
                    .unwrap();
                if let Some(bounds) = presentation.menu_action_bounds(action) {
                    return bounds;
                }
                assert!(presentation.scroll_menu(pane, -20.0, false));
            }
            panic!("the native GUI-scale option enters the viewport after scrolling");
        })
}

fn pointer(app: &mut App, window: Entity, position: Vec2, event: Option<ButtonState>) {
    app.world_mut()
        .entity_mut(window)
        .get_mut::<Window>()
        .unwrap()
        .set_cursor_position(Some(position));
    if let Some(state) = event {
        app.world_mut().write_message(MouseButtonInput {
            button: MouseButton::Left,
            state,
            window,
        });
        let mut buttons = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
        match state {
            ButtonState::Pressed => buttons.press(MouseButton::Left),
            ButtonState::Released => buttons.release(MouseButton::Left),
        }
    }
    app.update();
}

/// Finds a usable slider press through the same public hit test as pointer input.
fn settings_slider_point(presentation: &UiPresentationRuntime, index: u16) -> Option<Vec2> {
    (0..PHYSICAL[1]).step_by(8).find_map(|y| {
        (0..PHYSICAL[0]).step_by(8).find_map(|x| {
            let point = UiPoint::new(x as f32, y as f32).unwrap();
            matches!(presentation.hit_test_menu(point), Some(MenuAction::SettingsOption(candidate, _)) if candidate == index)
                .then(|| presentation.settings_slider_thumb_contains(index, point))
                .filter(|on_thumb| *on_thumb)
                .map(|_| Vec2::new(x as f32, y as f32))
        })
    })
}

#[test]
fn settings_slider_drag_keeps_tracking_outside_hover_until_released() {
    let Some(presentation) = engine_presentation() else {
        eprintln!(
            "skipping settings_slider_drag_keeps_tracking_outside_hover_until_released: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let index = u16::try_from(
        launcher::menu::settings_options::SETTINGS_OPTIONS
            .iter()
            .position(|option| option.id == SettingId::FieldOfView)
            .unwrap(),
    )
    .unwrap();
    let definition = &launcher::menu::settings_options::SETTINGS_OPTIONS[usize::from(index)];
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_message::<KeyboardInput>()
        .add_message::<MouseButtonInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<Touches>()
        .init_resource::<MenuClipboard>()
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .insert_resource(menu)
        .insert_resource(UiPresentationResource(Box::new(presentation)))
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
    app.update();
    let middle =
        app.world_mut()
            .resource_scope(|world, mut presentation: Mut<UiPresentationResource>| {
                presentation.set_menu_view(Some(world.resource::<MenuRuntime>().view()));
                let build = |presentation: &mut UiPresentationRuntime, world: &World| {
                    presentation
                        .build(
                            world.resource::<client_state::PlayerRuntime>(),
                            &UiRuntime::new(1),
                            0,
                            PHYSICAL,
                            DpiScale::new(1.0).unwrap(),
                        )
                        .unwrap();
                };
                build(&mut presentation, world);
                let sections = presentation
                    .visible_menu_actions()
                    .filter(|action| matches!(action, MenuAction::SettingsSection(_)))
                    .collect::<Vec<_>>();
                for section in sections {
                    {
                        let mut menu = world.resource_mut::<MenuRuntime>();
                        menu.activate(section);
                        let value = menu.preferences.settings_options.get(usize::from(index));
                        menu.refresh_settings_focus([MenuAction::SettingsOption(index, value)]);
                    }
                    presentation.set_menu_view(Some(world.resource::<MenuRuntime>().view()));
                    build(&mut presentation, world);
                    if let Some(point) = settings_slider_point(&presentation, index) {
                        return point;
                    }
                }
                panic!("native settings category navigation exposes the field of view slider");
            });
    pointer(&mut app, window, middle, Some(ButtonState::Pressed));
    pointer(&mut app, window, Vec2::ZERO, None);
    assert_eq!(
        app.world()
            .resource::<MenuRuntime>()
            .preferences
            .settings_options
            .get(usize::from(index)),
        definition.min
    );
    pointer(
        &mut app,
        window,
        Vec2::new(PHYSICAL[0] as f32 - 1.0, PHYSICAL[1] as f32 - 1.0),
        None,
    );
    assert_eq!(
        app.world()
            .resource::<MenuRuntime>()
            .preferences
            .settings_options
            .get(usize::from(index)),
        definition.max
    );
    pointer(&mut app, window, Vec2::ZERO, Some(ButtonState::Released));
    pointer(&mut app, window, Vec2::ZERO, None);
    assert_eq!(
        app.world()
            .resource::<MenuRuntime>()
            .preferences
            .settings_options
            .get(usize::from(index)),
        definition.max
    );
}

/// Opens the real Accessibility pane and scrolls the scale slider into view.
fn scale_slider() -> (App, Entity, UiRect) {
    let mut menu = MenuRuntime::new(true, 4, "Player".into());
    menu.display.gui_scale = GuiScaleModifier::LegacyOffset(0);
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    menu.activate(MenuAction::SettingsSection(
        client_ui::test_support::settings_section_index("accessibility_forced_index").unwrap(),
    ));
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
        .add_systems(Update, (drive_menu_input, apply_gui_scale_setting).chain());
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
    app.update();

    let action = MenuAction::SettingsScale(GuiScalePercent::DEFAULT);
    frame(&mut app, action);
    let presentation = app.world().resource::<UiPresentationResource>();
    let start_track = presentation
        .gui_scale_slider_track()
        .expect("the painted GUI-scale slider");
    (app, window, start_track)
}

/// Sends a finger sample through the same input system as the window.
fn touch(app: &mut App, window: Entity, position: Vec2, phase: TouchPhase) {
    app.world_mut().write_message(TouchInput {
        window,
        phase,
        position,
        force: None,
        id: 7,
    });
    app.update();
}

/// Returns a point along the painted rail, including both thumb-centre endpoints.
fn rail(track: UiRect, fraction: f32) -> Vec2 {
    Vec2::new(
        track.min().x() + track.width() * fraction,
        (track.min().y() + track.max().y()) / 2.0,
    )
}

#[test]
fn gui_scale_vertical_swipe_scrolls_without_changing_the_setting() {
    let (mut app, window, track) = scale_slider();
    let start = rail(track, 0.25);
    let point = UiPoint::new(start.x, start.y).unwrap();
    let extent = |app: &App| {
        app.world()
            .resource::<UiPresentationResource>()
            .menu_scroll_extent(point)
            .unwrap()
    };
    let (before, max) = extent(&app);
    assert!(max > 0.0);
    let end = start + Vec2::new(4.0, if before < max / 2.0 { -80.0 } else { 80.0 });
    for (phase, position) in [
        (TouchPhase::Started, start),
        (TouchPhase::Moved, end),
        (TouchPhase::Ended, end),
    ] {
        touch(&mut app, window, position, phase);
        let menu = app.world().resource::<MenuRuntime>();
        assert_eq!(menu.gui_scale_modifier(), GuiScaleModifier::LegacyOffset(0));
        assert!(!menu.settings_slider_held());
    }
    assert_ne!(extent(&app).0, before);
}

#[test]
fn gui_scale_track_tap_selects_on_release() {
    let (mut app, window, track) = scale_slider();
    let point = rail(track, 0.25);
    touch(&mut app, window, point, TouchPhase::Started);
    assert!(!app.world().resource::<MenuRuntime>().settings_slider_held());
    touch(&mut app, window, point, TouchPhase::Ended);
    let menu = app.world().resource::<MenuRuntime>();
    assert_eq!(
        menu.view().gui_scale_percent,
        GuiScalePercent::from_fraction(0.25)
    );
    assert!(!menu.settings_slider_held());
}

#[test]
fn gui_scale_mouse_release_keeps_the_touch_drag() {
    let (mut app, window, track) = scale_slider();
    let thumb = rail(track, GuiScalePercent::DEFAULT.fraction());
    pointer(&mut app, window, thumb, Some(ButtonState::Pressed));
    touch(&mut app, window, thumb, TouchPhase::Started);
    pointer(
        &mut app,
        window,
        rail(track, 0.0),
        Some(ButtonState::Released),
    );
    let menu = app.world().resource::<MenuRuntime>();
    assert!(menu.settings_slider_held());
    assert_eq!(menu.view().gui_scale_percent, GuiScalePercent::DEFAULT);
    touch(&mut app, window, rail(track, 1.0), TouchPhase::Moved);
    touch(&mut app, window, rail(track, 1.0), TouchPhase::Ended);
    let menu = app.world().resource::<MenuRuntime>();
    assert_eq!(menu.view().gui_scale_percent.get(), GuiScalePercent::MAX);
    assert!(!menu.settings_slider_held());
}

#[test]
fn gui_scale_drag_survives_relayout_for_mouse_and_touch() {
    for mouse in [true, false] {
        let (mut app, window, start_track) = scale_slider();
        let presentation = app.world().resource::<UiPresentationResource>();
        let start_back_height = presentation
            .menu_action_bounds(MenuAction::AddBack)
            .unwrap()
            .height();
        let at = |fraction| rail(start_track, fraction);
        let send = |app: &mut App, position, phase| {
            if mouse {
                let event = match phase {
                    TouchPhase::Started => Some(ButtonState::Pressed),
                    TouchPhase::Ended | TouchPhase::Canceled => Some(ButtonState::Released),
                    TouchPhase::Moved => None,
                };
                pointer(app, window, position, event);
            } else {
                touch(app, window, position, phase);
            }
        };

        let mut millis = 10_000;
        for (phase, fraction, expected) in [
            (TouchPhase::Started, 0.498, 100),
            (TouchPhase::Moved, 0.0, 1),
            (TouchPhase::Moved, 1.0, 200),
            (TouchPhase::Moved, 0.499, 100),
        ] {
            send(&mut app, at(fraction), phase);
            let menu = app.world().resource::<MenuRuntime>();
            let percent = GuiScalePercent::new(expected).unwrap();
            assert_eq!(
                menu.gui_scale_modifier(),
                GuiScaleModifier::Percent(percent),
                "mouse={mouse}"
            );
            assert_eq!(menu.gui_scale_preference(), None);
            let pointer = menu
                .view()
                .settings
                .slider_pointer
                .expect("active GUI-scale drag");
            assert_eq!(usize::from(pointer.option), SettingId::GuiScale.index());
            assert_eq!(pointer.mouse_input, mouse);
            assert!((pointer.fraction - fraction.clamp(0.0, 1.0)).abs() < 1e-5);
            let view = menu.view();
            millis += 500;
            app.world_mut().resource_scope(
                |world, mut presentation: Mut<UiPresentationResource>| {
                    presentation.set_menu_view(Some(view));
                    presentation
                        .build(
                            world.resource::<client_state::PlayerRuntime>(),
                            &UiRuntime::new(1),
                            millis,
                            PHYSICAL,
                            DpiScale::new(1.0).unwrap(),
                        )
                        .unwrap();
                    let metrics = presentation.effective_gui_scale(PHYSICAL);
                    assert_eq!(metrics, 4.0 * f32::from(expected) / 100.0);
                    if expected == 1 {
                        let back = presentation
                            .menu_action_bounds(MenuAction::AddBack)
                            .unwrap();
                        assert!(back.height() < start_back_height, "Settings relaid out");
                    }
                    assert_eq!(presentation.gui_scale_slider_track(), Some(start_track));
                    let thumb = presentation
                        .gui_scale_slider_thumb()
                        .expect("visible drag thumb");
                    let point = at(fraction);
                    assert!(((thumb.min().x() + thumb.max().x()) * 0.5 - point.x).abs() < 0.001);
                    assert!(((thumb.min().y() + thumb.max().y()) * 0.5 - point.y).abs() < 0.001);
                },
            );
        }
        send(&mut app, at(0.499), TouchPhase::Ended);
        send(&mut app, at(0.0), TouchPhase::Moved);
        let menu = app.world().resource::<MenuRuntime>();
        assert!(!menu.settings_slider_held());
        assert_eq!(menu.view().gui_scale_percent, GuiScalePercent::DEFAULT);

        send(&mut app, at(0.499), TouchPhase::Started);
        if !mouse {
            app.world_mut().write_message(TouchInput {
                window,
                phase: TouchPhase::Moved,
                position: at(1.0),
                force: None,
                id: 7,
            });
        }
        send(&mut app, at(1.0), TouchPhase::Ended);
        let menu = app.world().resource::<MenuRuntime>();
        assert!(!menu.settings_slider_held());
        assert_eq!(
            menu.view().gui_scale_percent.get(),
            GuiScalePercent::MAX,
            "movement in the release frame still counts: mouse={mouse}"
        );
    }
}
