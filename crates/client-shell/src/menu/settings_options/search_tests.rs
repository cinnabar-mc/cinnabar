//! Settings search drafts remain transient and follow ordinary text input.

use crate::menu::MenuRuntime;
use launcher::menu::{MenuAction, MenuField, MenuScreen, settings_sections::SettingSection};

#[test]
fn query_edits_clear_and_category_selection_preserve_saved_options() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    let saved = menu.view().settings_options;
    menu.activate(MenuAction::SearchSettings);
    menu.edit_text("volume");
    assert_eq!(menu.view().settings_query, "volume");
    assert_eq!(menu.view().field, Some(MenuField::SettingsQuery));
    menu.activate(MenuAction::ClearSettingsSearch);
    assert!(menu.view().settings_query.is_empty());
    assert_eq!(menu.view().field, Some(MenuField::SettingsQuery));
    menu.edit_text("language");
    let section = SettingSection::Language.definition().index;
    menu.activate(MenuAction::SettingsSearchSection(section));
    assert_eq!(menu.view().settings.section, section);
    assert!(menu.view().settings_query.is_empty());
    assert_eq!(menu.view().settings_options, saved);
    assert!(!menu.preferences.settings_dirty);
}

/// Opening a result must retain a safe destination for the next navigation confirmation.
#[test]
fn category_search_shortcuts_retarget_focus_before_results_disappear() {
    use crate::menu::input::mode::MenuInputMode;
    use launcher::menu::settings_options::video_presets::VideoPreset;

    for mode in [MenuInputMode::Keyboard, MenuInputMode::Gamepad] {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.nav.input_mode = mode;
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        menu.activate(MenuAction::SearchSettings);
        menu.edit_text("vsync");
        let section = SettingSection::Video.definition().index;
        let category = MenuAction::SettingsSection(section);
        let result = MenuAction::SettingsSearchSection(section);
        menu.refresh_settings_focus([
            MenuAction::SearchSettings,
            category,
            MenuAction::AddBack,
            result,
        ]);
        menu.focus_pointer(result);
        menu.activate_from_navigation(result);
        menu.refresh_settings_focus([
            MenuAction::SearchSettings,
            category,
            MenuAction::AddBack,
            MenuAction::SettingsVideoPreset(VideoPreset::Quality),
        ]);
        assert!(menu.view().settings_query.is_empty());
        assert_eq!(menu.view().focused_action, Some(category));
        let saved = menu.view().settings_options;
        menu.activate_focused();
        assert_eq!(menu.view().settings_options, saved);
        assert!(!menu.preferences.settings_dirty);
    }
}

#[test]
fn search_shortcut_pin_locate_and_reset_use_one_live_value() {
    use launcher::menu::settings_options::{
        SettingId,
        layout::{SettingPanel, SettingsFilter, VideoTab},
    };
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    assert!(!menu.focus_settings_search());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    assert!(menu.focus_settings_search());
    menu.edit_text("brightness");
    let id = SettingId::Gamma;
    menu.preferences.settings_apply = false;
    menu.activate(MenuAction::SettingsFavorite(id));
    assert!(menu.preferences.settings_dirty && !menu.preferences.settings_apply);
    menu.activate(MenuAction::SettingsFilter(SettingsFilter::Favorites));
    menu.activate(MenuAction::SettingsOption(id.index() as u16, 75));
    menu.activate_from_input(MenuAction::SettingsLocate(SettingPanel::VideoGraphics, id));
    let view = menu.view();
    assert_eq!(
        view.settings.section,
        SettingSection::Video.definition().index
    );
    assert_eq!(view.settings.video_tab, VideoTab::Graphics);
    assert_eq!(view.settings.filter, SettingsFilter::All);
    assert!(view.settings_query.is_empty());
    assert_eq!(view.settings_options.value(id), 75);
    menu.activate(MenuAction::SettingsResetOption(id));
    assert!(!menu.view().settings_options.modified(id));
    assert!(menu.view().settings_options.favorite(id));
    menu.activate(MenuAction::SettingsSection(
        SettingSection::Sound.definition().index,
    ));
    menu.activate(MenuAction::SettingsSection(
        SettingSection::Video.definition().index,
    ));
    assert_eq!(menu.view().settings.video_tab, VideoTab::Graphics);
}

