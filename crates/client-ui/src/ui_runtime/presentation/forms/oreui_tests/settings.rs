//! Settings navigation and editing through the OreUI host without installed carriers.

use std::sync::Arc;

use super::super::super::UiPresentationRuntime;
use launcher::menu::settings_options::{SETTINGS_OPTIONS, SettingsGroup, layout::VideoTab};
use launcher::menu::{MenuAction, MenuView};
use oreui::test_support::{centre, option_index, settings_view};
use ui::UiPoint;
use ui_engine::test_support::fixture_font;
use ui_engine::text_metrics::TextMetrics;

#[test]
fn native_video_settings_exposes_animation_choices_and_hud_toggles() {
    use launcher::menu::settings_options::{
        ANIMATIONS_OPTION, BEDROCK_HOTBAR_OPTION, INVERT_CROSSHAIR_OPTION,
        THIRD_PERSON_CROSSHAIR_OPTION,
    };

    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let mut view = settings_view("video_forced_index");
    let index = |name| {
        SETTINGS_OPTIONS
            .iter()
            .position(|option| option.name == name)
            .unwrap()
    };
    let animation = index(ANIMATIONS_OPTION.name);
    assert_eq!(ANIMATIONS_OPTION.max, 2);
    for (choice, value) in [(0, 0), (1, 1), (2, 1)] {
        Arc::make_mut(&mut view.settings_options).set(animation, choice);
        for option in [
            THIRD_PERSON_CROSSHAIR_OPTION,
            INVERT_CROSSHAIR_OPTION,
            BEDROCK_HOTBAR_OPTION,
        ] {
            Arc::make_mut(&mut view.settings_options).set(index(option.name), value);
        }
        view.settings.video_tab = VideoTab::Camera;
        present(&mut presentation, &view, [1280.0, 720.0]);
        let actions: Vec<_> = presentation.visible_menu_actions().collect();
        for choice in ANIMATIONS_OPTION.min..=ANIMATIONS_OPTION.max {
            assert!(actions.contains(&MenuAction::SettingsOption(animation as u16, choice)));
        }
        view.settings.video_tab = VideoTab::Hud;
        present(&mut presentation, &view, [1280.0, 720.0]);
        let actions: Vec<_> = presentation.visible_menu_actions().collect();
        for option in [
            THIRD_PERSON_CROSSHAIR_OPTION,
            INVERT_CROSSHAIR_OPTION,
            BEDROCK_HOTBAR_OPTION,
        ] {
            assert!(
                actions.contains(&MenuAction::SettingsOption(
                    index(option.name) as u16,
                    1 - value
                )),
                "{} must remain reachable in both saved states",
                option.name,
            );
        }
    }
}

#[test]
fn chat_position_and_input_choices_are_clickable_only_in_chat_settings() {
    use launcher::menu::settings_options::{CHAT_INPUT_OPTION, CHAT_POSITION_OPTION};

    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let mut video = settings_view("video_forced_index");
    for option in [CHAT_POSITION_OPTION, CHAT_INPUT_OPTION] {
        let index = option.id.index() as u16;
        // Focus would scroll the row into view if Video drew it.
        video.focused_action = Some(MenuAction::SettingsOption(index, option.min));
        present(&mut presentation, &video, [1280.0, 720.0]);
        assert!(
            !presentation
                .menu
                .menu_hit_targets
                .iter()
                .any(|(target, _)| matches!(
                    target,
                    MenuAction::SettingsOption(row, _) if *row == index
                )),
            "Video must not show {}",
            option.name
        );
    }
    let mut view = settings_view("cinnabar_chat_index");
    for option in [CHAT_POSITION_OPTION, CHAT_INPUT_OPTION] {
        let index = option.id.index();
        for size in [[1280.0, 720.0], [1920.0, 1080.0]] {
            for value in option.min..=option.max {
                Arc::make_mut(&mut view.settings_options).set(index, value);
                present(&mut presentation, &view, size);
                for choice in option.min..=option.max {
                    let action = MenuAction::SettingsOption(index as u16, choice);
                    // Rows above it can push it below the viewport; focus reveals it as
                    // keyboard navigation would.
                    view.focused_action = Some(action);
                    present(&mut presentation, &view, size);
                    let bounds = presentation
                        .menu
                        .menu_hit_targets
                        .iter()
                        .find_map(|(target, bounds)| (*target == action).then_some(*bounds))
                        .unwrap_or_else(|| panic!("Chat exposes every {} choice", option.name));
                    assert_eq!(presentation.hit_test_menu(centre(bounds)), Some(action));
                }
            }
        }
    }
}

