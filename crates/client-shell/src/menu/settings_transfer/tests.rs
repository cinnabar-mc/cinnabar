use super::*;
use launcher::{
    graphics_backend::Platform,
    menu::{
        MenuAction,
        settings_options::{SettingId, graphics_api},
    },
};
use launcher_host::{desktop::picker::PickedFile, settings_transfer::Desktop, video_settings};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

const EXPORT: MenuAction = MenuAction::SettingsTransfer(SettingsTransferAction::Export);
const IMPORT: MenuAction = MenuAction::SettingsTransfer(SettingsTransferAction::Import);
const CONFIRM: MenuAction = MenuAction::SettingsTransfer(SettingsTransferAction::ConfirmImport);
const PORTABLE_SCALE: ui::GuiScaleModifier =
    ui::GuiScaleModifier::Percent(ui::GuiScalePercent::new(75).unwrap());

/// A picker answered by the test and the folders a menu opened.
struct Fixture {
    picks: crossbeam_channel::Sender<Result<Option<PathBuf>, String>>,
    opened: Arc<Mutex<Vec<PathBuf>>>,
}

/// Opens Settings on a menu whose file windows are the fixture's.
fn fixture() -> (MenuRuntime, Fixture) {
    let mut menu = MenuRuntime::new(true, 2, "Transfer".into());
    let (picks, answers) = crossbeam_channel::unbounded::<Result<Option<PathBuf>, String>>();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let folders = Arc::clone(&opened);
    menu.preferences.transfer.worker = Transfer::new(Desktop {
        pick: Arc::new(move || {
            answers
                .recv()
                .expect("the test answers every picker")
                .map(|path| path.map(PickedFile::from))
        }),
        open_folder: Arc::new(move |folder| folders.lock().unwrap().push(folder)),
    });
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    (menu, Fixture { picks, opened })
}

/// Polls until the running operation has been published or dropped.
fn finish(menu: &mut MenuRuntime) {
    test_time::eventually("settings file operation", || {
        menu.poll_settings_transfer();
        !menu.preferences.transfer.view().busy
    });
}

/// Exports `menu` and returns the file it wrote.
fn export(menu: &mut MenuRuntime) -> PathBuf {
    menu.activate(EXPORT);
    finish(menu);
    assert_eq!(menu.nav.dialog, Some(MenuDialog::Notice));
    let message = menu.message.clone().unwrap();
    let directory = menu.layout.settings_exports_dir();
    let file = std::fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| message.contains(path.to_str().unwrap()))
        .expect("the notice locates the exported file");
    menu.activate(MenuAction::DismissDialog);
    file
}

/// Picks `file` and waits for its result.
fn import(menu: &mut MenuRuntime, fixture: &Fixture, file: &Path) {
    menu.activate(IMPORT);
    fixture.picks.send(Ok(Some(file.to_owned()))).unwrap();
    finish(menu);
}

/// Confirmation starts storage with the live settings still untouched.
fn confirm(menu: &mut MenuRuntime) {
    let before = Arc::clone(&menu.preferences.settings_options);
    let video = menu.video_preferences();
    menu.activate(CONFIRM);
    assert!(menu.preferences.transfer.saving());
    assert_eq!(menu.preferences.settings_options, before);
    assert_eq!(menu.video_preferences(), video);
    assert_ne!(menu.message.as_deref(), Some("Settings imported."));
    finish(menu);
}

fn field_of_view(menu: &MenuRuntime) -> i32 {
    menu.preferences
        .settings_options
        .value(SettingId::FieldOfView)
}

/// A file from another install whose field of view, macro, language and window differ.
fn other_install() -> PathBuf {
    let (mut other, _) = fixture();
    other.set_named_option(SettingId::FieldOfView, 91);
    let options = Arc::make_mut(&mut other.preferences.settings_options);
    options.set_macro_command(0, "/home");
    options.set_language("de_DE");
    other.display.fullscreen = true;
    other.sync_gui_scale(ui::DesktopGuiScale::for_window([1920, 1080]));
    other.display.gui_scale = ui::GuiScaleModifier::LegacyOffset(-1);
    export(&mut other)
}

