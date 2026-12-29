use super::{
    BindingId, SETTINGS_OPTIONS, SettingId, SettingKind, SettingsGroup, SettingsOptions,
    bindings::{BINDINGS, DeviceRow},
    layout::SettingPanel,
    volume_settings,
};
use crate::menu::settings_sections::{SECTION_DEFINITIONS, SETTINGS_TABS, SettingSection};
use std::collections::BTreeSet;

#[test]
fn fog_defaults_on_in_older_settings_and_resets_with_video() {
    let id = SettingId::RenderFog;
    let mut settings = SettingsOptions::decode(br#"{"values":{"render_clouds":0}}"#).unwrap();
    assert_eq!(settings.value(id), 1);
    settings.set(id.index(), 0);
    let mut saved = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
    assert_eq!(saved.value(id), 0);
    saved.reset_group(SettingsGroup::Video);
    assert_eq!(saved.value(id), 1);
}

/// Older files keep vanilla visuals, and each new video option persists and resets with Video.
#[test]
fn performance_video_options_default_persist_and_reset() {
    for (id, default) in [
        (SettingId::FastRender, 0),
        (SettingId::FastMath, 0),
        (SettingId::Particles, 0),
        (SettingId::EntityShadows, 1),
        (SettingId::FogStart, 0),
        (SettingId::RainSnow, 1),
        (SettingId::Stars, 1),
        (SettingId::SunMoon, 1),
        (SettingId::AnimatedTextures, 1),
    ] {
        let mut settings = SettingsOptions::decode(br#"{"values":{}}"#).unwrap();
        assert_eq!(settings.value(id), default, "{id:?}");
        assert!(settings.set(id.index(), 1 - default));
        let mut saved = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(saved.value(id), 1 - default, "{id:?}");
        saved.reset_group(SettingsGroup::Video);
        assert_eq!(saved.value(id), default, "{id:?}");
    }
}

#[test]
fn nametag_background_percentage_persists_clamps_and_resets() {
    let id = SettingId::NametagBackgroundOpacity;
    let mut settings = SettingsOptions::default();
    assert_eq!(settings.value(id), id.definition().default);
    for (requested, expected) in [(-1, 0), (0, 0), (50, 50), (100, 100), (101, 100)] {
        settings.set(id.index(), requested);
        settings = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(settings.value(id), expected);
    }
    settings.reset_group(SettingsGroup::Video);
    assert_eq!(settings.value(id), id.definition().default);
}

/// Third-person self visuals are opt-in, so third person stays vanilla until the player enables them.
#[test]
fn third_person_self_visuals_default_off() {
    let mut settings = SettingsOptions::default();
    assert!(!settings.f5_self_visuals());
    settings.set(SettingId::F5SelfVisuals.index(), 1);
    assert!(settings.f5_self_visuals());
}

/// Badge display defaults on and remains independent of advertising this client's presence.
#[test]
fn cinnabar_badge_display_is_independent_and_defaults_on() {
    let mut settings = SettingsOptions::default();
    assert_eq!(settings.value(SettingId::CinnabarBadges), 1);
    settings.set(SettingId::CinnabarVisible.index(), 0);
    assert_eq!(settings.value(SettingId::CinnabarBadges), 1);
    settings.set(SettingId::CinnabarBadges.index(), 0);
    assert_eq!(settings.value(SettingId::CinnabarVisible), 0);
    let network: Vec<_> = SettingPanel::GeneralNetwork
        .options()
        .map(|option| option.id)
        .collect();
    let visibility = network
        .iter()
        .position(|id| *id == SettingId::CinnabarVisible)
        .unwrap();
    assert_eq!(network[visibility + 1], SettingId::CinnabarBadges);
}

#[test]
fn retired_unastar_override_is_ignored_without_losing_other_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(super::SETTINGS_FILE);
    let bytes = br#"{"values":{"experimental_unastar_server":1,"verbose_logging":1}}"#;
    std::fs::write(&path, bytes).unwrap();
    let loaded = SettingsOptions::load(&path);
    assert_eq!(loaded, SettingsOptions::decode(bytes).unwrap());
    assert!(loaded.verbose_logging());
    assert_eq!(SettingId::from_name("experimental_unastar_server"), None);
    loaded.save(&path).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert!(saved["values"].get("experimental_unastar_server").is_none());
}

#[test]
fn registered_ids_keep_names_and_indices_unique_at_string_boundaries() {
    let mut names = BTreeSet::new();
    for (index, option) in SETTINGS_OPTIONS.iter().enumerate() {
        assert!(names.insert(option.name));
        assert_eq!(option.id.index(), index);
        assert_eq!(SettingId::from_name(option.name), Some(option.id));
        assert_eq!(option.id.name(), option.name);
        assert_eq!(SettingId::from_name(&format!("{}#", option.name)), None);
    }
    let mut names = BTreeSet::new();
    for binding in BINDINGS {
        assert!(names.insert(binding.name));
        assert_eq!(BindingId::from_name(binding.name), Some(binding.id));
        assert_eq!(binding.id.name(), binding.name);
        assert_eq!(BindingId::from_name(&format!("{}#", binding.name)), None);
    }
}

/// The wheel toggle occupies the row after Always Sprint and before Macro Modifier.
#[test]
fn wheel_scrolling_row_follows_always_sprint_before_macro_modifier() {
    let keyboard: Vec<_> = SettingPanel::Keyboard.options().map(|row| row.id).collect();
    let sprint = keyboard
        .iter()
        .position(|id| *id == SettingId::AlwaysSprint)
        .unwrap();
    assert_eq!(keyboard[sprint + 1], SettingId::MouseWheelHotbarScrolling);
    assert_eq!(keyboard[sprint + 2], SettingId::MacroModifier);
}

#[test]
fn section_rows_keep_order_and_shared_controls_from_the_registry() {
    for panel in SettingPanel::ALL {
        let rows: Vec<_> = panel.options().collect();
        for (order, row) in rows.iter().enumerate() {
            assert!(row.section.contains(&(*panel, order as u16)));
        }
    }
    let video: Vec<_> = SettingPanel::VideoAccessibility
        .options()
        .map(|row| row.id)
        .collect();
    let accessibility: Vec<_> = SettingPanel::AccessibilityGameplay
        .options()
        .map(|row| row.id)
        .collect();
    assert!(video.contains(&SettingId::CameraShake));
    assert!(accessibility.contains(&SettingId::CameraShake));
    assert_eq!(
        SettingPanel::Audio
            .options()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        volume_settings().map(|row| row.id).collect::<Vec<_>>()
    );
}

#[test]
fn video_groups_frame_pacing_controls_in_overview_and_performance() {
    use SettingId::{FieldOfView, Gamma, MaxFramerate, RenderDistance, Vrr, Vsync};
    let rows = |panel: SettingPanel| panel.options().map(|row| row.id).collect::<Vec<_>>();
    assert_eq!(
        rows(SettingPanel::VideoOverview),
        [FieldOfView, RenderDistance, Gamma, MaxFramerate, Vsync]
    );
    assert!(rows(SettingPanel::VideoPerformance).starts_with(&[MaxFramerate, Vsync, Vrr]));
    assert!(
        rows(SettingPanel::VideoDisplay)
            .iter()
            .all(|id| !matches!(id, Vsync | Vrr))
    );
}

/// Keeps the outer range, optional drawer and near-detail radius beside each other.
#[test]
fn far_terrain_distance_controls_are_adjacent() {
    let rows: Vec<_> = SettingPanel::VideoPerformance
        .options()
        .map(|row| row.id)
        .collect();
    let at = rows
        .iter()
        .position(|id| *id == SettingId::RenderDistance)
        .unwrap();
    assert_eq!(
        &rows[at..at + 3],
        &[
            SettingId::RenderDistance,
            SettingId::FarTerrain,
            SettingId::FullDetailDistance
        ]
    );
}

/// The controls that size and rebuild the world image stay together.
#[test]
fn resolution_controls_are_adjacent() {
    let rows: Vec<_> = SettingPanel::VideoPerformance
        .options()
        .map(|row| row.id)
        .collect();
    let at = rows
        .iter()
        .position(|id| *id == SettingId::RenderResolution)
        .unwrap();
    assert_eq!(
        &rows[at..at + 3],
        &[
            SettingId::RenderResolution,
            SettingId::Upscaling,
            SettingId::DynamicResolution
        ]
    );
}

#[test]
fn every_reset_changes_only_its_registered_members_and_keeps_bindings() {
    for group in [
        SettingsGroup::Video,
        SettingsGroup::Accessibility,
        SettingsGroup::Audio,
        SettingsGroup::Chat,
        SettingsGroup::Discord,
    ] {
        let mut options = SettingsOptions::default();
        for row in SETTINGS_OPTIONS {
            if !matches!(row.kind, SettingKind::Host) {
                let changed = if row.default == row.min {
                    row.max
                } else {
                    row.min
                };
                options.set(row.id.index(), changed);
            }
        }
        let before = options.clone();
        assert!(options.reset_group(group));
        for row in SETTINGS_OPTIONS {
            let expected = if row.reset_group.contains(&group) {
                SettingsOptions::default().value(row.id)
            } else {
                before.value(row.id)
            };
            assert_eq!(options.value(row.id), expected, "{:?}: {:?}", group, row.id);
        }
        for binding in BINDINGS {
            assert_eq!(
                options.named_key_control(binding.id),
                before.named_key_control(binding.id)
            );
        }
    }
}

#[test]
fn shared_section_metadata_drives_titles_tabs_and_reset_routes() {
    let mut indices = BTreeSet::new();
    for section in SECTION_DEFINITIONS {
        assert!(indices.insert(section.index));
        assert_eq!(SettingSection::from_name(section.name), Some(section.id));
        assert_eq!(SettingSection::from_index(section.index), Some(section.id));
        if let Some(title) = section.tab_title {
            assert!(SETTINGS_TABS.contains(&(section.name, title)));
        }
    }
    assert_eq!(
        SettingSection::Video.definition().reset_group,
        Some(SettingsGroup::Video)
    );
    assert_eq!(
        SettingSection::Accessibility.definition().reset_group,
        Some(SettingsGroup::Accessibility)
    );
    assert_eq!(
        SettingSection::Sound.definition().reset_group,
        Some(SettingsGroup::Audio)
    );
    assert_eq!(
        SettingSection::Chat.definition().reset_group,
        Some(SettingsGroup::Chat)
    );
    assert_eq!(
        SettingSection::Discord.definition().reset_group,
        Some(SettingsGroup::Discord)
    );
}

#[test]
fn shaders_tab_is_visible() {
    let shaders = SettingSection::Shaders.definition();
    assert!(shaders.tab_title.is_some());
    assert!(SETTINGS_TABS.iter().any(|(name, _)| *name == shaders.name));
    let position = |section: SettingSection| {
        SECTION_DEFINITIONS
            .iter()
            .position(|row| row.id == section)
            .unwrap()
    };
    assert_eq!(
        position(SettingSection::Shaders),
        position(SettingSection::Video) + 1
    );
    assert_eq!(
        position(SettingSection::Mods),
        position(SettingSection::GlobalTexturePack) + 1
    );
}

#[test]
fn persisted_setting_and_binding_names_survive_reload_with_host_values_excluded() {
    let saved = br#"{"schema":1,"values":{"gamma":65,"camera_shake":0,"full_screen":1,"gui_scale":3},"keys":{"key.drop":69,"key.screenshot":70,"gamepad:key.emote":521}}"#;
    let options = SettingsOptions::decode(saved).unwrap();
    assert_eq!(options.value(SettingId::Gamma), 65);
    assert_eq!(options.value(SettingId::CameraShake), 0);
    assert_eq!(
        options.named_key_control(BindingId::Drop),
        Some(semantic_input::PhysicalControl::KeyboardUsage(69))
    );
    assert_eq!(
        options.named_key_control(BindingId::Screenshot),
        Some(semantic_input::PhysicalControl::KeyboardUsage(70))
    );
    assert_eq!(
        options.key_control(BindingId::Emote.row(true).unwrap()),
        Some(semantic_input::PhysicalControl::GamepadButton(9))
    );
    let encoded = serde_json::to_value(&options).unwrap();
    assert_eq!(encoded["values"][SettingId::Gamma.name()], 65);
    assert!(
        encoded["values"]
            .get(SettingId::FullScreen.name())
            .is_none()
    );
    assert!(encoded["values"].get(SettingId::GuiScale.name()).is_none());
    let reloaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
    assert_eq!(options, reloaded);
}

#[test]
fn binding_projections_keep_every_device_row_contiguous_and_unique() {
    for gamepad in [false, true] {
        let mut actions = BTreeSet::new();
        let mut extras = BTreeSet::new();
        for binding in BINDINGS {
            let row = if gamepad {
                binding.gamepad
            } else {
                binding.keyboard
            };
            match row {
                Some(DeviceRow::Action(index)) => {
                    assert!(actions.insert(index));
                }
                Some(DeviceRow::Extra(index, _)) => {
                    assert!(extras.insert(index));
                }
                None => {
                    assert_eq!(binding.id.row(gamepad), None);
                }
            }
        }
        assert_eq!(actions, (0..actions.len()).collect::<BTreeSet<_>>());
        assert_eq!(extras, (0..extras.len()).collect::<BTreeSet<_>>());
    }
}

#[test]
fn chat_color_codes_and_swatch_choices_share_one_palette() {
    let mut options = SettingsOptions::default();
    for (index, color) in super::chat::CHAT_PALETTE.iter().enumerate() {
        options.set(SettingId::ChatColor.index(), index as i32);
        assert_eq!(options.chat_color_code(), color.code);
        assert_eq!(
            super::chat::CHAT_COLORS[index].label,
            super::chat::MENTIONS_COLORS[index].label
        );
    }
}

/// Saved keys of settings that were removed; old files holding them must still load.
const RETIRED: &[&str] = &[
    "chat_typeface",
    "content_log_gui_level",
    "gamepad_cursor_sensitivity",
    "actionbar_text_background_opacity",
    "show_auto_save_icon",
    "bubble_particles",
    "keyboard_show_full_keyboard_options",
    "keyboard_mouse_autojump",
    "controller_autojump",
    "hide_tooltips",
    "hide_gamepad_cursor",
    "controller_clear_hotbar",
    "websockets_enabled",
    "websocket_encryption",
    "only_trusted_skins_allowed",
    "pause_option_toggle",
    "ecomode_toggle",
    "script_debugger_passcode_required",
    "script_debugger_auto_attach",
    "editor_collect_network_metrics",
    "serverbound_client_diagnostics_enabled",
    "script_watchdog_spike_warning",
    "script_watchdog_slow_warning",
    "device_info_use_memory_tier_override",
    "debug_text_filtering_use_delay_sec_override",
    "content_log_file",
    "content_log_gui",
    "content_log_gui_show_on_errors",
    "enable_gameplay_subtitles",
    "hide_own_gameplay_subtitles",
    "hide_ambient_gameplay_subtitles",
    "enable_ui_text_to_speech",
    "enable_chat_text_to_speech",
    "enable_open_chat_message",
    "hide_endflash",
    "enable_dithering_blocks",
    "enable_dithering_mobs",
    "texttospeech_volume",
];

#[test]
fn saved_schema_snapshot_keeps_active_setting_and_binding_keys() {
    let fixture = include_bytes!("../../../tests/data/settings-v1.json");
    let stored: serde_json::Value = serde_json::from_slice(fixture).unwrap();
    let options = SettingsOptions::decode(fixture).unwrap();
    let encoded = serde_json::to_value(&options).unwrap();
    let mut expected: Vec<_> = stored["values"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .filter(|name| !RETIRED.contains(name))
        .collect();
    // Loading an older file also saves the resolution its player already had.
    expected.push(SettingId::RenderResolution.name());
    expected.sort_unstable();
    assert_eq!(
        encoded["values"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(encoded["keys"], stored["keys"]);
    for retired in RETIRED {
        assert!(SettingId::from_name(retired).is_none(), "{retired}");
        assert!(encoded["values"].get(retired).is_none(), "{retired}");
    }
    for name in stored["values"]
        .as_object()
        .unwrap()
        .keys()
        .filter(|name| !RETIRED.contains(&name.as_str()))
    {
        let id = SettingId::from_name(name).expect("saved setting must remain registered");
        assert_eq!(
            options.value(id),
            encoded["values"][name.as_str()].as_i64().unwrap() as i32
        );
    }
    for name in stored["keys"].as_object().unwrap().keys() {
        let (name, gamepad) = name
            .strip_prefix("gamepad:")
            .map_or((name.as_str(), false), |name| (name, true));
        let id = BindingId::from_name(name).expect("saved binding must remain registered");
        assert_eq!(options.key_control(id.row(gamepad).unwrap()), None);
    }
}

/// Accessibility neither displays nor resets preferences owned by the Chat panel.
#[test]
fn accessibility_keeps_chat_preferences_in_the_chat_panel() {
    let mut settings = SettingsOptions::default();
    for option in SettingPanel::Chat.options() {
        assert!(
            option
                .section
                .iter()
                .all(|(panel, _)| panel.section() != SettingSection::Accessibility)
        );
        let changed = if option.default == option.min {
            option.max
        } else {
            option.min
        };
        assert!(settings.set(option.id.index(), changed));
    }
    settings.set(SettingId::ToastNotificationDuration.index(), 1);
    let before = settings.clone();
    assert!(settings.reset_group(SettingsGroup::Accessibility));
    for option in SettingPanel::Chat.options() {
        assert_eq!(settings.value(option.id), before.value(option.id));
    }
    assert_eq!(
        settings.value(SettingId::ToastNotificationDuration),
        SettingId::ToastNotificationDuration.definition().default
    );
}

/// The dedicated Chat reset includes every displayed preference and preserves other panels.
#[test]
fn chat_panel_reset_restores_shared_values_and_persists_defaults() {
    let mut settings = SettingsOptions::default();
    let chat: BTreeSet<_> = SettingPanel::Chat
        .options()
        .map(|option| option.name)
        .collect();
    let reset: BTreeSet<_> = SettingsGroup::Chat
        .options()
        .map(|option| option.name)
        .collect();
    assert_eq!(chat, reset);
    for option in SettingPanel::Chat.options() {
        let changed = if option.default == option.min {
            option.max
        } else {
            option.min
        };
        assert!(settings.set(option.id.index(), changed));
    }
    let unrelated = SettingId::MainVolume;
    settings.set(unrelated.index(), unrelated.definition().min);
    let saved = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
    for option in SettingPanel::Chat.options() {
        assert_ne!(saved.value(option.id), option.default);
    }
    assert!(settings.reset_group(SettingsGroup::Chat));
    let restored = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
    for option in SettingPanel::Chat.options() {
        assert_eq!(restored.value(option.id), option.default);
    }
    assert_eq!(restored.value(unrelated), unrelated.definition().min);
}

/// The Discord panel and its detailed rows share one reset group.
#[test]
fn discord_panel_reset_restores_all_presence_preferences() {
    let mut settings = SettingsOptions::default();
    let displayed: BTreeSet<_> = SettingPanel::Discord
        .options()
        .chain(SettingPanel::DiscordDetails.options())
        .map(|option| option.name)
        .collect();
    let reset: BTreeSet<_> = SettingsGroup::Discord
        .options()
        .map(|option| option.name)
        .collect();
    assert_eq!(displayed, reset);
    for option in SettingsGroup::Discord.options() {
        let changed = if option.default == option.min {
            option.max
        } else {
            option.min
        };
        assert!(settings.set(option.id.index(), changed));
    }
    assert!(settings.reset_group(SettingsGroup::Discord));
    for option in SettingsGroup::Discord.options() {
        assert_eq!(settings.value(option.id), option.default);
    }
}

/// Old typeface values cannot suppress font sizing or reintroduce a removed selector.
#[test]
fn retired_chat_typeface_is_ignored_without_losing_font_size() {
    let retired = "chat_typeface";
    for legacy in [0, 1] {
        let stored =
            serde_json::json!({"schema": 2, "values": {(retired): legacy, "chat_font_size": 15}});
        let options = SettingsOptions::decode(&serde_json::to_vec(&stored).unwrap()).unwrap();
        assert_eq!(options.chat_font_scale(), 1.5);
        assert!(SettingId::from_name(retired).is_none());
        let saved = serde_json::to_value(&options).unwrap();
        assert!(saved["values"].get(retired).is_none());
        assert_eq!(
            SettingsOptions::decode(&serde_json::to_vec(&saved).unwrap())
                .unwrap()
                .chat_font_scale(),
            1.5
        );
    }
}

/// Vanilla lists Mob Effects in keyboard Controls under its own language key, defaulting to Z.
#[test]
fn mob_effects_defaults_to_z_under_its_vanilla_name() {
    let z = semantic_input::PhysicalControl::KeyboardUsage(0x1d);
    let mut options = SettingsOptions::default();
    assert_eq!(BindingId::MobEffects.name(), "key.mobEffects");
    assert_eq!(super::custom_key_label(BindingId::MobEffects.name()), None);
    assert_eq!(options.named_key_control(BindingId::MobEffects), Some(z));
    let row = BindingId::MobEffects
        .row(false)
        .expect("keyboard Controls row");
    let tab = semantic_input::PhysicalControl::KeyboardUsage(0x2b);
    assert!(options.remap(row, tab));
    let reloaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
    assert_eq!(reloaded.named_key_control(BindingId::MobEffects), Some(tab));
}

/// Vanilla lists Menu Cancel in keyboard Controls under its own language key, defaulting to the
/// Back mouse button, and a remap or unbind persists.
#[test]
fn menu_cancel_defaults_to_mouse_back_under_its_vanilla_name() {
    let back = semantic_input::PhysicalControl::MouseButton(4);
    let mut options = SettingsOptions::default();
    assert_eq!(BindingId::MenuCancel.name(), "key.menuCancel");
    assert_eq!(super::custom_key_label(BindingId::MenuCancel.name()), None);
    assert_eq!(options.named_key_control(BindingId::MenuCancel), Some(back));
    let row = BindingId::MenuCancel
        .row(false)
        .expect("keyboard Controls row");
    let forward = semantic_input::PhysicalControl::MouseButton(5);
    assert!(options.remap(row, forward));
    let reloaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
    assert_eq!(
        reloaded.named_key_control(BindingId::MenuCancel),
        Some(forward)
    );
    assert!(options.unbind_key(row));
    let reloaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
    assert_eq!(reloaded.named_key_control(BindingId::MenuCancel), None);
}

/// Only Menu Cancel refuses the button that clicks menus, and it keeps the control it had.
#[test]
fn menu_cancel_refuses_the_left_button() {
    let left = semantic_input::PhysicalControl::MouseButton(1);
    let right = semantic_input::PhysicalControl::MouseButton(2);
    let mut options = SettingsOptions::default();
    let cancel = BindingId::MenuCancel.row(false).unwrap();
    assert!(options.remap(cancel, right));
    let before = options.clone();
    assert!(!options.remap(cancel, left));
    assert_eq!(options, before);
    assert!(options.remap(BindingId::Inventory.row(false).unwrap(), left));
}

/// A settings file that already locks the player out of menus recovers on load, for good.
#[test]
fn a_saved_left_button_menu_cancel_recovers_on_load() {
    let left = semantic_input::PhysicalControl::MouseButton(1);
    let back = semantic_input::PhysicalControl::MouseButton(4);
    let root = crate::test_support::scratch("menu-cancel-left-button").user_config_root;
    let path = root.join(super::SETTINGS_FILE);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        &path,
        br#"{"keys":{"key.menuCancel":257,"key.inventory":257}}"#,
    )
    .unwrap();
    let loaded = SettingsOptions::load(&path);
    assert_eq!(loaded.named_key_control(BindingId::MenuCancel), Some(back));
    assert_eq!(loaded.named_key_control(BindingId::Inventory), Some(left));
    loaded.save(&path).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(saved["keys"].get(BindingId::MenuCancel.name()).is_none());
    std::fs::remove_dir_all(root).unwrap();
}

/// The recovered default does not take its button from an action the player saved on it.
#[test]
fn a_recovered_menu_cancel_leaves_its_default_to_another_saved_action() {
    let back = semantic_input::PhysicalControl::MouseButton(4);
    let loaded =
        SettingsOptions::decode(br#"{"keys":{"key.menuCancel":257,"key.hotbar.4":260}}"#).unwrap();
    assert_eq!(loaded.named_key_control(BindingId::MenuCancel), None);
    assert_eq!(loaded.named_key_control(BindingId::Hotbar4), Some(back));
}

/// Iris's reload key defaults to R and remaps like other client controls.
#[test]
fn reload_shaders_defaults_to_r_and_remaps() {
    let r = semantic_input::PhysicalControl::KeyboardUsage(0x15);
    let mut options = SettingsOptions::default();
    let row = BindingId::ReloadShaders
        .row(false)
        .expect("reload shaders keyboard row");
    assert_eq!(
        super::custom_key_label(BindingId::ReloadShaders.name()),
        Some("Reload Shaders")
    );
    assert_eq!(options.named_key_control(BindingId::ReloadShaders), Some(r));
    let f5 = semantic_input::PhysicalControl::KeyboardUsage(0x3e);
    assert!(options.remap(row, f5));
    let reloaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
    assert_eq!(
        reloaded.named_key_control(BindingId::ReloadShaders),
        Some(f5)
    );
}

/// An older file that still holds removed settings loads its live values unchanged and drops the
/// removed keys on the next save.
#[test]
fn saved_values_survive_alongside_removed_setting_keys() {
    let mut values = serde_json::Map::new();
    for retired in RETIRED {
        values.insert((*retired).into(), 1.into());
    }
    let live = [
        (SettingId::FilterProfanity, 1),
        (SettingId::AlwaysSprint, 1),
        (SettingId::FieldOfView, 90),
        (SettingId::MainVolume, 40),
    ];
    for (id, value) in live {
        assert_ne!(
            id.definition().default,
            value,
            "{id:?} needs a nondefault value"
        );
        values.insert(id.name().into(), value.into());
    }
    let saved = serde_json::json!({ "schema": super::SETTINGS_SCHEMA, "values": values });
    let options = SettingsOptions::decode(&serde_json::to_vec(&saved).unwrap()).unwrap();
    for (id, value) in live {
        assert_eq!(options.value(id), value, "{id:?}");
    }
    let encoded = serde_json::to_value(&options).unwrap();
    for retired in RETIRED {
        assert!(encoded["values"].get(retired).is_none(), "{retired}");
    }
}

#[test]
fn custom_pack_hotbar_defaults_on_persists_and_sits_in_global_resources() {
    let id = SettingId::CustomPackHotbar;
    let mut settings = SettingsOptions::default();
    assert_eq!(settings.value(id), 1);
    for (requested, expected) in [(-1, 0), (0, 0), (1, 1), (2, 1)] {
        settings.set(id.index(), requested);
        settings = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(settings.value(id), expected);
    }
    assert_eq!(
        SettingPanel::GlobalResources.section(),
        SettingSection::GlobalTexturePack
    );
    let rows: Vec<_> = SettingPanel::GlobalResources
        .options()
        .map(|row| row.id)
        .collect();
    assert_eq!(rows, [SettingId::CustomPackHotbar]);
}

/// Opening the plain inventory is opt-in, so the inventory stays vanilla until the player asks.
#[test]
fn plain_inventory_defaults_off_persists_and_resets_with_the_accessibility_group() {
    let id = SettingId::OpenPlainInventory;
    let mut settings = SettingsOptions::default();
    assert_eq!(settings.value(id), 0);
    settings.set(id.index(), 1);
    settings = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
    assert_eq!(settings.value(id), 1);
    assert!(
        SettingPanel::AccessibilityGameplay
            .options()
            .any(|row| row.id == id)
    );
    settings.reset_group(SettingsGroup::Accessibility);
    assert_eq!(settings.value(id), 0);
}

/// Play on listed servers counts by default, and neither a shared file nor a backup undoes an opt-out.
#[test]
fn an_import_never_turns_play_counting_back_on() {
    let index = SettingId::CountServerPlay.index();
    let defaults = SettingsOptions::default();
    assert_eq!(defaults.value(SettingId::CountServerPlay), 1);
    let mut opted_out = defaults.clone();
    opted_out.set(index, 0);
    let restarted = SettingsOptions::decode(&serde_json::to_vec(&opted_out).unwrap()).unwrap();
    assert_eq!(restarted.value(SettingId::CountServerPlay), 0);
    let mut shared = defaults.encode_transfer().unwrap();
    shared["values"][SettingId::CountServerPlay.name()] = 1.into();
    let mut imported = SettingsOptions::decode_transfer(&shared).unwrap();
    imported.prepare_import(&opted_out).unwrap();
    assert_eq!(imported.value(SettingId::CountServerPlay), 0);
    let mut backup = defaults.clone();
    backup.adopt_runtime_state(&opted_out);
    assert_eq!(
        backup.value(SettingId::CountServerPlay),
        0,
        "restored backup"
    );
}
