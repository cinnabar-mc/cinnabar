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
    assert!(!menu.settings_dirty);
}

/// Opening a result must retain a safe destination for the next navigation confirmation.
#[test]
fn category_search_shortcuts_retarget_focus_before_results_disappear() {
    use crate::menu::input::mode::MenuInputMode;
    use launcher::menu::settings_options::video_presets::VideoPreset;

    for mode in [MenuInputMode::Keyboard, MenuInputMode::Gamepad] {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.input_mode = mode;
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
        assert!(!menu.settings_dirty);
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
    menu.settings_apply = false;
    menu.activate(MenuAction::SettingsFavorite(id));
    assert!(menu.settings_dirty && !menu.settings_apply);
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
