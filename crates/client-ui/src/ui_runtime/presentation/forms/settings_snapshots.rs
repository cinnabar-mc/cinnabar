//! Offline settings gallery through the installed vanilla UI carrier.

use launcher::menu::MenuScreen;
use launcher::menu::settings_options::{SettingId, layout::VideoTab};

struct Metrics;

impl json_ui::TextMeasure for Metrics {
    /// Stable metrics isolate selector geometry from the installed font.
    fn extent(&self, text: &str) -> [f64; 2] {
        [text.len() as f64 * 6.0, 9.0]
    }
}

impl json_ui::TextureSource for Metrics {
    /// Selector dimensions are explicit and do not depend on texture dimensions.
    fn texture(&self, _path: &str) -> Option<json_ui::TextureMeta> {
        None
    }
}

/// Find a resolved selector in the layout, including controls below the viewport.
fn selector(tree: &json_ui::LaidOut<'_>, name: &str) -> Option<json_ui::Rect> {
    if tree.control.name == name {
        return Some(tree.rect);
    }
    tree.children.iter().find_map(|child| selector(child, name))
}

#[test]
fn settings_category_button_pitch_matches_vanilla_toggle_height() {
    let Some(carrier) = ui_engine::test_support::carrier() else {
        eprintln!(
            "skipping settings_category_button_pitch_matches_vanilla_toggle_height: fixture unavailable; requires installed UI carrier (make assets)"
        );
        return;
    };
    let files = carrier.ui_files();
    let catalog =
        json_ui::Catalog::from_files(files.iter().map(|file| (&*file.path, &*file.bytes))).unwrap();
    let (reference, context) = ui_screens::menu_screens::settings_target();
    let tree = json_ui::resolve(&catalog, reference, &context)
        .control
        .unwrap();
    let layout = json_ui::layout(
        &tree,
        [640.0, 360.0],
        &json_ui::LayoutEnv {
            text: &Metrics,
            textures: &Metrics,
        },
    );
    let general = selector(&layout, "general_button").unwrap();
    let video = selector(&layout, "video_button").unwrap();
    let audio = selector(&layout, "sound_button").unwrap();
    // settings_common.section_toggle_base is 30px; its 31px background overlaps the seam.
    assert_eq!(general.h, 30.0);
    assert_eq!(video.y - general.y, general.h);
    assert_eq!(audio.y - video.y, video.h);
}

/// Render one desktop section selected by its controller variable.
fn section(variable: &str) {
    section_with(variable, &format!("settings-{variable}"), |_| {});
}

/// Render a section after adjusting the menu view, such as opening a dropdown.
fn section_with(variable: &str, name: &str, adjust: impl FnOnce(&mut launcher::menu::MenuView)) {
    let player_runtime = player_state::PlayerState::new(1);
    let mut view = launcher::menu::MenuView::new(true, "Steve".to_owned());
    let local = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("../.local");
    view.language_choices =
        launcher::menu::settings_options::SettingsOptions::language_choices(&local);
    view.screen = MenuScreen::Settings;
    view.over_world = true;
    view.settings.section = launcher::menu::settings_sections::SETTINGS_SECTIONS
        .iter()
        .find_map(|(name, index)| (*name == variable).then_some(*index))
        .expect("known settings section");
    adjust(&mut view);
    super::play_flow_snapshots::snapshot(&player_runtime, &view, name);
}

#[test]
fn settings_sections_gallery() {
    for section_name in [
        "accessibility_forced_index",
        "keyboard_and_mouse_forced_index",
        "controller_and_switch_forced_index",
        "general_forced_index",
        "account_forced_index",
        "video_forced_index",
        "cinnabar_appearance_index",
        "sound_forced_index",
        "creator_forced_index",
        "global_texture_pack_forced_index",
        "language_forced_index",
    ] {
        section(section_name);
    }
}

#[test]
fn settings_video_graphics_mode_open() {
    let index = launcher::menu::settings_options::SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == SettingId::GraphicsMode)
        .unwrap();
    section_with(
        "video_forced_index",
        "settings-video-graphics-open",
        |view| {
            view.settings.video_tab = VideoTab::Graphics;
            view.settings.dropdown = Some(index as u16);
        },
    );
}

