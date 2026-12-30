use super::*;
use crate::menu::settings_options::SettingsGroup;
use std::collections::BTreeSet;

use super::SettingId;
use HardwareTier::{High, Low, Mid};

/// Looks up the same option index used by UI edits and persistence.
fn index(name: &str) -> usize {
    SETTINGS_OPTIONS
        .iter()
        .position(|option| option.name == name)
        .unwrap()
}

/// Supplies both desktop and shared-memory recommendations to the preset resolver.
fn device(ram_gib: u64, gpu_gib: u64) -> ui::RenderDistanceDevice {
    ui::RenderDistanceDevice {
        physical_memory_bytes: ram_gib << 30,
        dedicated_graphics_memory_bytes: gpu_gib << 30,
        use_full_graphics_memory: false,
    }
}

/// Settings on an unnamed device. Explicit distances keep cases independent of the Android cap.
fn settings_on(tier: HardwareTier, recommended: u8, native_maximum: u8) -> SettingsOptions {
    let mut settings = SettingsOptions::default();
    settings.set_detected_hardware(DetectedHardware {
        tier,
        adapter: None,
    });
    settings.set_render_distance_defaults(ui::RenderDistanceDefaults {
        recommended,
        native_maximum,
    });
    settings
}

/// Devices as name, tier, recommended distance, RAM distance limit and each preset's distance.
const DEVICES: [(&str, HardwareTier, u8, u8, [i32; VideoPreset::ALL.len()]); 9] = [
    ("unknown", Low, 5, 5, [5, 5, 5, 5, 5]),
    ("2 GB shared", Low, 9, 14, [6, 9, 9, 14, 14]),
    ("Android", Low, 8, 64, [6, 8, 8, 16, 24]),
    ("UHD 620 8 GB", Low, 10, 51, [6, 10, 10, 16, 24]),
    ("MX150 2 GB", Low, 25, 51, [6, 12, 25, 25, 25]),
    ("Apple M1 8 GB", Mid, 10, 51, [6, 10, 10, 24, 48]),
    ("GTX 1650 4 GB", Mid, 28, 51, [6, 12, 28, 28, 48]),
    ("M4 Max 64 GB", High, 10, 96, [6, 10, 10, 32, 64]),
    ("RTX 4060 8 GB", High, 48, 96, [6, 12, 48, 48, 64]),
];

#[test]
fn every_preset_has_one_valid_value_for_every_controlled_setting() {
    let mut names = BTreeSet::new();
    let mut columns = BTreeSet::new();
    for preset in VideoPreset::ALL {
        assert!(columns.insert(preset.index()));
    }
    assert_eq!(
        columns,
        (0..VideoPreset::ALL.len()).collect::<BTreeSet<_>>()
    );
    let settings = SettingsOptions::default();
    for option in PRESET_OPTIONS {
        assert!(
            names.insert(option.id),
            "duplicate preset option {:?}",
            option.id
        );
        let definition = SETTINGS_OPTIONS[option.index()];
        for preset in VideoPreset::ALL {
            let value = option.value(&settings, preset);
            assert!(
                (definition.min..=definition.max).contains(&value),
                "{:?}: {preset:?}",
                option.id
            );
            assert_eq!((value - definition.min) % definition.step, 0);
            let mut applied = settings.clone();
            applied.apply_video_preset(preset);
            assert_eq!(
                applied.value(option.id),
                value,
                "{:?}: {preset:?}",
                option.id
            );
        }
    }
}

#[test]
fn balanced_matches_all_defaults_and_keeps_the_device_recommendation_live() {
    for device_input in [
        ui::RenderDistanceDevice::default(),
        device(8, 0),
        device(16, 4),
        device(32, 8),
    ] {
        for counts in [
            vec![1],
            vec![1, 4],
            ui::ANTI_ALIASING_SAMPLE_COUNTS.to_vec(),
        ] {
            let mut defaults = SettingsOptions::default();
            defaults.set_render_distance_device(device_input);
            defaults.set_anti_aliasing_support(ui::AntiAliasingSupport::from_counts(counts));
            assert_eq!(defaults.video_preset(), Some(VideoPreset::Balanced));
            let mut settings = defaults.clone();
            settings.apply_video_preset(VideoPreset::Quality);
            settings.apply_video_preset(VideoPreset::Balanced);
            assert_eq!(settings, defaults);
            assert_eq!(settings.user_settings(), defaults.user_settings());
            settings.set_render_distance_device(device(8, 4));
            assert_eq!(
                settings.value(SettingId::RenderDistance),
                settings.render_distance_defaults().recommended as i32
            );
            assert_eq!(settings.video_preset(), Some(VideoPreset::Balanced));
        }
    }
}

