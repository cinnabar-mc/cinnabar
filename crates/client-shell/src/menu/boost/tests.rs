use bevy::prelude::*;
use client_state::RuntimeSettings;

use super::*;
use launcher::menu::settings_options::{SETTINGS_FILE, SettingsOptions, frame_rate_limit};

fn menu(test: &str) -> MenuRuntime {
    let layout = launcher::test_support::scratch(test);
    let skin = crate::player_skin::LocalPlayerSkin::generated_default("Boost");
    MenuRuntime::new_with_layout(true, Some(2), "Boost".into(), layout, skin)
}

#[test]
fn measured_profile_reaches_runtime_and_temporary_changes_never_save() {
    let mut app = App::new();
    app.insert_resource(menu("boost-trial"))
        .init_resource::<RuntimeSettings>()
        .add_systems(
            Update,
            |mut menu: ResMut<MenuRuntime>, runtime: ResMut<RuntimeSettings>| {
                menu.sync_user_settings(Some(runtime));
            },
        );
    let profile = Profile {
        resolution: 50,
        cap: frame_rate_limit(60),
    };
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.preview_boost(Some(profile));
        menu.set_named_option(SettingId::Gamma, 65);
    }
    app.update();
    let current = |app: &App| {
        Profile::from_video(
            &app.world()
                .resource::<RuntimeSettings>()
                .user_settings_update()
                .1
                .video,
        )
    };
    assert_eq!(current(&app), profile);
    let settings = {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.flush_user_settings().unwrap();
        let settings = SettingsOptions::load(&menu.config_path.with_file_name(SETTINGS_FILE));
        menu.preview_boost(None);
        settings
    };
    assert_eq!(settings.value(SettingId::Gamma), 65);
    assert_eq!(
        Profile::from_video(&settings.user_settings().video),
        Profile::from_video(&SettingsOptions::default().user_settings().video)
    );
    app.update();
    assert_eq!(
        current(&app),
        Profile::from_video(&settings.user_settings().video)
    );
}

#[test]
fn undo_preserves_unset_resolution_and_a_later_manual_fps_cap() {
    let mut menu = menu("boost-undo");
    let original = menu
        .settings_options
        .option_preference(SettingId::RenderResolution.index());
    let before = Profile::from_video(&menu.settings_options.user_settings().video);
    let after = Profile {
        resolution: 50,
        cap: frame_rate_limit(60),
    };

    menu.apply_boost(before, after);
    assert_eq!(
        Profile::from_video(&menu.settings_options.user_settings().video),
        after
    );
    menu.set_named_option(SettingId::MaxFramerate, 90);
    menu.set_named_option(SettingId::Gamma, 70);
    assert!(menu.undo_boost());
    assert_eq!(
        menu.settings_options
            .option_preference(SettingId::RenderResolution.index()),
        original
    );
    assert_eq!(menu.settings_options.value(SettingId::MaxFramerate), 90);
    assert_eq!(menu.settings_options.value(SettingId::Gamma), 70);
    assert!(!menu.undo_boost());
}

#[test]
fn undo_keeps_the_fps_cap_explicitly_selected_by_a_later_preset() {
    let mut menu = menu("boost-preset-undo");
    menu.set_named_option(SettingId::MaxFramerate, 60);
    let before = Profile::from_video(&menu.settings_options.user_settings().video);
    menu.apply_boost(
        before,
        Profile {
            resolution: 50,
            cap: frame_rate_limit(FRAME_RATE_UNLIMITED),
        },
    );
    menu.activate(launcher::menu::MenuAction::SettingsVideoPreset(
        VideoPreset::Quality,
    ));
    assert!(menu.undo_boost());
    assert_eq!(
        menu.settings_options.value(SettingId::MaxFramerate),
        FRAME_RATE_UNLIMITED
    );
}