fn present(
    presentation: &mut UiPresentationRuntime,
    view: &MenuView,
    size: [f32; 2],
) -> Vec<ui::UiNode> {
    let metrics = TextMetrics::for_viewport(
        [size[0] as u32, size[1] as u32],
        ui::DpiScale::new(1.0).unwrap(),
        Some(2),
    );
    let (mut nodes, mut next) = (Vec::new(), 1);
    presentation.menu.menu_hit_targets = presentation
        .append_oreui_screen(view, &mut nodes, &mut next, metrics, size, None, &|_| None)
        .unwrap()
        .expect("settings must draw through the OreUI host");
    nodes
}

#[test]
fn settings_route_draws_oreui_and_publishes_navigation_hits() {
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let view = settings_view("accessibility_forced_index");
    let nodes = present(&mut presentation, &view, [1280.0, 720.0]);
    assert!(!nodes.is_empty(), "settings must publish a visible screen");
    for action in [
        MenuAction::AddBack,
        MenuAction::SettingsSection(view.settings.section),
    ] {
        let target = presentation
            .menu
            .menu_hit_targets
            .iter()
            .find_map(|(found, bounds)| (*found == action).then_some(*bounds))
            .expect("settings navigation must remain interactive");
        assert_eq!(presentation.hit_test_menu(centre(target)), Some(action));
    }
}

#[test]
fn settings_focus_includes_offscreen_edits_and_reveals_the_selected_control() {
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let mut view = settings_view("accessibility_forced_index");
    let size = [1280.0, 720.0];
    present(&mut presentation, &view, size);
    let action = MenuAction::SettingsResetGroup(SettingsGroup::Accessibility);
    assert!(
        presentation
            .menu
            .menu_hit_targets
            .iter()
            .all(|(target, _)| *target != action),
        "the regression needs a control below the viewport"
    );
    assert!(
        presentation
            .visible_menu_actions()
            .any(|target| target == action),
        "keyboard/controller navigation must include controls below the viewport"
    );
    view.focused_action = Some(action);
    present(&mut presentation, &view, size);
    let bounds = presentation
        .menu
        .menu_hit_targets
        .iter()
        .find_map(|(target, bounds)| (*target == action).then_some(*bounds))
        .expect("focusing an offscreen control must reveal it on that frame");
    assert_eq!(presentation.hit_test_menu(centre(bounds)), Some(action));
}

#[test]
fn each_section_reset_is_reachable_and_routes_to_its_own_group() {
    let size = [1280.0, 720.0];
    for (section, group) in [
        ("video_forced_index", SettingsGroup::Video),
        ("accessibility_forced_index", SettingsGroup::Accessibility),
        ("sound_forced_index", SettingsGroup::Audio),
    ] {
        let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
        let mut view = settings_view(section);
        let action = MenuAction::SettingsResetGroup(group);
        present(&mut presentation, &view, size);
        assert!(
            presentation
                .visible_menu_actions()
                .any(|target| target == action),
            "{section} offers its reset to keyboard navigation"
        );
        view.focused_action = Some(action);
        present(&mut presentation, &view, size);
        let bounds = presentation
            .menu
            .menu_hit_targets
            .iter()
            .find_map(|(target, bounds)| (*target == action).then_some(*bounds))
            .unwrap_or_else(|| panic!("{section} reveals its focused reset"));
        assert_eq!(presentation.hit_test_menu(centre(bounds)), Some(action));
    }
}