#[test]
fn presets_size_distance_by_tier_and_reserve_eight_samples_for_ultra() {
    for (device, tier, recommended, native_maximum, distances) in DEVICES {
        let mut settings = settings_on(tier, recommended, native_maximum);
        let samples = [1, 1, 1, 4, 8];
        for (preset, (distance, samples)) in VideoPreset::ALL
            .into_iter()
            .zip(distances.into_iter().zip(samples))
        {
            settings.apply_video_preset(preset);
            assert_eq!(
                (
                    settings.value(SettingId::RenderDistance),
                    settings.value(SettingId::Msaa)
                ),
                (distance, samples),
                "{device}: {preset:?}"
            );
        }
    }
}

/// Quality once rendered less than Balanced on Low-tier cards with their own memory.
#[test]
fn render_distance_never_decreases_from_lighter_to_heavier_presets() {
    for (device, tier, recommended, native_maximum, _) in DEVICES {
        let mut settings = settings_on(tier, recommended, native_maximum);
        let distances = VideoPreset::ALL.map(|preset| {
            settings.apply_video_preset(preset);
            settings.value(SettingId::RenderDistance)
        });
        assert!(distances.is_sorted(), "{device}: {distances:?}");
    }
}

/// Equal rows would highlight the wrong preset, even where device limits flatten distance and MSAA.
#[test]
fn every_preset_is_distinct_on_every_device() {
    for (device, tier, recommended, native_maximum, _) in DEVICES {
        for counts in [
            vec![1],
            vec![1, 4],
            ui::ANTI_ALIASING_SAMPLE_COUNTS.to_vec(),
        ] {
            let mut settings = settings_on(tier, recommended, native_maximum);
            settings.set_anti_aliasing_support(ui::AntiAliasingSupport::from_counts(counts));
            let mut seen = BTreeSet::new();
            for preset in VideoPreset::ALL {
                settings.apply_video_preset(preset);
                assert_eq!(settings.video_preset(), Some(preset), "{device}");
                let values: Vec<_> = PRESET_OPTIONS
                    .iter()
                    .map(|option| settings.value(option.id))
                    .collect();
                assert!(seen.insert(values), "{device}: {preset:?}");
            }
        }
    }
}

#[test]
fn light_presets_turn_effects_off_and_heavy_presets_turn_them_on() {
    for (preset, enabled) in [
        (VideoPreset::Minimum, 0),
        (VideoPreset::Performance, 0),
        (VideoPreset::Quality, 1),
        (VideoPreset::Ultra, 1),
    ] {
        let mut settings = settings_on(High, 10, 96);
        settings.set(SettingId::ChunkOcclusionCulling.index(), 0);
        settings.apply_video_preset(preset);
        for id in [
            SettingId::GraphicsMode,
            SettingId::SmoothLighting,
            SettingId::FancySkies,
            SettingId::RenderClouds,
            SettingId::TransparentLeaves,
        ] {
            assert_eq!(settings.value(id), enabled, "{id:?}: {preset:?}");
        }
        assert_eq!(settings.value(SettingId::ChunkOcclusionCulling), 1);
    }
}