#[test]
fn binding_search_links_reveal_the_matching_control_without_starting_capture() {
    use launcher::menu::settings_options::{BindingId, COMMAND_MACRO_COUNT, macro_row_index};
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    let mut presentation = client_ui::test_support::mini_engine_presentation();
    let player = player_state::PlayerState::new(1);
    let last_macro = format!("macro {COMMAND_MACRO_COUNT}");
    for (query, index, section) in [
        (
            "jump",
            BindingId::Jump.row(false).unwrap(),
            SettingSection::KeyboardAndMouse,
        ),
        (
            "jump",
            BindingId::Jump.row(true).unwrap(),
            SettingSection::ControllerAndSwitch,
        ),
        (
            last_macro.as_str(),
            macro_row_index(COMMAND_MACRO_COUNT - 1),
            SettingSection::KeyboardAndMouse,
        ),
    ] {
        assert!(menu.focus_settings_search());
        menu.edit_text(query);
        client_ui::test_support::draw_menu_actions(&player, &mut presentation, &menu.view());
        let link = MenuAction::SettingsLocateKey(index as u16);
        assert!(
            presentation
                .menu_focus_actions()
                .any(|action| action == link)
        );
        menu.activate_from_navigation(link);
        let view = menu.view();
        assert_eq!(view.settings.section, section.definition().index);
        assert!(view.settings_query.is_empty());
        assert_eq!(view.settings.key_remap, None);
        let target = MenuAction::SettingsKey(index as u16);
        assert_eq!(view.focused_action, Some(target));
        assert!(
            client_ui::test_support::draw_menu_actions(&player, &mut presentation, &view)
                .contains(&target)
        );
    }
}

#[test]
fn fixed_gui_scale_keeps_its_individual_reset() {
    use launcher::menu::settings_options::{SettingId, layout::SettingsFilter};
    for (fixed, physical, offset) in [(3, [2560, 1440], -2), (2, [1280, 720], 0)] {
        let mut menu = MenuRuntime::new(true, fixed, "Player".into());
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        let desktop = ui::DesktopGuiScale::for_window(physical);
        let scale = ui::gui_scale(physical, menu.gui_scale_preference()) as i8;
        menu.sync_gui_scale(
            scale - desktop.scale_for_offset(0) as i8,
            desktop.choices().collect(),
        );
        assert_eq!(menu.gui_scale_offset(), 0);
        assert_eq!(menu.view().gui_scale_offset, offset);
        menu.activate(MenuAction::SettingsFilter(SettingsFilter::Modified));
        let mut presentation = client_ui::test_support::mini_engine_presentation();
        let player = player_state::PlayerState::new(1);
        let reset = MenuAction::SettingsResetOption(SettingId::GuiScale);
        assert!(
            client_ui::test_support::draw_menu_actions(&player, &mut presentation, &menu.view())
                .contains(&reset)
        );
        menu.activate(reset);
        assert_eq!(menu.gui_scale_preference(), None);
        assert!(
            !client_ui::test_support::draw_menu_actions(&player, &mut presentation, &menu.view())
                .contains(&reset)
        );
    }
}

#[test]
fn modified_scale_reset_clears_the_saved_offset_when_the_window_clamps_it() {
    use launcher::menu::settings_options::{SettingId, layout::SettingsFilter};
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    let desktop = ui::DesktopGuiScale::for_window([2560, 1440]);
    menu.sync_gui_scale(0, desktop.choices().collect());
    menu.activate(MenuAction::SettingsScale(-1));
    assert_eq!(menu.gui_scale_offset(), -1);
    menu.sync_gui_scale(
        menu.gui_scale_offset(),
        ui::DesktopGuiScale::for_window([640, 360])
            .choices()
            .collect(),
    );
    menu.activate(MenuAction::SettingsFilter(SettingsFilter::Modified));
    let mut presentation = client_ui::test_support::mini_engine_presentation();
    let player = player_state::PlayerState::new(1);
    let reset = MenuAction::SettingsResetOption(SettingId::GuiScale);
    let view = menu.view();
    assert_eq!(view.gui_scale_offset, 0);
    assert!(
        client_ui::test_support::draw_menu_actions(&player, &mut presentation, &view)
            .contains(&reset)
    );
    menu.activate(reset);
    assert_eq!(menu.gui_scale_offset(), 0);
    menu.sync_gui_scale(0, desktop.choices().collect());
    assert!(
        !client_ui::test_support::draw_menu_actions(&player, &mut presentation, &menu.view())
            .contains(&reset)
    );
}

#[test]
fn join_request_keeps_keyboard_focus_until_dismissed() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    menu.push_join_request(42, "Alex".into(), std::time::Duration::ZERO);
    assert_eq!(menu.view().join_request_prompt(), Some("Alex"));
    assert!(!menu.focus_settings_search());
    assert_ne!(menu.view().field, Some(MenuField::SettingsQuery));
    menu.activate(MenuAction::JoinRequest(false));
    assert!(menu.focus_settings_search());
    assert_eq!(menu.view().field, Some(MenuField::SettingsQuery));
}

