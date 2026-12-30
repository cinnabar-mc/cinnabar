use crate::menu::MenuRuntime;
use launcher::menu::settings_options::SettingId;
use launcher::menu::{
    MenuAction,
    settings_options::{SETTINGS_FILE, SettingsOptions, video_presets::VideoPreset},
};

#[test]
fn gyro_calibration_saves_to_profile_and_reset_cancels_sampling() {
    let layout = launcher::test_support::scratch("gyro-calibration");
    let path = layout.server_file().with_file_name(SETTINGS_FILE);
    let skin = crate::player_skin::LocalPlayerSkin::generated_default("Gyro");
    let mut menu = MenuRuntime::new_with_layout(true, Some(2), "Gyro".into(), layout, skin);
    menu.activate(MenuAction::GyroCalibrate);
    assert!(menu.gyro_view().calibrating);
    menu.save_gyro_bias([0.01, 0., 0.]);
    assert!(menu.preferences.settings_apply);
    menu.sync_user_settings(None);
    menu.flush_user_settings().unwrap();
    assert_eq!(
        SettingsOptions::load(&path).gyro().bias_rad_s,
        [0.01, 0., 0.]
    );
    menu.activate(MenuAction::GyroReset);
    assert!(!menu.gyro_view().calibrating);
    menu.sync_user_settings(None);
    menu.flush_user_settings().unwrap();
    assert_eq!(SettingsOptions::load(&path).gyro().bias_rad_s, [0.; 3]);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn preset_action_replaces_controlled_session_overrides_and_saves_the_applied_values() {
    let layout = launcher::test_support::scratch("preset-action");
    let path = layout.server_file().with_file_name(SETTINGS_FILE);
    let skin = crate::player_skin::LocalPlayerSkin::generated_default("Presets");
    let mut menu = MenuRuntime::new_with_layout(true, Some(2), "Presets".into(), layout, skin);
    menu.set_named_option(SettingId::Gamma, 70);
    menu.sync_user_settings(None);
    menu.flush_user_settings().unwrap();
    menu.preferences.settings_apply = false;
    menu.set_session_option(SettingId::Msaa, Some(8));
    menu.set_session_option(SettingId::HideHud, Some(1));
    menu.activate(MenuAction::SettingsVideoPreset(VideoPreset::Quality));
    assert!(menu.preferences.settings_dirty);
    assert!(menu.preferences.settings_apply);
    assert_eq!(
        menu.preferences.settings_options.video_preset(),
        Some(VideoPreset::Quality)
    );
    assert_eq!(
        menu.preferences.settings_options.value(SettingId::Gamma),
        70
    );
    assert_eq!(menu.gui_scale_preference(), Some(2));
    menu.sync_user_settings(None);
    menu.flush_user_settings().unwrap();
    let loaded = SettingsOptions::load(&path);
    assert_eq!(loaded.video_preset(), Some(VideoPreset::Quality));
    assert_eq!(loaded.value(SettingId::Gamma), 70);
    assert_eq!(loaded.value(SettingId::HideHud), 0);
    menu.set_session_option(SettingId::Msaa, None);
    assert_eq!(
        menu.preferences.settings_options.video_preset(),
        Some(VideoPreset::Quality)
    );
    menu.set_named_option(SettingId::MaxFramerate, 60);
    assert_eq!(
        menu.preferences.settings_options.video_preset(),
        Some(VideoPreset::Quality)
    );
    menu.set_named_option(SettingId::SmoothLighting, 0);
    assert_eq!(menu.preferences.settings_options.video_preset(), None);
    menu.activate(MenuAction::SettingsVideoPreset(VideoPreset::Balanced));
    assert_eq!(
        menu.preferences.settings_options.video_preset(),
        Some(VideoPreset::Balanced)
    );
    assert_eq!(
        menu.preferences.settings_options.value(SettingId::HideHud),
        1
    );
    menu.sync_user_settings(None);
    menu.flush_user_settings().unwrap();
    let loaded = SettingsOptions::load(&path);
    assert_eq!(loaded.video_preset(), Some(VideoPreset::Balanced));
    assert_eq!(loaded.value(SettingId::MaxFramerate), 60);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn reapplying_a_preset_replaces_an_override_even_when_effective_values_already_match() {
    let mut menu = MenuRuntime::new(true, 2, "Presets".into());
    menu.activate(MenuAction::SettingsVideoPreset(VideoPreset::Performance));
    menu.set_named_option(SettingId::Msaa, 2);
    menu.set_session_option(SettingId::Msaa, Some(1));
    assert_eq!(
        menu.preferences.settings_options.video_preset(),
        Some(VideoPreset::Performance)
    );
    menu.preferences.settings_dirty = false;
    menu.preferences.settings_apply = false;
    menu.activate(MenuAction::SettingsVideoPreset(VideoPreset::Performance));
    assert!(menu.preferences.settings_dirty);
    assert!(menu.preferences.settings_apply);
    menu.set_session_option(SettingId::Msaa, None);
    assert_eq!(
        menu.preferences.settings_options.video_preset(),
        Some(VideoPreset::Performance)
    );
}