#[test]
fn a_confirmed_import_applies_and_saves_another_installs_settings() {
    let file = other_install();
    for in_world in [false, true] {
        let (mut menu, fixture) = fixture();
        if in_world {
            menu.show_world();
            menu.open_pause();
            menu.activate(MenuAction::PauseSettings);
        }
        Arc::make_mut(&mut menu.preferences.settings_options).set_macro_command(0, "/local");
        menu.set_named_option(SettingId::ModAutoUpdate, 0);
        menu.set_named_option(SettingId::DiscordPresence, 0);
        menu.set_session_option(SettingId::DiscordPresence, Some(1));
        let before = field_of_view(&menu);
        assert_ne!(before, 91);
        import(&mut menu, &fixture, &file);
        let view = menu.view();
        assert_eq!(view.dialog, Some(MenuDialog::SettingsImport));
        assert_eq!(view.focused_action, Some(CONFIRM));
        assert_eq!(
            view.settings_transfer.file_name,
            file.file_name().unwrap().to_str().unwrap()
        );
        assert_eq!(field_of_view(&menu), before, "nothing changes unasked");

        menu.preferences.language_pending = false;
        confirm(&mut menu);
        assert_eq!(menu.message.as_deref(), Some("Settings imported."));
        assert_eq!(menu.nav.dialog, Some(MenuDialog::Notice));
        assert_eq!(menu.screen(), MenuScreen::Settings);
        assert_eq!(field_of_view(&menu), 91);
        assert_eq!(menu.text.macro_commands[0].as_str(), "/local");
        assert!(menu.language_pending());
        assert_eq!(menu.take_fullscreen_change(), Some(true));
        assert_eq!(menu.gui_scale_modifier(), PORTABLE_SCALE);
        assert_eq!(
            video_settings::load(&menu.layout.user_config_root).unwrap(),
            menu.video_preferences()
        );
        let saved =
            SettingsOptions::load(&menu.preferences.config_path.with_file_name(SETTINGS_FILE));
        assert_eq!(saved.value(SettingId::FieldOfView), 91);
        assert_eq!(saved.macro_command(0), "/local");
        assert_eq!(saved.value(SettingId::ModAutoUpdate), 0);
        assert_eq!(saved.value(SettingId::DiscordPresence), 0);
        assert_eq!(
            menu.preferences
                .settings_options
                .value(SettingId::DiscordPresence),
            1
        );
    }
}

#[test]
fn failure_of_either_save_preserves_live_preferences_and_allows_the_same_import_again() {
    let file = other_install();
    for blocked in [SETTINGS_FILE, video_settings::FILE_NAME] {
        let (mut menu, fixture) = fixture();
        let root = menu.layout.user_config_root.clone();
        let path = root.join(blocked);
        std::fs::create_dir_all(&path).unwrap();
        let before = Arc::clone(&menu.preferences.settings_options);
        menu.display.gui_scale = ui::GuiScaleModifier::LegacyOffset(1);
        let video = menu.video_preferences();
        if blocked == SETTINGS_FILE {
            video_settings::save(&root, video).unwrap();
        } else {
            before.save(&root.join(SETTINGS_FILE)).unwrap();
        }
        import(&mut menu, &fixture, &file);
        confirm(&mut menu);
        assert_eq!(menu.nav.dialog, Some(MenuDialog::Notice));
        assert!(menu.message.as_deref().unwrap().contains("Could not save"));
        assert_eq!(menu.preferences.settings_options, before);
        assert_eq!(menu.video_preferences(), video);
        assert_eq!(menu.take_fullscreen_change(), None);
        if blocked == SETTINGS_FILE {
            assert_eq!(video_settings::load(&root).unwrap(), video);
        } else {
            assert_eq!(SettingsOptions::load(&root.join(SETTINGS_FILE)), *before);
        }

        std::fs::remove_dir(path).unwrap();
        menu.activate(MenuAction::DismissDialog);
        import(&mut menu, &fixture, &file);
        confirm(&mut menu);
        assert_eq!(menu.message.as_deref(), Some("Settings imported."));
        assert_eq!(field_of_view(&menu), 91);
        assert_eq!(
            video_settings::load(&root).unwrap(),
            menu.video_preferences()
        );
        assert_eq!(menu.gui_scale_modifier(), PORTABLE_SCALE);
    }
}

#[test]
fn shutdown_drains_earlier_edits_before_the_confirmed_import() {
    let file = other_install();
    let (mut menu, fixture) = fixture();
    menu.set_named_option(SettingId::FieldOfView, 80);
    menu.sync_user_settings(None);
    import(&mut menu, &fixture, &file);
    menu.activate(CONFIRM);
    menu.flush_user_settings().unwrap();
    let root = &menu.layout.user_config_root;
    let saved = SettingsOptions::load(&root.join(SETTINGS_FILE));
    assert_eq!(saved.value(SettingId::FieldOfView), 91);
    assert_eq!(
        video_settings::load(root).unwrap().gui_scale,
        PORTABLE_SCALE
    );
}

#[test]
fn an_edit_during_a_save_wins_even_on_the_last_frame() {
    let file = other_install();
    let (mut menu, fixture) = fixture();
    let root = menu.layout.user_config_root.clone();
    let video = menu.video_preferences();
    import(&mut menu, &fixture, &file);
    menu.activate(CONFIRM);
    menu.set_named_option(SettingId::DiscordPresence, 0);
    menu.sync_user_settings(None);
    drop(menu);
    let saved = SettingsOptions::load(&root.join(SETTINGS_FILE));
    assert_eq!(saved.value(SettingId::DiscordPresence), 0);
    assert_eq!(video_settings::load(&root).unwrap(), video);
}