#[test]
fn settings_search_shortcut_leaves_the_picker_open() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    let index = launcher::menu::settings_options::SettingId::Vsync.index() as u16;
    menu.activate(MenuAction::SettingsDropdown(index));
    assert!(!menu.focus_settings_search());
    assert_eq!(menu.view().settings.dropdown, Some(index));
    assert_ne!(menu.view().field, Some(MenuField::SettingsQuery));
}

#[test]
fn settings_search_shortcut_leaves_standalone_sign_in_focused() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    menu.activate(MenuAction::SettingsSection(
        SettingSection::Account.definition().index,
    ));
    menu.apply_control_auth(launcher::menu::auth::AuthState::AwaitingCode {
        uri: "https://example.org".into(),
        code: "TEST".into(),
    });
    assert!(menu.view().sign_in_prompt_open());
    assert_eq!(menu.view().dialog, None);
    assert!(!menu.focus_settings_search());
    menu.edit_text("hidden");
    assert!(menu.view().settings_query.is_empty());
    assert_eq!(menu.view().focused_action, Some(MenuAction::OpenSignInLink));
}

#[test]
fn confirming_a_toggle_search_jump_edits_the_setting_instead_of_pinning_it() {
    use crate::menu::input::mode::MenuInputMode;
    use launcher::menu::settings_options::{SettingId, layout::SettingPanel};
    let id = SettingId::HideHand;
    for mode in [MenuInputMode::Keyboard, MenuInputMode::Gamepad] {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.nav.input_mode = mode;
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        menu.activate(MenuAction::SearchSettings);
        menu.edit_text("hide hand");
        let mut presentation = client_ui::test_support::mini_engine_presentation();
        let player = player_state::PlayerState::new(1);
        client_ui::test_support::draw_menu_actions(&player, &mut presentation, &menu.view());
        menu.refresh_presented_focus(&presentation);
        let link = MenuAction::SettingsLocate(SettingPanel::VideoHud, id);
        menu.focus_pointer(link);
        assert_eq!(menu.view().focused_action, Some(link));
        menu.activate_focused();
        let view = menu.view();
        let edit = MenuAction::SettingsOption(id.index() as u16, 1);
        assert_eq!(view.focused_action, Some(edit));
        assert!(
            client_ui::test_support::draw_menu_actions(&player, &mut presentation, &view)
                .contains(&edit)
        );
        menu.refresh_presented_focus(&presentation);
        menu.activate_focused();
        assert_eq!(menu.view().settings_options.value(id), 1);
        assert!(!menu.view().settings_options.favorite(id));
    }
}

#[test]
fn jumping_after_an_edit_in_the_same_frame_uses_the_live_toggle() {
    use launcher::menu::settings_options::{SettingId, layout::SettingPanel};
    let id = SettingId::HideHand;
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    menu.activate(MenuAction::SearchSettings);
    menu.edit_text("hide hand");
    let mut presentation = client_ui::test_support::mini_engine_presentation();
    let player = player_state::PlayerState::new(1);
    client_ui::test_support::draw_menu_actions(&player, &mut presentation, &menu.view());
    menu.refresh_presented_focus(&presentation);
    let row = id.index() as u16;
    menu.activate(MenuAction::SettingsOption(row, 1));
    menu.activate(MenuAction::SettingsLocate(SettingPanel::VideoHud, id));
    assert_eq!(
        menu.view().focused_action,
        Some(MenuAction::SettingsOption(row, 0))
    );
}

#[test]
fn video_search_links_open_the_owning_tab_and_expand_advanced() {
    use launcher::menu::settings_options::layout::{SettingPanel, VideoTab};
    for &panel in SettingPanel::ALL {
        let Some(tab) = panel.video_tab() else {
            continue;
        };
        for option in panel.options() {
            let mut menu = MenuRuntime::new(true, 2, "Player".into());
            menu.activate(MenuAction::Navigate(MenuScreen::Settings));
            menu.activate(MenuAction::SettingsTab(VideoTab::Overview));
            menu.activate(MenuAction::SettingsLocate(panel, option.id));
            let settings = menu.view().settings;
            assert_eq!(settings.section, SettingSection::Video.definition().index);
            assert_eq!(settings.video_tab, tab, "{:?}", option.id);
            assert_eq!(
                settings.advanced_graphics,
                panel == SettingPanel::VideoAdvanced,
                "{:?}",
                option.id
            );
        }
    }
}