// Every row of an open settings dropdown is its own click target for its own choice.
#[test]
fn open_graphics_mode_rows_select_their_own_choice() {
    let player_runtime = player_state::PlayerState::new(1);

    let Some(mut presentation) = super::pack_harness::engine_presentation() else {
        eprintln!(
            "skipping open_graphics_mode_rows_select_their_own_choice: fixture unavailable; requires installed UI carrier (make assets)"
        );
        return;
    };
    let index = launcher::menu::settings_options::SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == SettingId::GraphicsMode)
        .unwrap() as u16;
    let mut view = launcher::menu::MenuView::new(true, "Steve".to_owned());
    view.screen = MenuScreen::Settings;
    view.over_world = true;
    view.settings.section = launcher::menu::settings_sections::SETTINGS_SECTIONS
        .iter()
        .find_map(|(name, at)| (*name == "video_forced_index").then_some(*at))
        .unwrap();
    view.settings.video_tab = VideoTab::Graphics;
    view.settings.dropdown = Some(index);
    presentation.set_menu_view(Some(view));
    presentation
        .build(
            &player_runtime,
            &crate::ui_runtime::UiRuntime::new(1),
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    for choice in 0..2 {
        let action = launcher::menu::MenuAction::SettingsOption(index, choice);
        let row = presentation
            .menu
            .menu_hit_targets
            .iter()
            .find_map(|(target, bounds)| (*target == action).then_some(*bounds))
            .expect("a row for each choice");
        let (min, max) = (row.min(), row.max());
        let centre =
            ui::UiPoint::new((min.x() + max.x()) / 2.0, (min.y() + max.y()) / 2.0).unwrap();
        assert_eq!(presentation.hit_test_menu(centre), Some(action));
    }
}

#[test]
fn settings_video_graphics_options_pack_before() {
    if ui_engine::test_support::carrier().is_none() {
        return;
    }
    let player_runtime = player_state::PlayerState::new(1);

    let mut view = launcher::menu::MenuView::new(true, "Steve".to_owned());
    view.screen = MenuScreen::Settings;
    view.over_world = true;
    view.settings.section = launcher::menu::settings_sections::SETTINGS_SECTIONS
        .iter()
        .find_map(|(name, index)| (*name == "video_forced_index").then_some(*index))
        .unwrap();
    simple_graphics(&mut view);
    view.settings.advanced_graphics = true;
    super::play_flow_snapshots::snapshot_vanilla(
        &player_runtime,
        &view,
        "settings-video-pack-before",
    );
}

#[test]
fn settings_video_graphics_options_expanded() {
    section_with("video_forced_index", "settings-video-expanded", |view| {
        simple_graphics(view);
        view.settings.video_tab = VideoTab::Display;
        view.settings.advanced_graphics = true;
        let mut presentation = crate::test_support::mini_engine_presentation();
        let player = player_state::PlayerState::new(1);
        let backends = launcher::graphics_backend::Platform::current().backends();
        let id = if backends.len() > 1 {
            SettingId::GraphicsApi
        } else {
            SettingId::Vrr
        };
        let target = launcher::menu::MenuAction::SettingsOption(
            id.index() as u16,
            view.settings_options.value(id),
        );
        view.focused_action = Some(target);
        let hits = super::test_support::draw_menu_actions(&player, &mut presentation, view);
        assert!(hits.contains(&launcher::menu::MenuAction::SettingsFavorite(id)));
        assert!(hits.contains(&target));
    });
}

/// Selects the registry's Simple graphics choice for the requested screenshot state.
fn simple_graphics(view: &mut launcher::menu::MenuView) {
    let index = launcher::menu::settings_options::SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == SettingId::GraphicsMode)
        .unwrap();
    std::sync::Arc::make_mut(&mut view.settings_options).set(index, 0);
}

// A complete section-button hit target expands and collapses the original option grid.
#[test]
fn graphics_options_expander_uses_full_settings_button_height() {
    let Some(carrier) = ui_engine::test_support::carrier() else {
        eprintln!(
            "skipping graphics_options_expander_uses_full_settings_button_height: fixture unavailable; requires installed UI carrier (make assets)"
        );
        return;
    };
    let files = carrier.ui_files();
    let mut catalog =
        json_ui::Catalog::from_files(files.iter().map(|file| (&*file.path, &*file.bytes))).unwrap();
    ui_screens::graphics_expander::install(&mut catalog);
    let mut view = launcher::menu::MenuView::new(true, "Steve".to_owned());
    view.screen = MenuScreen::Settings;
    view.over_world = true;
    view.settings.section = launcher::menu::settings_sections::SETTINGS_SECTIONS
        .iter()
        .find_map(|(name, index)| (*name == "video_forced_index").then_some(*index))
        .unwrap();
    for expanded in [false, true, false] {
        view.settings.advanced_graphics = expanded;
        let screen = ui_screens::menu_screens::screen_data(&view, &|_| None, 0).unwrap();
        let rendered = json_ui::render_screen(
            screen.reference,
            &catalog,
            &screen.context,
            &screen.data,
            [640.0, 360.0],
            &json_ui::LayoutEnv {
                text: &Metrics,
                textures: &Metrics,
            },
            &json_ui::ViewState::default(),
        )
        .unwrap();
        let hit = rendered
            .hits
            .iter()
            .find(|hit| hit.pressed.as_deref() == Some("button.expand_advanced_graphics"))
            .unwrap();
        assert_eq!(hit.rect.h, 30.0);
        assert_eq!(
            ui_screens::settings_controls::action(&view, hit),
            Some(launcher::menu::MenuAction::SettingsAdvancedGraphics)
        );
        let texture = if expanded {
            "textures/ui/arrowDown"
        } else {
            "textures/ui/arrowRight"
        };
        assert!(rendered.nodes.iter().any(|node| matches!(&node.draw, json_ui::Draw::Sprite { texture: found, .. } if found == texture)));
    }
}