#[test]
fn exports_open_their_folder_and_leave_out_session_overrides() {
    let (mut menu, fixture) = fixture();
    let stored = field_of_view(&menu);
    menu.set_session_option(SettingId::FieldOfView, Some(stored + 5));
    let file = export(&mut menu);
    assert_eq!(
        *fixture.opened.lock().unwrap(),
        [menu.layout.settings_exports_dir()]
    );
    menu.set_session_option(SettingId::FieldOfView, None);
    menu.set_named_option(SettingId::FieldOfView, stored + 9);
    import(&mut menu, &fixture, &file);
    confirm(&mut menu);
    assert_eq!(field_of_view(&menu), stored);
}

#[test]
fn exporting_a_legacy_scale_uses_the_saved_choice_at_the_source_window() {
    let (mut menu, _) = fixture();
    let desktop = ui::DesktopGuiScale::for_window([1920, 1080]);
    menu.sync_gui_scale(desktop);
    menu.set_gui_scale_preference(Some(1));
    let legacy = ui::GuiScaleModifier::LegacyOffset(-1);
    menu.display.gui_scale = legacy;
    let root = menu.layout.user_config_root.clone();
    video_settings::save(&root, menu.video_preferences()).unwrap();
    let video_path = root.join(video_settings::FILE_NAME);
    let original = std::fs::read(&video_path).unwrap();

    let file = export(&mut menu);
    let document: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        document["video"],
        serde_json::json!({"fullscreen": false, "gui_scale_percent": 75}),
    );
    assert_eq!(menu.gui_scale_modifier(), legacy);
    assert_eq!(menu.gui_scale_preference(), Some(1));
    assert_eq!(std::fs::read(video_path).unwrap(), original);

    let (mut target, fixture) = fixture();
    target.sync_gui_scale(ui::DesktopGuiScale::for_window([1280, 720]));
    import(&mut target, &fixture, &file);
    confirm(&mut target);
    assert_eq!(target.gui_scale_modifier(), PORTABLE_SCALE);
}

#[test]
fn a_legacy_transfer_still_imports_an_offset() {
    let file = other_install();
    let mut document: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    document["video"] = serde_json::json!({"fullscreen": true, "gui_scale_offset": -1});
    std::fs::write(&file, serde_json::to_vec(&document).unwrap()).unwrap();

    let (mut target, fixture) = fixture();
    import(&mut target, &fixture, &file);
    confirm(&mut target);
    let legacy = ui::GuiScaleModifier::LegacyOffset(-1);
    assert_eq!(target.gui_scale_modifier(), legacy);
    assert_eq!(
        video_settings::load(&target.layout.user_config_root)
            .unwrap()
            .gui_scale,
        legacy,
    );
}

#[test]
fn an_import_replaces_the_stored_choice_beneath_a_session_override() {
    let file = other_install();
    let (mut menu, fixture) = fixture();
    menu.set_session_option(SettingId::FieldOfView, Some(77));
    import(&mut menu, &fixture, &file);
    confirm(&mut menu);
    assert_eq!(field_of_view(&menu), 77);
    menu.set_session_option(SettingId::FieldOfView, None);
    assert_eq!(field_of_view(&menu), 91);
}

#[test]
fn an_import_keeps_this_devices_facts_and_advances_its_graphics_revision() {
    let (mut other, _) = fixture();
    let api = (1..graphics_api::CHOICES.len())
        .find(|&choice| graphics_api::visible(choice, Platform::current()))
        .expect("platform has a native backend") as i32;
    other.set_named_option(SettingId::GraphicsApi, api);
    let file = export(&mut other);
    let (mut menu, fixture) = fixture();
    for _ in 0..3 {
        menu.set_named_option(SettingId::GraphicsApi, 0);
    }
    menu.sync_render_resolution_default(50);
    Arc::make_mut(&mut menu.preferences.settings_options).set_key_label(4, "Q");
    let before = Arc::clone(&menu.preferences.settings_options);
    import(&mut menu, &fixture, &file);
    confirm(&mut menu);
    let after = Arc::clone(&menu.preferences.settings_options);
    assert_eq!(after.value(SettingId::GraphicsApi), api);
    assert_eq!(
        after.graphics_api_revision(),
        before.graphics_api_revision() + 1
    );
    assert_eq!(after.render_resolution_default(), Some(50));
    let control = semantic_input::PhysicalControl::KeyboardUsage(4);
    assert_eq!(after.key_name(control), before.key_name(control));

    // The same choice again starts no new recovery cycle.
    menu.activate(MenuAction::DismissDialog);
    import(&mut menu, &fixture, &file);
    confirm(&mut menu);
    assert_eq!(
        menu.preferences.settings_options.graphics_api_revision(),
        after.graphics_api_revision()
    );
}

