use launcher::menu::settings_options::SettingId;
use {
    super::*,
    launcher::menu::{MenuAction, MenuScreen},
};

#[test]
fn world_and_wardrobe_import_focus_requires_a_file_picker() {
    use launcher::dressing_room::{Action, DressingRoomSection};
    use launcher::graphics_backend::Platform;
    use std::sync::Arc;

    for (platform, can_import) in [(Platform::Android, true), (Platform::Ios, false)] {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        Arc::make_mut(&mut menu.preferences.settings_options).set_platform(platform);

        menu.nav.screen = MenuScreen::Play;
        let worlds = menu.focus_actions();
        assert!(worlds.contains(&MenuAction::LocalWorld(LocalWorldAction::BeginCreate)));

        menu.nav.screen = MenuScreen::DressingRoom;
        let skins = menu.focus_actions();
        Arc::make_mut(&mut menu.skins.dressing_room).section = DressingRoomSection::Capes;
        let capes = menu.focus_actions();
        assert!(capes.contains(&MenuAction::DressingRoom(Action::SelectCape(None))));
        assert_eq!(
            [
                worlds.contains(&MenuAction::LocalWorld(LocalWorldAction::Import)),
                skins.contains(&MenuAction::DressingRoom(Action::Import)),
                capes.contains(&MenuAction::DressingRoom(Action::ImportCape)),
            ],
            [can_import; 3],
            "{platform:?}"
        );
    }
}

fn native_rows(menu: &mut MenuRuntime, rows: &[(MenuAction, [f32; 4])]) {
    let rect = |[left, top, right, bottom]: [f32; 4]| {
        ui::UiRect::new(
            ui::UiPoint::new(left, top).unwrap(),
            ui::UiPoint::new(right, bottom).unwrap(),
        )
        .unwrap()
    };
    let targets = rows
        .iter()
        .map(|(action, bounds)| SettingsFocusTarget {
            action: *action,
            bounds: rect(*bounds),
            landmark: Some(0),
        })
        .collect::<Vec<_>>();
    let landmarks = [SettingsFocusLandmark {
        id: 0,
        parent: None,
        bounds: rect([0.0, 0.0, 100.0, 100.0]),
        scroll_axis: None,
        delegate: None,
        delegate_landmark: None,
        remember: false,
        trap: false,
        focus_control_disabled: false,
    }];
    menu.refresh_settings_focus_geometry(&targets, &landmarks);
}

#[test]
fn native_inline_options_navigate_without_commit_and_keep_each_choice_focus() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.nav.screen = MenuScreen::Settings;
    let index = SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == SettingId::ThirdPerson)
        .unwrap() as u16;
    let original = menu.preferences.settings_options.get(usize::from(index));
    let rows = [
        (MenuAction::AddBack, [0.0, 0.0, 90.0, 10.0]),
        (
            MenuAction::SettingsOption(index, 0),
            [0.0, 20.0, 30.0, 30.0],
        ),
        (
            MenuAction::SettingsOption(index, 1),
            [30.0, 20.0, 60.0, 30.0],
        ),
        (
            MenuAction::SettingsOption(index, 2),
            [60.0, 20.0, 90.0, 30.0],
        ),
    ];
    native_rows(&mut menu, &rows);
    menu.focus_pointer(MenuAction::SettingsOption(index, 0));
    menu.move_horizontal_focus(1);
    assert_eq!(
        menu.focus_actions()[menu.nav.focused],
        MenuAction::SettingsOption(index, 1)
    );
    assert_eq!(
        menu.preferences.settings_options.get(usize::from(index)),
        original
    );
    menu.activate_focused();
    assert_eq!(menu.preferences.settings_options.get(usize::from(index)), 1);
    native_rows(&mut menu, &rows);
    assert_eq!(
        menu.focus_actions()[menu.nav.focused],
        MenuAction::SettingsOption(index, 1)
    );
    menu.focus_pointer(MenuAction::SettingsOption(index, 2));
    menu.move_directional_focus(SettingsFocusAxis::Vertical, -1);
    assert_eq!(
        menu.focus_actions()[menu.nav.focused],
        MenuAction::AddBack,
        "Up leaves the row instead of stepping to an inline sibling"
    );
    menu.move_directional_focus(SettingsFocusAxis::Vertical, -1);
    assert_eq!(
        menu.focus_actions()[menu.nav.focused],
        MenuAction::AddBack,
        "directional navigation does not wrap"
    );
}