#[test]
fn command_macro_focus_reveals_the_entire_validation_error() {
    for size in [[1280.0, 720.0], [800.0, 450.0]] {
        for slot in [0, launcher::menu::settings_options::COMMAND_MACRO_COUNT - 1] {
            let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
            let mut view = settings_view("keyboard_and_mouse_forced_index");
            view.macro_commands = Some(core::array::from_fn(|_| String::new()));
            view.focused_action = Some(MenuAction::SettingsMacroCommand(slot));
            present(&mut presentation, &view, size);
            view.macro_commands.as_mut().unwrap()[slot] = "x".repeat(ui::MAX_CHAT_INPUT_BYTES);
            let nodes = present(&mut presentation, &view, size);
            let error = nodes
                .iter()
                .find(|node| match node.visual() {
                    ui::UiVisual::Text { layout, .. } => layout
                        .glyphs()
                        .iter()
                        .map(|glyph| glyph.codepoint)
                        .collect::<String>()
                        .replace(' ', "")
                        .contains("Commandistoolong."),
                    _ => false,
                })
                .expect("an invalid draft shows a validation error");
            let mut top = error.bounds().min().y();
            let mut bottom = error.bounds().max().y();
            let mut parent = error.parent();
            while let Some(node) = parent.and_then(|id| nodes.iter().find(|node| node.id() == id)) {
                top += node.bounds().min().y();
                bottom += node.bounds().min().y();
                parent = node.parent();
            }
            assert!(
                top >= 0.0 && bottom <= size[1],
                "error is clipped: {top}..{bottom}"
            );
            let field = presentation
                .menu
                .menu_hit_targets
                .iter()
                .find_map(|(action, bounds)| {
                    (*action == MenuAction::SettingsMacroCommand(slot)).then_some(*bounds)
                })
                .unwrap();
            assert!(presentation.scroll_menu(centre(field), 1000.0, false));
            presentation.set_menu_seconds(presentation.menu_seconds() + 0.2);
            present(&mut presentation, &view, size);
            assert!(
                presentation
                    .menu
                    .menu_hit_targets
                    .iter()
                    .all(|(action, _)| { *action != MenuAction::SettingsMacroCommand(slot) }),
                "a stable error must not undo later wheel scrolling"
            );
        }
    }
}

#[test]
fn settings_focus_returns_from_header_and_reveals_the_same_body_control() {
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let mut view = settings_view("accessibility_forced_index");
    let size = [1280.0, 720.0];
    let action = MenuAction::SettingsResetGroup(SettingsGroup::Accessibility);
    view.focused_action = Some(action);
    present(&mut presentation, &view, size);
    let bounds = presentation
        .menu
        .menu_hit_targets
        .iter()
        .find_map(|(target, bounds)| (*target == action).then_some(*bounds))
        .expect("focusing the body control must reveal it");
    view.focused_action = Some(MenuAction::AddBack);
    present(&mut presentation, &view, size);
    assert!(presentation.scroll_menu(centre(bounds), 1000.0, false));
    presentation.set_menu_seconds(presentation.menu_seconds() + 0.2);
    present(&mut presentation, &view, size);
    assert!(
        presentation
            .menu
            .menu_hit_targets
            .iter()
            .all(|(target, _)| *target != action)
    );
    view.focused_action = Some(action);
    present(&mut presentation, &view, size);
    let bounds = presentation
        .menu
        .menu_hit_targets
        .iter()
        .find_map(|(target, bounds)| (*target == action).then_some(*bounds))
        .expect("returning from the header must reveal the previous body control");
    assert_eq!(presentation.hit_test_menu(centre(bounds)), Some(action));
}

#[test]
fn settings_header_focus_preserves_a_manually_scrolled_narrow_sidebar() {
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let mut view = settings_view("accessibility_forced_index");
    let size = [640.0, 360.0];
    present(&mut presentation, &view, size);
    let bounds = presentation
        .menu
        .menu_hit_targets
        .iter()
        .find_map(|(action, bounds)| {
            matches!(action, MenuAction::SettingsSection(_)).then_some(*bounds)
        })
        .expect("the sidebar must accept scrolling");
    assert!(presentation.scroll_menu(centre(bounds), -1000.0, false));
    presentation.set_menu_seconds(presentation.menu_seconds() + 0.2);
    present(&mut presentation, &view, size);
    let offsets = presentation.menu.menu_scrolls.offsets().clone();
    assert!(offsets.values().any(|offset| *offset > 0.0));
    view.focused_action = Some(MenuAction::AddBack);
    present(&mut presentation, &view, size);
    assert_eq!(presentation.menu.menu_scrolls.offsets(), &offsets);
    view.focused_action = Some(MenuAction::SettingsSection(view.settings.section));
    present(&mut presentation, &view, size);
    assert!(
        presentation
            .menu
            .menu_hit_targets
            .iter()
            .any(|(action, _)| { *action == MenuAction::SettingsSection(view.settings.section) }),
        "returning from the header must reveal the first category"
    );
}

