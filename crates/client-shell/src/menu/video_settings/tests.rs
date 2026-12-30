use launcher_host::video_settings::{FILE_NAME, MAX_FILE_BYTES, load};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use bevy::prelude::{App, IntoScheduleConfigs, MinimalPlugins, Update};

use super::*;
use {
    crate::fullscreen::{apply_runtime_fullscreen_setting, toggle_fullscreen_hotkey},
    client_state::RuntimeSettings,
    launcher::menu::MenuAction,
};

struct ConfigRoot(PathBuf);

impl ConfigRoot {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(std::env::temp_dir().join(format!(
            "cinnabar-video-settings-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }

    fn menu(&self) -> MenuRuntime {
        let mut layout = launcher::test_support::checkout();
        layout.user_config_root = self.0.clone();
        let skin = crate::player_skin::LocalPlayerSkin::generated_default("Steve");
        MenuRuntime::new_with_layout(true, Some(2), "Steve".to_owned(), layout, skin)
    }
}

impl Drop for ConfigRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn missing_preferences_default_and_saved_values_reload() {
    let root = ConfigRoot::new();
    assert_eq!(load(&root.0).unwrap(), SavedVideoSettings::default());
    let expected = SavedVideoSettings {
        fullscreen: true,
        gui_scale: ui::GuiScaleModifier::LegacyOffset(-4),
    };
    save(&root.0, expected).unwrap();
    assert_eq!(load(&root.0).unwrap(), expected);
    let menu = root.menu();
    assert!(menu.view().fullscreen);
    assert_eq!(menu.gui_scale_modifier(), expected.gui_scale);
    assert!(menu.display.fullscreen_change.unwrap());
    assert!(
        !root
            .0
            .join(format!("{FILE_NAME}.tmp-{}", std::process::id()))
            .exists()
    );
}

#[test]
fn changed_values_persist_without_saving_viewport_clamps_or_cli_overrides() {
    let root = ConfigRoot::new();
    let expected = SavedVideoSettings {
        fullscreen: false,
        gui_scale: ui::GuiScaleModifier::LegacyOffset(-4),
    };
    save(&root.0, expected).unwrap();
    let mut menu = root.menu();
    menu.set_gui_scale_preference(Some(4));
    menu.sync_gui_scale(ui::DesktopGuiScale::for_window([1280, 720]));
    let mut app = App::new();
    app.insert_resource(menu)
        .add_systems(Update, persist_video_settings);
    // An unchanged tuple must not cause a write, including after a resize or
    // a fixed capture override. Removing its file makes that observable.
    fs::remove_file(root.0.join(FILE_NAME)).unwrap();
    app.update();
    assert!(!root.0.join(FILE_NAME).exists());
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .activate(MenuAction::SettingsFullscreen(true));
    app.update();
    wait_for_save(&mut app);
    let loaded = load(&root.0).unwrap();
    assert!(loaded.fullscreen);
    assert_eq!(loaded.gui_scale, expected.gui_scale);
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .activate(MenuAction::SettingsScale(
            ui::GuiScalePercent::new(75).unwrap(),
        ));
    app.update();
    wait_for_save(&mut app);
    assert_eq!(
        load(&root.0).unwrap().gui_scale,
        ui::GuiScaleModifier::Percent(ui::GuiScalePercent::new(75).unwrap())
    );
}

#[test]
fn extra_large_ui_actions_persist_without_changing_ordinary_gui_preferences() {
    use launcher::menu::settings_options::{EXTRA_LARGE_UI, SETTINGS_OPTIONS, SettingsGroup};

    let root = ConfigRoot::new();
    let ordinary = SavedVideoSettings {
        fullscreen: false,
        gui_scale: ui::GuiScaleModifier::LegacyOffset(-1),
    };
    save(&root.0, ordinary).unwrap();
    let index = SETTINGS_OPTIONS
        .iter()
        .position(|option| option.name == EXTRA_LARGE_UI)
        .expect("the accessibility toggle is registered") as u16;
    let mut menu = root.menu();
    let fixed = menu.gui_scale_preference();
    assert!(!menu.view().settings_options.extra_large_ui());
    for enabled in [true, false] {
        menu.activate(MenuAction::SettingsOption(index, i32::from(enabled)));
        menu.sync_user_settings(None);
        menu.flush_user_settings().unwrap();
        assert!(
            !menu.preferences.settings_dirty,
            "the real action must save successfully"
        );
        assert_eq!(menu.view().settings_options.extra_large_ui(), enabled);
        assert_eq!(menu.gui_scale_preference(), fixed);
        assert_eq!(menu.gui_scale_modifier(), ordinary.gui_scale);
        assert_eq!(load(&root.0).unwrap(), ordinary);

        // A new runtime must read the persisted toggle and both native preferences.
        let restarted = root.menu();
        assert_eq!(restarted.view().settings_options.extra_large_ui(), enabled);
        assert_eq!(restarted.gui_scale_preference(), fixed);
        assert_eq!(restarted.gui_scale_modifier(), ordinary.gui_scale);
        assert_eq!(restarted.view().fullscreen, ordinary.fullscreen);
    }
    menu.activate(MenuAction::SettingsOption(index, 1));
    menu.activate(MenuAction::SettingsResetGroup(SettingsGroup::AUDIO));
    menu.activate(MenuAction::SettingsConfirmResetGroup(SettingsGroup::AUDIO));
    menu.sync_user_settings(None);
    menu.flush_user_settings().unwrap();
    assert!(root.menu().view().settings_options.extra_large_ui());
    assert_eq!(load(&root.0).unwrap(), ordinary);
    assert_eq!(menu.gui_scale_preference(), fixed);
    assert_eq!(menu.gui_scale_modifier(), ordinary.gui_scale);
}

#[test]
fn a_loaded_fullscreen_preference_applies_to_the_new_window() {
    let root = ConfigRoot::new();
    save(
        &root.0,
        SavedVideoSettings {
            fullscreen: true,
            gui_scale: ui::GuiScaleModifier::LegacyOffset(-2),
        },
    )
    .unwrap();
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<RuntimeSettings>()
        .insert_resource(root.menu())
        .add_systems(Update, apply_runtime_fullscreen_setting);
    let window = app
        .world_mut()
        .spawn((bevy::window::Window::default(), bevy::window::PrimaryWindow))
        .id();
    app.update();
    assert_eq!(
        app.world()
            .get::<bevy::window::Window>(window)
            .unwrap()
            .mode,
        bevy::window::WindowMode::BorderlessFullscreen(bevy::window::MonitorSelection::Current)
    );
    assert!(
        app.world()
            .resource::<RuntimeSettings>()
            .user_settings_update()
            .1
            .video
            .fullscreen
    );
    assert_eq!(
        app.world().resource::<MenuRuntime>().gui_scale_modifier(),
        ui::GuiScaleModifier::LegacyOffset(-2)
    );
}

#[test]
fn f11_can_disable_a_loaded_fullscreen_preference_and_saves_it() {
    use bevy::{
        input::{
            ButtonState,
            keyboard::{Key, KeyboardInput, NativeKey},
        },
        prelude::KeyCode,
    };
    let root = ConfigRoot::new();
    save(
        &root.0,
        SavedVideoSettings {
            fullscreen: true,
            gui_scale: ui::GuiScaleModifier::LegacyOffset(-2),
        },
    )
    .unwrap();
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_message::<KeyboardInput>()
        .init_resource::<RuntimeSettings>()
        .insert_resource(root.menu())
        .add_systems(
            Update,
            (
                toggle_fullscreen_hotkey,
                apply_runtime_fullscreen_setting,
                persist_video_settings,
            )
                .chain(),
        );
    let window = app
        .world_mut()
        .spawn((bevy::window::Window::default(), bevy::window::PrimaryWindow))
        .id();
    app.world_mut().write_message(KeyboardInput {
        key_code: KeyCode::F11,
        logical_key: Key::Unidentified(NativeKey::Unidentified),
        state: ButtonState::Pressed,
        text: None,
        repeat: false,
        window,
    });
    app.update();
    wait_for_save(&mut app);
    assert!(!load(&root.0).unwrap().fullscreen);
    let restarted = root.menu();
    assert!(!restarted.view().fullscreen);
    assert_eq!(
        restarted.gui_scale_modifier(),
        ui::GuiScaleModifier::LegacyOffset(-2)
    );
    assert_eq!(
        app.world()
            .get::<bevy::window::Window>(window)
            .unwrap()
            .mode,
        bevy::window::WindowMode::Windowed
    );
}

#[test]
fn malformed_and_oversized_files_return_errors_without_overwriting_them() {
    let root = ConfigRoot::new();
    fs::create_dir_all(&root.0).unwrap();
    let path = root.0.join(FILE_NAME);
    fs::write(&path, br#"{"fullscreen": "yes"}"#).unwrap();
    assert!(load(&root.0).is_err());
    assert!(root.menu().view().message.is_some());
    assert_eq!(fs::read(&path).unwrap(), br#"{"fullscreen": "yes"}"#);
    fs::write(&path, vec![b' '; MAX_FILE_BYTES as usize + 1]).unwrap();
    assert!(load(&root.0).is_err());
}

/// Waits for the worker's acknowledgment while driving the normal persistence system.
fn wait_for_save(app: &mut App) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        app.update();
        let menu = app.world().resource::<MenuRuntime>();
        let current = SavedVideoSettings {
            fullscreen: menu.display.fullscreen,
            gui_scale: menu.display.gui_scale,
        };
        if menu.display.last_saved_video_settings == current {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "video settings were not acknowledged"
        );
        std::thread::yield_now();
    }
}

#[test]
fn a_failed_video_tuple_retries_without_another_edit() {
    let root = ConfigRoot::new();
    let mut menu = root.menu();
    menu.display.gui_scale = ui::GuiScaleModifier::LegacyOffset(1);
    let settings = menu.video_preferences();
    let mut first = true;
    menu.display.video_settings_writer = Some(
        writer::Writer::new(move |_| {
            if std::mem::take(&mut first) {
                Err("storage unavailable".to_owned())
            } else {
                Ok(())
            }
        })
        .unwrap(),
    );
    let mut app = App::new();
    app.insert_resource(menu)
        .add_systems(Update, persist_video_settings);
    test_time::eventually("video save failed", || {
        app.update();
        app.world()
            .resource::<MenuRuntime>()
            .display
            .failed_video_settings_save
            .is_some()
    });
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .display
        .failed_video_settings_save = Some((settings, Instant::now()));
    test_time::eventually("video save retried", || {
        app.update();
        app.world()
            .resource::<MenuRuntime>()
            .display
            .last_saved_video_settings
            == settings
    });
}

#[test]
fn a_pending_video_write_can_return_to_the_last_saved_value() {
    use std::{sync::mpsc, time::Duration};

    let root = ConfigRoot::new();
    let mut menu = root.menu();
    let original = menu.display.last_saved_video_settings;
    let (saved_tx, saved_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let mut first = true;
    menu.display.video_settings_writer = Some(
        writer::Writer::new(move |settings| {
            saved_tx.send(settings).unwrap();
            if first {
                first = false;
                release_rx.recv().unwrap();
            }
            Ok(())
        })
        .unwrap(),
    );
    menu.display.gui_scale = ui::GuiScaleModifier::Percent(ui::GuiScalePercent::new(101).unwrap());
    let mut app = App::new();
    app.insert_resource(menu)
        .add_systems(Update, persist_video_settings);
    app.update();
    let first = saved_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .display
        .gui_scale = original.gui_scale;
    app.update();
    release_tx.send(()).unwrap();
    assert_ne!(first, original);
    assert_eq!(
        saved_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        original
    );
}

#[test]
fn gui_scale_drag_saves_when_the_pointer_releases() {
    use launcher::menu::{settings_options::SettingId, view::SettingsSliderPointer};
    use ui::{GuiScaleModifier, GuiScalePercent};

    let root = ConfigRoot::new();
    let mut app = App::new();
    let mut menu = root.menu();
    menu.preferences.settings.slider_pointer = Some(SettingsSliderPointer {
        option: SettingId::GuiScale.index() as u16,
        fraction: 0.0,
        mouse_input: true,
        captured_track: None,
    });
    menu.set_gui_scale_percent(GuiScalePercent::new(1).unwrap());
    app.insert_resource(menu)
        .add_systems(Update, persist_video_settings);
    app.update();
    assert!(!root.0.join(FILE_NAME).exists());
    let percent = GuiScalePercent::new(135).unwrap();
    let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
    menu.set_gui_scale_percent(percent);
    menu.preferences.settings.slider_pointer = None;
    wait_for_save(&mut app);
    assert_eq!(
        load(&root.0).unwrap().gui_scale,
        GuiScaleModifier::Percent(percent)
    );
}

#[test]
fn shutdown_reports_the_final_video_save_failure() {
    let root = ConfigRoot::new();
    let mut menu = root.menu();
    menu.display.video_settings_writer =
        Some(writer::Writer::new(|_| Err("disk full".into())).unwrap());
    menu.set_gui_scale_percent(ui::GuiScalePercent::new(1).unwrap());
    let error = menu.flush_user_settings().unwrap_err();
    assert!(error.to_string().contains("disk full"));
}

#[test]
fn gui_scale_drag_flushes_video_preferences_on_shutdown() {
    use launcher::menu::{settings_options::SettingId, view::SettingsSliderPointer};
    use ui::{GuiScaleModifier, GuiScalePercent};

    let root = ConfigRoot::new();
    let percent = GuiScalePercent::new(142).unwrap();
    {
        let mut menu = root.menu();
        menu.preferences.settings.slider_pointer = Some(SettingsSliderPointer {
            option: SettingId::GuiScale.index() as u16,
            fraction: percent.fraction(),
            mouse_input: true,
            captured_track: None,
        });
        menu.set_gui_scale_percent(percent);
        let mut app = App::new();
        app.insert_resource(menu)
            .add_systems(Update, persist_video_settings);
        app.update();
        assert!(!root.0.join(FILE_NAME).exists());
    }
    assert_eq!(
        load(&root.0).unwrap().gui_scale,
        GuiScaleModifier::Percent(percent)
    );
}

#[test]
fn video_and_accessibility_group_resets_restore_default_gui_scale() {
    use launcher::menu::{MenuScreen, settings_options::SettingsGroup};
    use ui::{GuiScaleModifier, GuiScalePercent};

    for group in [SettingsGroup::VIDEO, SettingsGroup::ACCESSIBILITY] {
        let root = ConfigRoot::new();
        let mut menu = root.menu();
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        menu.set_gui_scale_percent(GuiScalePercent::new(180).unwrap());
        menu.set_gui_scale_preference(Some(3));
        menu.activate(MenuAction::SettingsResetGroup(group));
        menu.activate(MenuAction::SettingsConfirmResetGroup(group));
        assert_eq!(menu.gui_scale_preference(), None);
        assert_eq!(menu.gui_scale_modifier(), GuiScaleModifier::default());
        assert_eq!(menu.view().gui_scale_percent, GuiScalePercent::DEFAULT);
        assert!(!menu.view().gui_scale_modified);
    }
}