/// Repainting a world toggle keeps navigation on it through successive activations.
#[test]
fn world_toggle_keeps_focus_across_two_activations() {
    use launcher::local_worlds::{in_world::Action, options::WorldOption};
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.nav.screen = MenuScreen::Settings;
    let action = |value| MenuAction::WorldSettings(Action::Option(WorldOption::Pvp, value));
    let rows = |value| {
        [
            (MenuAction::AddBack, [0.0, 0.0, 90.0, 10.0]),
            (action(value), [0.0, 20.0, 90.0, 30.0]),
        ]
    };
    native_rows(&mut menu, &rows(0));
    menu.move_directional_focus(SettingsFocusAxis::Vertical, 1);
    for value in [0, 1] {
        assert_eq!(menu.focus_actions()[menu.nav.focused], action(value));
        menu.activate_focused();
        assert_eq!(
            menu.preferences
                .settings
                .control_activation
                .map(|(action, _)| action),
            Some(action(value))
        );
        native_rows(&mut menu, &rows(1 - value));
        assert_eq!(menu.focus_actions()[menu.nav.focused], action(1 - value));
    }
}

/// World option radio choices remain individually reachable by navigation.
#[test]
fn world_option_choices_keep_distinct_focus_targets() {
    use launcher::local_worlds::{in_world::Action, options::WorldOption};
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.nav.screen = MenuScreen::Settings;
    let actions = [0, 1].map(|value| {
        MenuAction::WorldSettings(Action::Option(WorldOption::PlayerWaypoints, value))
    });
    menu.refresh_settings_focus(actions);
    assert_eq!(menu.focus_actions(), actions);
    menu.move_focus(1);
    assert_eq!(menu.focus_actions()[menu.nav.focused], actions[1]);
}