/// Draws through the full menu adapter, which owns when a route forgets its scroll positions.
fn present_menu(presentation: &mut UiPresentationRuntime, view: &MenuView, size: [f32; 2]) {
    let metrics = TextMetrics::for_viewport(
        [size[0] as u32, size[1] as u32],
        ui::DpiScale::new(1.0).unwrap(),
        Some(2),
    );
    let (mut nodes, mut next) = (Vec::new(), 1);
    presentation.set_menu_view(Some(view.clone()));
    presentation.menu.menu_hit_targets = presentation
        .append_menu(
            &crate::ui_runtime::UiRuntime::new(1),
            &mut nodes,
            &mut next,
            metrics,
            size[0],
            size[1],
        )
        .unwrap();
}

#[test]
fn selecting_a_category_keeps_the_sidebar_where_it_was_scrolled() {
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let mut view = settings_view("accessibility_forced_index");
    let size = [1280.0, 360.0];
    present_menu(&mut presentation, &view, size);
    let row = presentation
        .menu
        .menu_hit_targets
        .iter()
        .find_map(|(action, bounds)| {
            matches!(action, MenuAction::SettingsSection(_)).then_some(*bounds)
        })
        .expect("the sidebar must accept scrolling");
    assert!(presentation.scroll_menu(centre(row), -3.0, false));
    presentation.set_menu_seconds(presentation.menu_seconds() + 0.2);
    present_menu(&mut presentation, &view, size);
    let scrolled = presentation.menu.menu_scrolls.offsets()[oreui::SETTINGS_SIDEBAR_SCROLL_KEY];
    assert!(scrolled > 0.0, "the regression needs a scrolled sidebar");
    let clicked = presentation
        .menu
        .menu_hit_targets
        .iter()
        .filter_map(|(action, bounds)| match action {
            MenuAction::SettingsSection(section) if *section != view.settings.section => {
                Some((*section, *bounds))
            }
            _ => None,
        })
        .find(|(_, bounds)| bounds.max().y() < size[1] && bounds.min().y() > 100.0)
        .map(|(section, _)| section)
        .expect("a fully visible category to click");
    view.settings.section = clicked;
    view.focused_action = Some(MenuAction::SettingsSection(clicked));
    present_menu(&mut presentation, &view, size);
    assert_eq!(
        presentation.menu.menu_scrolls.offsets()[oreui::SETTINGS_SIDEBAR_SCROLL_KEY],
        scrolled,
        "clicking a visible category must not move the list it sits in"
    );
}

#[test]
fn settings_picker_close_focus_preserves_the_scrolled_choice_list() {
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let mut view = settings_view("video_forced_index");
    view.settings.video_tab = VideoTab::Camera;
    let index = option_index("motion_blur");
    let option = &SETTINGS_OPTIONS[index];
    view.settings.dropdown = Some(index as u16);
    view.focused_action = Some(MenuAction::SettingsOption(index as u16, option.max));
    let size = [640.0, 120.0];
    present(&mut presentation, &view, size);
    let scrolled = |presentation: &UiPresentationRuntime| {
        let mut offsets = presentation.menu.menu_scrolls.offsets().clone();
        offsets.retain(|_, offset| *offset != 0.0);
        offsets
    };
    let before = scrolled(&presentation);
    assert!(
        !before.is_empty(),
        "the regression needs an overflowing picker"
    );
    view.focused_action = Some(MenuAction::SettingsDropdown(index as u16));
    present(&mut presentation, &view, size);
    assert_eq!(scrolled(&presentation), before);
}

#[test]
fn settings_slider_capture_clamps_outside_the_bar_on_both_axes() {
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let view = settings_view("video_forced_index");
    present(&mut presentation, &view, [1280.0, 720.0]);
    let index = option_index("field_of_view");
    let option = &SETTINGS_OPTIONS[index];
    for (x, y, expected) in [(-1000.0, -1000.0, option.min), (4000.0, 4000.0, option.max)] {
        assert_eq!(
            presentation.settings_slider_drag_action(index as u16, UiPoint::new(x, y).unwrap()),
            Some(MenuAction::SettingsOption(index as u16, expected)),
        );
    }
    assert_eq!(
        presentation.settings_slider_drag_action(
            option_index("main_volume") as u16,
            UiPoint::new(600.0, 600.0).unwrap()
        ),
        None,
        "a slider in another section cannot receive the capture",
    );
}