/// Two edge filters at once cost frame rate and blur without smoothing more.
#[test]
fn presets_never_stack_smaa_on_msaa() {
    for (device, tier, recommended, native_maximum, _) in DEVICES {
        for counts in [
            vec![1],
            vec![1, 8],
            vec![1, 4],
            ui::ANTI_ALIASING_SAMPLE_COUNTS.to_vec(),
        ] {
            let mut settings = settings_on(tier, recommended, native_maximum);
            settings.set_anti_aliasing_support(ui::AntiAliasingSupport::from_counts(counts));
            for preset in VideoPreset::ALL {
                settings.apply_video_preset(preset);
                let msaa = settings.value(SettingId::Msaa) > 1;
                let smaa = settings.user_settings().video.smaa_mode == ui::SmaaMode::Smaa;
                assert!(!(msaa && smaa), "{device}: {preset:?}");
                let heavy = matches!(preset, VideoPreset::Quality | VideoPreset::Ultra);
                assert_eq!(msaa || smaa, heavy, "{device}: {preset:?}");
            }
        }
    }
}

/// Quality falls back to a lower stop when the device skips 4×.
#[test]
fn quality_caps_msaa_on_every_tier() {
    for tier in [Low, Mid, High] {
        for (counts, samples) in [
            (ui::ANTI_ALIASING_SAMPLE_COUNTS.to_vec(), 4),
            (vec![1, 2, 8], 2),
            (vec![1, 8], 1),
        ] {
            let mut settings = settings_on(tier, 10, 51);
            settings.set_anti_aliasing_support(ui::AntiAliasingSupport::from_counts(counts));
            settings.apply_video_preset(VideoPreset::Quality);
            assert_eq!(settings.value(SettingId::Msaa), samples, "{tier:?}");
        }
    }
}

#[test]
fn quality_keeps_full_distance_on_high_tier_devices() {
    for (recommended, native_maximum, distance) in [
        (16, 51, 32),
        (25, 51, 32),
        (35, 77, 35),
        (48, 96, 48),
        (80, 96, 64),
        (10, 20, 20),
    ] {
        let mut settings = settings_on(High, recommended, native_maximum);
        settings.apply_video_preset(VideoPreset::Quality);
        assert_eq!(settings.value(SettingId::RenderDistance), distance);
        assert_eq!(settings.video_preset(), Some(VideoPreset::Quality));
    }
}

/// The adapter name must never reach the settings file.
#[test]
fn detected_hardware_is_never_saved() {
    let mut settings = SettingsOptions::default();
    let unidentified = serde_json::to_value(&settings).unwrap();
    settings.set_detected_hardware(DetectedHardware {
        tier: High,
        adapter: Some("Apple M4 Max".into()),
    });
    assert_eq!(serde_json::to_value(&settings).unwrap(), unidentified);
}

#[test]
fn presets_never_control_frame_pacing_or_render_resolution() {
    for id in [
        SettingId::MaxFramerate,
        SettingId::Vsync,
        SettingId::Vrr,
        SettingId::Reflex,
        SettingId::RenderResolution,
    ] {
        assert!(!VideoPreset::controls(id), "{id:?}");
    }
}

#[test]
fn editing_each_controlled_setting_derives_custom_and_restoring_it_recovers_the_preset() {
    for preset in VideoPreset::ALL {
        for option in PRESET_OPTIONS {
            // Presets differ in several settings here, so one edit cannot reach another preset.
            let mut settings = settings_on(High, 10, 96);
            settings.apply_video_preset(preset);
            let index = option.index();
            let original = settings.get(index);
            let definition = SETTINGS_OPTIONS[index];
            let other = if original == definition.min {
                definition.max
            } else {
                definition.min
            };
            assert!(settings.set(index, other));
            assert_eq!(settings.video_preset(), None, "{:?}: {preset:?}", option.id);
            settings.set(index, original);
            assert_eq!(settings.video_preset(), Some(preset));
        }
    }
}

#[test]
fn switching_presets_preserves_vsync() {
    for vsync in [false, true] {
        let mut settings = SettingsOptions::default();
        settings.set(SettingId::Vsync.index(), i32::from(vsync));
        for preset in VideoPreset::ALL
            .into_iter()
            .chain(VideoPreset::ALL.into_iter().rev())
        {
            settings.apply_video_preset(preset);
            assert_eq!(
                settings.user_settings().video.vsync,
                vsync.into(),
                "{preset:?}"
            );
            assert_eq!(settings.video_preset(), Some(preset));

            let loaded = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
            assert_eq!(
                loaded.user_settings().video.vsync,
                vsync.into(),
                "{preset:?}"
            );
            assert_eq!(loaded.video_preset(), Some(preset));
        }
    }
}