#[test]
fn native_slider_selection_exits_on_back_focus_loss_and_empty_layout() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.nav.screen = MenuScreen::Settings;
    let index = SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == SettingId::Gamma)
        .unwrap() as u16;
    let value = menu.preferences.settings_options.get(usize::from(index));
    let rows = [
        (
            MenuAction::SettingsOption(index, value),
            [0.0, 0.0, 90.0, 10.0],
        ),
        (MenuAction::AddBack, [0.0, 20.0, 90.0, 30.0]),
    ];
    native_rows(&mut menu, &rows);
    menu.activate_focused();
    assert_eq!(menu.preferences.settings.slider_selected, Some(index));
    assert_eq!(menu.preferences.settings.control_activation, None);
    assert!(menu.clear_settings_slider_selection());
    assert_eq!(
        menu.preferences.settings_options.get(usize::from(index)),
        value
    );
    menu.activate_focused();
    menu.move_directional_focus(SettingsFocusAxis::Vertical, 1);
    assert_eq!(menu.preferences.settings.slider_selected, None);
    assert_eq!(menu.focus_actions()[menu.nav.focused], MenuAction::AddBack);
    menu.focus_pointer(MenuAction::SettingsOption(index, value));
    menu.activate_focused();
    menu.refresh_settings_focus_geometry(&[], &[]);
    assert_eq!(menu.preferences.settings.slider_selected, None);
    assert!(menu.focus_actions().is_empty());
    menu.move_horizontal_focus(1);
    menu.activate_focused();
    assert_eq!(
        menu.preferences.settings_options.get(usize::from(index)),
        value
    );
}
#[test]
fn toggle_activation_reads_the_current_value_between_paints_and_arrows_do_not_commit() {
    let mut menu = MenuRuntime::new(true, 2, "Player".to_owned());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    let index = SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == SettingId::AlwaysSprint)
        .unwrap();
    let initial = menu.preferences.settings_options.get(index);
    menu.refresh_settings_focus([MenuAction::SettingsOption(index as u16, 1 - initial)]);
    menu.activate_focused();
    assert_eq!(menu.preferences.settings_options.get(index), 1 - initial);
    menu.activate_focused();
    assert_eq!(
        menu.preferences.settings_options.get(index),
        initial,
        "each keydown reads the live value before another frame is drawn"
    );
    menu.set_option(index as u16, 0);
    menu.refresh_settings_focus([
        MenuAction::SettingsOption(index as u16, 1),
        MenuAction::AddBack,
    ]);
    menu.move_horizontal_focus(1);
    assert_eq!(
        menu.preferences.settings_options.get(index),
        0,
        "switch arrows navigate without committing a value"
    );
}
#[test]
fn gui_scale_slider_adjusts_only_while_selected_and_stops_at_its_ends() {
    let mut menu = MenuRuntime::new(true, 2, "Test".into());
    menu.nav.screen = MenuScreen::Settings;
    menu.set_gui_scale_preference(None);
    menu.sync_gui_scale(ui::DesktopGuiScale::for_window([375, 249]));
    let action = |percent| MenuAction::SettingsScale(ui::GuiScalePercent::new(percent).unwrap());
    let row = |percent| {
        [
            (MenuAction::AddBack, [0.0, 0.0, 100.0, 10.0]),
            (action(percent), [0.0, 20.0, 100.0, 30.0]),
        ]
    };
    native_rows(&mut menu, &row(100));
    menu.nav.focused = 1;
    menu.move_horizontal_focus(-1);
    assert_eq!(menu.view().gui_scale_percent.get(), 100);
    menu.nav.focused = 1;
    menu.activate_focused();
    assert_eq!(menu.view().gui_scale_percent.get(), 100);
    for (direction, expected) in [(-5, 99), (5, 100), (1, 101)] {
        menu.move_horizontal_focus(direction);
        assert_eq!(menu.view().gui_scale_percent.get(), expected);
        native_rows(&mut menu, &row(expected));
        assert_eq!(menu.focus_actions()[menu.nav.focused], action(expected));
    }
    for (start, direction, end) in [(2, -1, 1), (199, 1, 200)] {
        menu.set_gui_scale_percent(ui::GuiScalePercent::new(start).unwrap());
        for _ in 0..2 {
            menu.move_horizontal_focus(direction);
            assert_eq!(menu.view().gui_scale_percent.get(), end);
        }
    }
    assert!(menu.clear_settings_slider_selection());
    menu.move_horizontal_focus(-1);
    assert_eq!(menu.view().gui_scale_percent.get(), 200);
}
#[test]
fn review_settings_focus_reaches_visible_ordinary_controls() {
    let mut menu = MenuRuntime::new(true, 2, "Test".into());
    menu.nav.screen = MenuScreen::Settings;
    let gamma = SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == SettingId::Gamma)
        .unwrap();
    let value = menu.preferences.settings_options.value(SettingId::Gamma);
    menu.preferences.settings_input.actions = vec![MenuAction::SettingsOption(gamma as u16, value)];
    assert_eq!(
        menu.focus_actions(),
        menu.preferences.settings_input.actions
    );
    menu.refresh_settings_focus([
        MenuAction::SettingsOption(gamma as u16, 0),
        MenuAction::SettingsOption(gamma as u16, 100),
    ]);
    assert_eq!(
        menu.focus_actions().len(),
        1,
        "a segmented slider is one focus control"
    );
    menu.move_horizontal_focus(1);
    assert_eq!(
        menu.preferences.settings_options.value(SettingId::Gamma),
        value,
        "an unselected slider does not adjust"
    );
    menu.activate_focused();
    assert_eq!(
        menu.preferences.settings.slider_selected,
        Some(gamma as u16)
    );
    assert_eq!(
        menu.preferences.settings.control_activation, None,
        "selecting adjustment mode does not commit a value"
    );
    menu.move_horizontal_focus(1);
    assert_eq!(
        menu.preferences.settings_options.value(SettingId::Gamma),
        value + 1
    );
}

/// Stepping right from the highest cap selects Unlimited and stops there; left returns to the cap.
#[test]
fn frame_rate_slider_steps_from_the_top_cap_to_unlimited() {
    use launcher::menu::settings_options::{FRAME_RATE_UNLIMITED, MAX_FIXED_FRAME_RATE};
    let mut menu = MenuRuntime::new(true, 2, "Test".into());
    menu.nav.screen = MenuScreen::Settings;
    let index = SettingId::MaxFramerate.index() as u16;
    menu.set_named_option(SettingId::Vsync, render_api::VsyncMode::On as i32);
    menu.set_option(index, MAX_FIXED_FRAME_RATE);
    menu.refresh_settings_focus([MenuAction::SettingsOption(index, MAX_FIXED_FRAME_RATE)]);
    menu.activate_focused();
    for (direction, expected) in [
        (1, FRAME_RATE_UNLIMITED),
        (1, FRAME_RATE_UNLIMITED),
        (-1, MAX_FIXED_FRAME_RATE),
    ] {
        menu.move_horizontal_focus(direction);
        assert_eq!(
            menu.preferences.settings_options.vsync(),
            render_api::VsyncMode::On
        );
        assert_eq!(
            menu.preferences
                .settings_options
                .value(SettingId::MaxFramerate),
            expected
        );
    }
}