/// Video controls remain reachable in document order, including scroll content.
#[test]
fn video_controls_admit_pointer_and_keyboard_focus() {
    let Some(mut presentation) = super::pack_harness::engine_presentation() else {
        eprintln!(
            "skipping video_controls_admit_pointer_and_keyboard_focus: missing installed UI carrier; make assets"
        );
        return;
    };
    let mut view = launcher::menu::MenuView::new(true, "Player".to_owned());
    view.screen = MenuScreen::Settings;
    view.over_world = true;
    view.settings.section = launcher::menu::settings_sections::SETTINGS_SECTIONS
        .iter()
        .find_map(|(name, index)| (*name == "video_forced_index").then_some(*index))
        .unwrap();
    let player = player_state::PlayerState::new(1);
    for (tab, rows) in [
        (VideoTab::Hud, [SettingId::HideHud, SettingId::HideHand]),
        (
            VideoTab::Camera,
            [SettingId::ViewBobbing, SettingId::CameraShake],
        ),
    ] {
        view.settings.video_tab = tab;
        view.focused_action = None;
        super::test_support::draw_menu_actions(&player, &mut presentation, &view);
        let actions = presentation.menu_focus_actions().collect::<Vec<_>>();
        let mut previous = None;
        for id in rows {
            let value = if id == SettingId::ViewBobbing {
                ui::ViewBobbing::Minimal as i32
            } else {
                1 - view.settings_options.value(id)
            };
            let action = launcher::menu::MenuAction::SettingsOption(id.index() as u16, value);
            let position = actions
                .iter()
                .position(|candidate| *candidate == action)
                .unwrap_or_else(|| panic!("missing focus action for {id:?}"));
            assert!(
                previous.is_none_or(|previous| previous < position),
                "control focus does not follow the tab's control order"
            );
            previous = Some(position);
            view.focused_action = Some(action);
            let hits = super::test_support::draw_menu_actions(&player, &mut presentation, &view);
            assert!(
                hits.contains(&action),
                "focused control {id:?} did not scroll into view"
            );
        }
    }
}