/// Presets once cleared or replaced the player's saved cap.
#[test]
fn switching_presets_preserves_the_saved_frame_rate_cap() {
    let mut settings = SettingsOptions::default();
    settings.set(SettingId::MaxFramerate.index(), 60);
    for preset in VideoPreset::ALL
        .into_iter()
        .chain(VideoPreset::ALL.into_iter().rev())
    {
        settings.apply_video_preset(preset);
        let loaded = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
        for options in [&settings, &loaded] {
            assert_eq!(options.value(SettingId::MaxFramerate), 60, "{preset:?}");
            assert_eq!(options.video_preset(), Some(preset));
        }
    }
}

#[test]
fn editing_vsync_keeps_the_selected_graphics_preset() {
    for preset in VideoPreset::ALL {
        let mut settings = SettingsOptions::default();
        settings.apply_video_preset(preset);
        for vsync in [false, true] {
            settings.set(SettingId::Vsync.index(), i32::from(vsync));
            assert_eq!(settings.video_preset(), Some(preset));
        }
    }
}

#[test]
fn presets_preserve_every_uncontrolled_option_and_input_binding() {
    let mut personal = SettingsOptions::default();
    for (index, option) in SETTINGS_OPTIONS.iter().enumerate() {
        if !VideoPreset::controls(option.id) {
            personal.set(
                index,
                if option.default == option.min {
                    option.max
                } else {
                    option.min
                },
            );
        }
    }
    for preset in VideoPreset::ALL {
        let mut settings = personal.clone();
        settings.apply_video_preset(preset);
        for (index, option) in SETTINGS_OPTIONS.iter().enumerate() {
            if !VideoPreset::controls(option.id) {
                assert_eq!(settings.get(index), personal.get(index), "{:?}", option.id);
            }
        }
        assert_eq!(settings.controls().unwrap(), personal.controls().unwrap());
        assert_eq!(settings.video_preset(), Some(preset));
    }
}

#[test]
fn persistence_round_trips_presets_and_custom_without_a_preset_field() {
    let layout = crate::test_support::scratch("video-presets");
    let path = layout
        .server_file()
        .with_file_name(super::super::SETTINGS_FILE);
    for preset in VideoPreset::ALL {
        let mut settings = SettingsOptions::default();
        settings.apply_video_preset(preset);
        settings.save(&path).unwrap();
        let loaded = SettingsOptions::load(&path);
        assert_eq!(loaded, settings);
        assert_eq!(loaded.video_preset(), Some(preset));
        assert_eq!(loaded.user_settings(), settings.user_settings());
        let document: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(document.get("preset").is_none());
        assert!(document["values"].get("video_preset").is_none());
        let smooth_lighting = index("smooth_lighting");
        settings.set(smooth_lighting, 1 - settings.get(smooth_lighting));
        settings.save(&path).unwrap();
        assert_eq!(SettingsOptions::load(&path).video_preset(), None);
        assert!(settings.reset_group(SettingsGroup::VIDEO));
        assert_eq!(settings.video_preset(), Some(VideoPreset::Balanced));
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn old_files_derive_the_matching_preset_or_custom() {
    let balanced = SettingsOptions::decode(br#"{"schema":1,"values":{"gamma":60}}"#).unwrap();
    assert_eq!(balanced.video_preset(), Some(VideoPreset::Balanced));
    let performance = SettingsOptions::decode(br#"{"schema":1,"values":{"render_distance":5,"msaa":1,"vsync":0,"graphics_mode":0,"smooth_lighting":0,"fancy_skies":0,"render_clouds":0,"transparent_leaves":0,"bubble_particles":0}}"#).unwrap();
    assert_eq!(performance.video_preset(), Some(VideoPreset::Performance));
    let custom =
        SettingsOptions::decode(br#"{"schema":1,"values":{"render_distance":4}}"#).unwrap();
    assert_eq!(custom.value(SettingId::RenderDistance), 4);
    assert_eq!(custom.video_preset(), None);
}