#[test]
fn settings_picker_retains_choices_and_commits_only_when_activated() {
    let mut menu = MenuRuntime::new(true, 2, "Test".into());
    menu.nav.screen = MenuScreen::Settings;
    let index = SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == SettingId::ThirdPerson)
        .unwrap() as u16;
    let original = menu.preferences.settings_options.get(usize::from(index));
    menu.activate(MenuAction::SettingsDropdown(index));
    let choices = std::iter::once(MenuAction::SettingsDropdown(index))
        .chain((0..3).map(|value| MenuAction::SettingsOption(index, value)))
        .collect::<Vec<_>>();
    menu.refresh_settings_focus(choices.clone());
    assert_eq!(menu.focus_actions(), choices);
    assert_eq!(menu.nav.focused, original as usize + 1);
    menu.move_focus(1);
    assert_eq!(
        menu.preferences.settings_options.get(usize::from(index)),
        original
    );
    menu.activate_focused();
    assert_eq!(
        menu.preferences.settings_options.get(usize::from(index)),
        (original + 1) % 3
    );
    assert_eq!(menu.preferences.settings.dropdown, None);
    menu.refresh_settings_focus([MenuAction::AddBack, MenuAction::SettingsDropdown(index)]);
    assert_eq!(
        menu.focus_actions()[menu.nav.focused],
        MenuAction::SettingsDropdown(index)
    );
}

#[test]
fn settings_picker_back_keeps_the_settings_page_and_value() {
    let mut menu = MenuRuntime::new(true, 2, "Test".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    let index = SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == SettingId::ThirdPerson)
        .unwrap() as u16;
    let value = menu.preferences.settings_options.get(usize::from(index));
    menu.activate(MenuAction::SettingsDropdown(index));
    menu.go_back();
    assert_eq!(menu.nav.screen, MenuScreen::Settings);
    assert_eq!(menu.preferences.settings.dropdown, None);
    assert_eq!(
        menu.preferences.settings_options.get(usize::from(index)),
        value
    );
}

#[test]
fn settings_pack_overlay_with_no_controls_keeps_background_input_closed() {
    let mut menu = MenuRuntime::new(true, 2, "Test".into());
    menu.nav.screen = MenuScreen::Settings;
    let index = SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == SettingId::Gamma)
        .unwrap() as u16;
    let value = menu.preferences.settings_options.get(usize::from(index));
    menu.preferences.settings_input.actions = vec![MenuAction::SettingsOption(index, value)];
    std::sync::Arc::make_mut(&mut menu.content.global_resources).settings = Some(0);
    menu.refresh_settings_focus([]);
    menu.move_horizontal_focus(1);
    menu.activate_focused();
    assert!(menu.focus_actions().is_empty());
    assert_eq!(
        menu.preferences.settings_options.get(usize::from(index)),
        value
    );
}

/// Keyboard and controller navigation retain each radio row's selected value.
#[test]
fn settings_dropdown_focus_reaches_and_activates_each_radio_choice() {
    for name in [SettingId::Animations, SettingId::GraphicsMode] {
        let mut menu = MenuRuntime::new(true, 2, "Test".into());
        menu.nav.screen = MenuScreen::Settings;
        let index = SETTINGS_OPTIONS
            .iter()
            .position(|option| option.id == name)
            .unwrap() as u16;
        let actions = [
            MenuAction::SettingsDropdown(index),
            MenuAction::SettingsOption(index, 0),
            MenuAction::SettingsOption(index, 1),
        ];
        menu.refresh_settings_focus(actions);
        assert_eq!(
            menu.focus_actions(),
            actions,
            "each radio row is a distinct focus control"
        );
        menu.nav.focused = 0;
        menu.activate_focused();
        assert_eq!(menu.preferences.settings.dropdown, Some(index));
        menu.refresh_settings_focus(actions);
        menu.focus_pointer(actions[1]);
        assert_eq!(menu.focus_actions()[menu.nav.focused], actions[1]);
        menu.move_focus(1);
        assert_eq!(menu.focus_actions()[menu.nav.focused], actions[2]);
        menu.refresh_settings_focus(actions);
        assert_eq!(menu.focus_actions()[menu.nav.focused], actions[2]);
        menu.activate_focused();
        assert_eq!(menu.preferences.settings_options.value(name), 1);
        assert_eq!(menu.preferences.settings.dropdown, None);
        menu.nav.focused = 0;
        menu.activate_focused();
        menu.refresh_settings_focus(actions);
        menu.focus_pointer(actions[1]);
        menu.activate_focused();
        assert_eq!(menu.preferences.settings_options.value(name), 0);
        assert_eq!(menu.preferences.settings.dropdown, None);
    }
}