#[test]
fn dismissing_or_leaving_drops_the_checked_file() {
    let file = other_install();
    type Leave = fn(&mut MenuRuntime);
    let leaves: [Leave; 4] = [
        |menu| menu.activate(MenuAction::DismissDialog),
        |menu| menu.go_back(),
        |menu| menu.enter(MenuScreen::Home),
        |menu| menu.show_connecting(),
    ];
    for leave in leaves {
        let (mut menu, fixture) = fixture();
        let before = field_of_view(&menu);
        import(&mut menu, &fixture, &file);
        leave(&mut menu);
        menu.activate(CONFIRM);
        assert_eq!(field_of_view(&menu), before, "a stale confirm does nothing");
        menu.poll_settings_transfer();
        assert_ne!(menu.nav.dialog, Some(MenuDialog::SettingsImport));
        assert!(menu.view().settings_transfer.file_name.is_empty());
    }
}

#[test]
fn a_result_waits_for_an_open_dialog_and_is_dropped_after_leaving_settings() {
    let file = other_install();
    let (mut menu, fixture) = fixture();
    let covered = MenuDialog::SettingsResetBindings(false);
    menu.activate(IMPORT);
    menu.nav.dialog = Some(covered);
    fixture.picks.send(Ok(Some(file.clone()))).unwrap();
    menu.poll_settings_transfer();
    assert_eq!(menu.nav.dialog, Some(covered));
    assert!(menu.view().settings_transfer.busy);
    menu.activate(MenuAction::DismissDialog);
    finish(&mut menu);
    assert_eq!(menu.nav.dialog, Some(MenuDialog::SettingsImport));
    menu.activate(MenuAction::DismissDialog);

    for answer in [Ok(Some(file)), Err("No picker.".to_owned())] {
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        menu.activate(IMPORT);
        menu.enter(MenuScreen::Home);
        fixture.picks.send(answer).unwrap();
        finish(&mut menu);
        assert_eq!(menu.nav.dialog, None);
        assert!(menu.preferences.transfer.checked.is_none());
    }
}

#[test]
fn returning_to_settings_does_not_revive_an_import_left_pending() {
    let file = other_install();
    type Leave = fn(&mut MenuRuntime);
    let leaves: [Leave; 2] = [
        |menu| {
            menu.enter(MenuScreen::Home);
            menu.enter(MenuScreen::Settings);
        },
        |menu| {
            menu.show_world();
            menu.open_pause();
            menu.activate(MenuAction::PauseSettings);
        },
    ];
    for leave_and_return in leaves {
        for answer in [Ok(Some(file.clone())), Err("No picker.".to_owned())] {
            let (mut menu, fixture) = fixture();
            menu.activate(IMPORT);
            leave_and_return(&mut menu);
            assert_eq!(menu.scene(), Some(MenuScreen::Settings));
            fixture.picks.send(answer).unwrap();
            finish(&mut menu);
            assert_eq!(menu.nav.dialog, None);
            assert!(menu.preferences.transfer.checked.is_none());

            import(&mut menu, &fixture, &file);
            assert_eq!(menu.nav.dialog, Some(MenuDialog::SettingsImport));
        }
    }
}

#[test]
fn presses_are_ignored_while_an_operation_runs() {
    let (mut menu, fixture) = fixture();
    menu.activate(IMPORT);
    assert!(menu.view().settings_transfer.busy);
    menu.activate(IMPORT);
    menu.activate(EXPORT);
    fixture.picks.send(Ok(None)).unwrap();
    finish(&mut menu);
    assert_eq!(menu.nav.dialog, None, "cancelling the picker says nothing");
    assert!(!menu.layout.settings_exports_dir().exists());
}

#[test]
fn a_rejected_file_or_picker_failure_shows_a_notice_and_changes_nothing() {
    let (mut menu, fixture) = fixture();
    let before = Arc::clone(&menu.preferences.settings_options);
    let broken = menu.layout.user_data_root.join("broken.json");
    std::fs::create_dir_all(broken.parent().unwrap()).unwrap();
    std::fs::write(&broken, "{").unwrap();
    for answer in [Ok(Some(broken)), Err("No picker.".to_owned())] {
        menu.activate(IMPORT);
        fixture.picks.send(answer).unwrap();
        finish(&mut menu);
        assert_eq!(menu.nav.dialog, Some(MenuDialog::Notice));
        assert!(menu.message.is_some());
        menu.activate(MenuAction::DismissDialog);
        assert_eq!(menu.preferences.settings_options, before);
    }
}