/// Responsive motion and terrain selectors accept pointer and keyboard/controller focus.
#[test]
fn motion_selectors_and_choices_admit_pointer_and_navigation_focus() {
    use launcher::menu::{MenuAction, settings_options::SettingId};
    let Some(mut presentation) = super::pack_harness::engine_presentation() else {
        eprintln!(
            "skipping motion_selectors_and_choices_admit_pointer_and_navigation_focus: missing installed UI carrier; make assets"
        );
        return;
    };
    for (tab, id) in [
        (VideoTab::Camera, SettingId::Animations),
        (VideoTab::Camera, SettingId::ViewBobbing),
        (VideoTab::Performance, SettingId::FarTerrain),
    ] {
        let option = id.definition();
        let index = id.index() as u16;
        let mut view = launcher::menu::MenuView::new(true, "Player".to_owned());
        view.screen = MenuScreen::Settings;
        view.over_world = true;
        view.settings.section = launcher::menu::settings_sections::SETTINGS_SECTIONS
            .iter()
            .find_map(|(name, index)| (*name == "video_forced_index").then_some(*index))
            .unwrap();
        let player = player_state::PlayerState::new(1);
        view.settings.video_tab = tab;
        let runtime = crate::ui_runtime::UiRuntime::new(1);
        let draw = |presentation: &mut super::super::UiPresentationRuntime,
                    view: &launcher::menu::MenuView,
                    size| {
            for _ in 0..2 {
                presentation.set_menu_view(Some(view.clone()));
                presentation
                    .build(&player, &runtime, 0, size, ui::DpiScale::new(1.0).unwrap())
                    .unwrap();
            }
        };
        let dropdown = MenuAction::SettingsDropdown(index);
        for (size, picker) in [([1280, 720], false), ([200, 720], true)] {
            view.settings.dropdown = None;
            view.focused_action = None;
            draw(&mut presentation, &view, size);
            if picker {
                assert!(
                    presentation
                        .menu_focus_actions()
                        .any(|action| action == dropdown)
                );
                view.focused_action = Some(dropdown);
                draw(&mut presentation, &view, size);
                let bounds = presentation
                    .menu
                    .menu_hit_targets
                    .iter()
                    .find_map(|(action, bounds)| (*action == dropdown).then_some(*bounds))
                    .expect("focused compact selector scrolls into view");
                let center = ui::UiPoint::new(
                    (bounds.min().x() + bounds.max().x()) * 0.5,
                    (bounds.min().y() + bounds.max().y()) * 0.5,
                )
                .unwrap();
                assert_eq!(presentation.hit_test_menu(center), Some(dropdown));
                view.settings.dropdown = Some(index);
            }
            for choice in option.min..=option.max {
                let action = MenuAction::SettingsOption(index, choice);
                draw(&mut presentation, &view, size);
                assert!(
                    presentation
                        .menu_focus_actions()
                        .any(|candidate| candidate == action),
                    "selector choice {choice} must be reachable by keyboard/controller navigation",
                );
                view.focused_action = Some(action);
                draw(&mut presentation, &view, size);
                let bounds = presentation
                    .menu
                    .menu_hit_targets
                    .iter()
                    .find_map(|(candidate, bounds)| (*candidate == action).then_some(*bounds))
                    .expect("focused motion choice scrolls into view");
                let center = ui::UiPoint::new(
                    (bounds.min().x() + bounds.max().x()) * 0.5,
                    (bounds.min().y() + bounds.max().y()) * 0.5,
                )
                .unwrap();
                assert_eq!(presentation.hit_test_menu(center), Some(action));
            }
        }
    }
}

/// Captures the persisted VRR choices with the control scrolled into view.
#[test]
fn settings_vrr_choices_snapshot() {
    use launcher::menu::{
        MenuAction,
        settings_options::{SETTINGS_OPTIONS, VRR_OPTION},
    };
    let index = SETTINGS_OPTIONS
        .iter()
        .position(|option| option.name == VRR_OPTION.name)
        .unwrap();
    for choice in [
        render_api::VrrPreference::Automatic,
        render_api::VrrPreference::On,
        render_api::VrrPreference::Off,
    ] {
        section_with(
            "video_forced_index",
            &format!("settings-vrr-{}", choice.label()),
            |view| {
                std::sync::Arc::make_mut(&mut view.settings_options).set(index, choice as i32);
                view.focused_action = Some(MenuAction::SettingsOption(index as u16, choice as i32));
                view.settings.video_tab = VideoTab::Display;
                view.settings.advanced_graphics = true;
            },
        );
    }
}

/// The added Video toggle is actionable in both persisted states through the real carrier.
#[test]
fn native_skybox_offset_video_toggle_is_reachable_in_both_states() {
    use launcher::menu::{
        MenuAction,
        settings_options::{NATIVE_SKYBOX_OFFSET_OPTION, SETTINGS_OPTIONS},
    };
    let Some(mut presentation) = super::pack_harness::engine_presentation() else {
        eprintln!(
            "skipping native_skybox_offset_video_toggle_is_reachable_in_both_states: missing installed UI carrier; make assets"
        );
        return;
    };
    let index = SETTINGS_OPTIONS
        .iter()
        .position(|o| o.name == NATIVE_SKYBOX_OFFSET_OPTION.name)
        .unwrap() as u16;
    let mut view = crate::test_support::settings_view();
    view.settings.section = launcher::menu::settings_sections::SETTINGS_SECTIONS
        .iter()
        .find_map(|(name, index)| (*name == "video_forced_index").then_some(*index))
        .unwrap();
    let player = player_state::PlayerState::new(1);
    view.settings.video_tab = VideoTab::Graphics;
    for enabled in [true, false] {
        std::sync::Arc::make_mut(&mut view.settings_options)
            .set(index as usize, i32::from(enabled));
        crate::test_support::draw_menu_actions(&player, &mut presentation, &view);
        let action = MenuAction::SettingsOption(index, i32::from(!enabled));
        assert!(
            presentation
                .menu_focus_actions()
                .any(|candidate| candidate == action)
        );
        view.focused_action = Some(action);
        assert!(
            crate::test_support::draw_menu_actions(&player, &mut presentation, &view)
                .contains(&action)
        );
        super::play_flow_snapshots::snapshot(
            &player,
            &view,
            if enabled {
                "settings-skybox-native"
            } else {
                "settings-skybox-centered"
            },
        );
    }
}