#[test]
fn settings_scale_slider_capture_clamps_to_its_end_modifiers() {
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let mut view = settings_view("accessibility_forced_index");
    view.gui_scale_choices = ui::DesktopGuiScale::for_window([2560, 1440])
        .choices()
        .collect();
    let (first, last) = (
        view.gui_scale_choices.first().unwrap().offset,
        view.gui_scale_choices.last().unwrap().offset,
    );
    view.focused_action = Some(MenuAction::SettingsScale(last));
    presentation.set_menu_view(Some(view.clone()));
    present(&mut presentation, &view, [1280.0, 720.0]);
    for choice in &view.gui_scale_choices {
        assert!(
            presentation
                .menu
                .menu_hit_targets
                .iter()
                .any(|(action, _)| *action == MenuAction::SettingsScale(choice.offset)),
            "every modifier has a slider stop"
        );
    }
    for (point, offset) in [
        (UiPoint::new(-1000.0, -1000.0).unwrap(), first),
        (UiPoint::new(4000.0, 4000.0).unwrap(), last),
    ] {
        assert_eq!(
            presentation.gui_scale_drag_action(point, None),
            Some(MenuAction::SettingsScale(offset)),
            "a captured drag beyond the track clamps to its end modifier"
        );
    }
    let live = presentation
        .gui_scale_slider_track()
        .expect("the OreUI GUI-scale row publishes its track");
    let y = (live.min().y() + live.max().y()) * 0.5;
    let point = UiPoint::new(live.min().x() + live.width() * 0.4, y).unwrap();
    let middle = view.gui_scale_choices[1].offset;
    assert_eq!(
        presentation.gui_scale_drag_action(point, None),
        Some(MenuAction::SettingsScale(middle))
    );
    let captured = ui::UiRect::new(
        live.min(),
        UiPoint::new(live.min().x() + live.width() * 0.5, live.max().y()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        presentation.gui_scale_drag_action(point, Some(captured)),
        Some(MenuAction::SettingsScale(last)),
        "a held pointer maps through the track it captured, not the relaid-out one"
    );
}

/// Query edits reset result scrolling without moving the fixed editor.
#[test]
fn settings_search_resets_result_scrolling_on_each_query_change() {
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let mut view = settings_view("accessibility_forced_index");
    view.settings_query = "volume".to_owned();
    view.field = Some(launcher::menu::MenuField::SettingsQuery);
    view.focused_action = Some(MenuAction::SearchSettings);
    let size = [1280.0, 720.0];
    presentation.menu.menu_scrolls.clear_areas();
    present(&mut presentation, &view, size);
    let field = presentation
        .menu
        .menu_hit_targets
        .iter()
        .find_map(|(action, bounds)| (*action == MenuAction::SearchSettings).then_some(*bounds))
        .unwrap();
    let result = presentation
        .menu
        .menu_hit_targets
        .iter()
        .find_map(|(action, bounds)| {
            matches!(action, MenuAction::SettingsOption(..)).then_some(*bounds)
        })
        .unwrap();
    assert!(field.max().y() <= result.min().y());
    assert!(presentation.scroll_menu(centre(result), -1000.0, false));
    presentation.set_menu_seconds(presentation.menu_seconds() + 0.2);
    presentation.menu.menu_scrolls.clear_areas();
    present(&mut presentation, &view, size);
    assert!(
        presentation
            .menu
            .menu_scrolls
            .offsets()
            .values()
            .any(|offset| *offset > 0.0)
    );
    view.settings_query = "audio".to_owned();
    for _ in 0..2 {
        presentation.menu.menu_scrolls.clear_areas();
        present(&mut presentation, &view, size);
        assert!(
            presentation
                .menu
                .menu_scrolls
                .offsets()
                .values()
                .all(|offset| *offset == 0.0)
        );
        let current = presentation
            .menu
            .menu_hit_targets
            .iter()
            .find_map(|(action, bounds)| (*action == MenuAction::SearchSettings).then_some(*bounds))
            .unwrap();
        assert_eq!(field, current);
    }
}
