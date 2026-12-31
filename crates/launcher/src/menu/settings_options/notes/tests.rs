use super::*;
use crate::menu::settings_options::{
    SETTINGS_OPTIONS,
    video_presets::{DetectedHardware, VideoPreset},
};
use render_api::{
    HardwareTier::{self, High, Low, Mid},
    VsyncMode,
};

const PLATFORMS: [Platform; 5] = [
    Platform::Windows,
    Platform::Linux,
    Platform::Android,
    Platform::Macos,
    Platform::Ios,
];

/// Devices by tier, recommended distance and memory distance limit.
const DEVICES: [(HardwareTier, u8, u8); 9] = [
    (Low, 5, 5),
    (Low, 9, 14),
    (Low, 8, 64),
    (Low, 10, 51),
    (Low, 25, 51),
    (Mid, 10, 51),
    (Mid, 28, 51),
    (High, 10, 96),
    (High, 48, 96),
];

fn settings_on(
    platform: Platform,
    (tier, recommended, native_maximum): (HardwareTier, u8, u8),
) -> SettingsOptions {
    let mut settings = SettingsOptions::default();
    settings.set_platform(platform);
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

/// Options for Windows on a High tier device.
fn desktop() -> SettingsOptions {
    settings_on(Platform::Windows, (High, 48, 96))
}

/// The session of a launch that read `settings` and runs `active`.
fn launched(settings: &SettingsOptions, active: Backend) -> Session {
    Session {
        renderer: Some(RendererState::new(
            active,
            settings.graphics_api(),
            settings.graphics_api_revision(),
            false,
        )),
        ..Default::default()
    }
}

/// The kind and English text of `id`'s note.
fn shown(
    settings: &SettingsOptions,
    id: SettingId,
    session: &Session,
) -> Option<(NoteKind, String)> {
    settings
        .note(id, session)
        .map(|note| (note.kind, note.fill(note.text)))
}

fn set(settings: &mut SettingsOptions, id: SettingId, value: i32) {
    settings.set(id.index(), value);
    assert_eq!(settings.value(id), value, "{id:?}");
}

#[test]
fn defaults_and_presets_up_to_quality_never_show_a_caution() {
    for platform in PLATFORMS {
        for device in DEVICES {
            for resolution in [None, Some(50), Some(75), Some(100)] {
                for counts in [vec![1], ui::ANTI_ALIASING_SAMPLE_COUNTS.to_vec()] {
                    let mut settings = settings_on(platform, device);
                    settings.set_render_resolution_default(resolution);
                    settings
                        .set_anti_aliasing_support(ui::AntiAliasingSupport::from_counts(counts));
                    let session = launched(&settings, platform.automatic_backends()[0]);
                    let presets = VideoPreset::ALL
                        .into_iter()
                        .filter(|preset| *preset != VideoPreset::Ultra);
                    for preset in std::iter::once(None).chain(presets.map(Some)) {
                        if let Some(preset) = preset {
                            settings.apply_video_preset(preset);
                        }
                        for shader_pack in [false, true] {
                            let session = Session {
                                shader_pack,
                                ..session
                            };
                            for option in SETTINGS_OPTIONS {
                                let kind = settings.note(option.id, &session).map(|n| n.kind);
                                assert!(
                                    !matches!(
                                        kind,
                                        Some(
                                            NoteKind::Restart
                                                | NoteKind::Locked
                                                | NoteKind::Caution
                                        )
                                    ),
                                    "{:?} on {platform:?} {device:?} with {preset:?}: {kind:?}",
                                    option.id
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Colour alone must not mark a caution.
#[test]
fn every_caution_says_so() {
    for text in [
        OPENGL_ON_WINDOWS,
        GLES_ON_ANDROID,
        TURNIP_ON_ANDROID,
        VULKAN_ON_WINDOWS,
        DRIVER_RULE,
        FAR_RENDER_DISTANCE,
        MSAA_8X,
        HIGH_RESOLUTION,
        CULLING_OFF,
        LOW_FRAME_RATE,
    ] {
        assert!(text.starts_with("Caution: "), "{text}");
    }
}

#[test]
fn explicit_graphics_apis_explain_their_cost_on_each_platform() {
    for (platform, backend, expected) in [
        (Platform::Windows, Backend::Gl, Some(OPENGL_ON_WINDOWS)),
        (Platform::Windows, Backend::Vulkan, Some(VULKAN_ON_WINDOWS)),
        (Platform::Windows, Backend::Dx12, None),
        (Platform::Android, Backend::Gl, Some(GLES_ON_ANDROID)),
        (Platform::Android, Backend::Vulkan, None),
    ] {
        let mut settings = settings_on(platform, (Low, 10, 51));
        set(&mut settings, SettingId::GraphicsApi, backend as i32 + 1);
        let session = launched(&settings, backend);
        assert_eq!(
            shown(&settings, SettingId::GraphicsApi, &session),
            expected.map(|text| (NoteKind::Caution, text.to_owned())),
            "{backend:?} on {platform:?}"
        );
    }
}

/// The driver row says why a chosen driver does nothing before it warns about Turnip.
#[test]
fn the_vulkan_driver_explains_when_it_is_not_in_use() {
    let mut settings = settings_on(Platform::Android, (Low, 10, 51));
    let mut session = launched(&settings, Backend::Vulkan);
    assert_eq!(shown(&settings, SettingId::VulkanDriver, &session), None);
    set(
        &mut settings,
        SettingId::VulkanDriver,
        VulkanDriver::Turnip as i32,
    );
    session = launched(&settings, Backend::Vulkan);
    session.renderer.as_mut().unwrap().vulkan_driver = Some(VulkanDriver::Turnip);
    assert_eq!(
        shown(&settings, SettingId::VulkanDriver, &session),
        Some((NoteKind::Caution, TURNIP_ON_ANDROID.to_owned()))
    );
    session.renderer.as_mut().unwrap().active = Backend::Gl;
    assert_eq!(
        shown(&settings, SettingId::VulkanDriver, &session),
        Some((
            NoteKind::NoEffect,
            DRIVER_NOT_IN_USE.replace("%1$s", "GLES")
        ))
    );
    set(
        &mut settings,
        SettingId::GraphicsApi,
        Backend::Gl as i32 + 1,
    );
    let session = launched(&settings, Backend::Gl);
    assert_eq!(
        shown(&settings, SettingId::VulkanDriver, &session),
        Some((
            NoteKind::NoEffect,
            DRIVER_NEEDS_VULKAN.replace("%1$s", "GLES")
        ))
    );
}

/// Auto itself starts such a GPU on Vulkan, so recommending DirectX 12 there would be wrong.
#[test]
fn vulkan_gets_no_caution_where_auto_prefers_it() {
    let mut settings = desktop();
    set(
        &mut settings,
        SettingId::GraphicsApi,
        Backend::Vulkan as i32 + 1,
    );
    let mut session = launched(&settings, Backend::Vulkan);
    session.vsync.held_at_refresh = true;
    set(&mut settings, SettingId::Vsync, VsyncMode::Off as i32);
    assert_eq!(
        shown(&settings, SettingId::Vsync, &session).unwrap().1,
        REFRESH_CAP_ON_VULKAN
    );
    session.renderer.as_mut().unwrap().preferred = Some(Backend::Vulkan);
    assert_eq!(shown(&settings, SettingId::GraphicsApi, &session), None);
    assert_eq!(
        shown(&settings, SettingId::Vsync, &session).unwrap().1,
        REFRESH_CAP
    );
}

#[test]
fn the_most_important_graphics_api_note_wins() {
    const RULE: &str = "Old drivers are avoided with Vulkan.";
    let mut settings = desktop();
    let mut session = launched(&settings, Backend::Dx12);
    let renderer = session.renderer.as_mut().unwrap();
    renderer.driver_rules[Backend::Vulkan as usize] = Some(RULE);
    set(
        &mut settings,
        SettingId::GraphicsApi,
        Backend::Vulkan as i32 + 1,
    );
    assert_eq!(
        shown(&settings, SettingId::GraphicsApi, &session).unwrap(),
        (
            NoteKind::Restart,
            "Restart to switch to Vulkan. Using DirectX 12 now.".to_owned()
        )
    );
    let mut relaunched = launched(&settings, Backend::Vulkan);
    relaunched.renderer.as_mut().unwrap().driver_rules = session.renderer.unwrap().driver_rules;
    let (kind, text) = shown(&settings, SettingId::GraphicsApi, &relaunched).unwrap();
    assert_eq!(kind, NoteKind::Caution);
    assert!(text.starts_with("Caution: Old drivers are avoided with Vulkan. Update"));
    session.renderer.as_mut().unwrap().environment_locked = true;
    assert_eq!(
        shown(&settings, SettingId::GraphicsApi, &session).unwrap(),
        (
            NoteKind::Locked,
            "Controlled by the WGPU_BACKEND environment variable. Using DirectX 12 now.".to_owned()
        )
    );
}

#[test]
fn render_distance_warns_only_past_what_the_device_holds() {
    for (device, limit) in [
        ((Low, 5, 5), 96), // unknown memory
        ((Low, 9, 14), 14),
        ((Low, 8, 64), 24),
        ((Low, 25, 51), 25),
        ((Mid, 28, 51), 48),
        ((High, 10, 77), 77),
        ((High, 48, 96), 96),
    ] {
        let mut settings = settings_on(Platform::Windows, device);
        for (chunks, expected) in [(limit, None), (limit + 1, Some(FAR_RENDER_DISTANCE))] {
            set(&mut settings, SettingId::RenderDistance, chunks);
            assert_eq!(
                shown(&settings, SettingId::RenderDistance, &Session::default()),
                expected.map(|text| (NoteKind::Caution, text.to_owned())),
                "{device:?} at {chunks}"
            );
        }
    }
}

#[test]
fn render_resolution_warns_from_one_and_a_half_times_the_recommended_pixels() {
    let mut settings = desktop();
    for (recommended, chosen, warns) in [
        (None, 100, false),
        (Some(100), 100, false),
        (Some(50), 61, false),
        (Some(50), 62, true),
        (Some(80), 97, false),
        (Some(80), 98, true),
    ] {
        settings.set_render_resolution_default(recommended);
        set(&mut settings, SettingId::RenderResolution, chosen);
        let note = shown(&settings, SettingId::RenderResolution, &Session::default());
        assert_eq!(note.is_some(), warns, "{chosen} against {recommended:?}");
        if let (Some((kind, text)), Some(recommended)) = (note, recommended) {
            assert_eq!(kind, NoteKind::Caution);
            assert!(
                text.contains(&format!("the {recommended}% recommended")),
                "{text}"
            );
        }
    }
}

/// Each row's setting, value, session and expected note text.
#[test]
fn simple_values_explain_their_cost_or_why_they_do_nothing() {
    use NoteKind::{Caution, Info, NoEffect};
    let plain = Session::default();
    let pack = Session {
        shader_pack: true,
        far_terrain_blocked: true,
        ..plain
    };
    let vsync = |forced, held_at_refresh| Session {
        vsync: VsyncView {
            forced,
            held_at_refresh,
        },
        ..plain
    };
    let [auto, on, off] = FarTerrainMode::ALL.map(FarTerrainMode::index);
    for (id, value, session, expected) in [
        (SettingId::Msaa, 4, plain, None),
        (SettingId::Msaa, 8, plain, Some((Caution, MSAA_8X))),
        (
            SettingId::Msaa,
            8,
            pack,
            Some((NoEffect, SHADER_PACK_DISABLES)),
        ),
        (SettingId::Msaa, 1, pack, None),
        (SettingId::DynamicResolution, 1, plain, None),
        (
            SettingId::DynamicResolution,
            1,
            pack,
            Some((NoEffect, SHADER_PACK_DISABLES)),
        ),
        (
            SettingId::ChunkOcclusionCulling,
            0,
            plain,
            Some((Caution, CULLING_OFF)),
        ),
        (
            SettingId::MaxFramerate,
            29,
            plain,
            Some((Caution, LOW_FRAME_RATE)),
        ),
        (SettingId::MaxFramerate, 30, plain, None),
        (SettingId::FarTerrain, on, plain, None),
        (
            SettingId::FarTerrain,
            auto,
            pack,
            Some((NoEffect, SHADER_PACK_BLOCKS_FAR_TERRAIN)),
        ),
        (SettingId::FarTerrain, off, pack, None),
        (
            SettingId::Vrr,
            VrrPreference::On as i32,
            vsync(Some(false), false),
            Some((Info, VRR_CAP)),
        ),
        (
            SettingId::Vrr,
            VrrPreference::On as i32,
            vsync(Some(true), false),
            Some((NoEffect, VSYNC_REPLACES_VRR)),
        ),
        (
            SettingId::Vsync,
            0,
            vsync(None, true),
            Some((Info, REFRESH_CAP)),
        ),
        (SettingId::Vsync, 0, plain, None),
        (SettingId::Vsync, 1, vsync(None, true), None),
        (
            SettingId::Vsync,
            1,
            vsync(Some(false), true),
            Some((Info, REFRESH_CAP)),
        ),
        (SettingId::Vsync, 0, vsync(Some(true), true), None),
        (
            SettingId::RecordNetworkSession,
            1,
            plain,
            Some((Info, RECORDING_SESSION)),
        ),
        (SettingId::RecordNetworkSession, 0, plain, None),
    ] {
        let mut settings = desktop();
        set(&mut settings, id, value);
        assert_eq!(
            shown(&settings, id, &session),
            expected.map(|(kind, text)| (kind, text.to_owned())),
            "{id:?} = {value} with {session:?}"
        );
    }
}

#[test]
fn rows_that_need_another_setting_name_it() {
    let session = Session::default();
    for (id, needs, unlocked, text) in [
        (
            SettingId::FullDetailDistance,
            (SettingId::FarTerrain, FarTerrainMode::Off.index()),
            FarTerrainMode::On.index(),
            NEEDS_FAR_TERRAIN,
        ),
        (
            SettingId::CloudDistance,
            (SettingId::RenderClouds, 0),
            1,
            NEEDS_CLOUDS,
        ),
        (
            SettingId::Upscaling,
            (SettingId::RenderResolution, 100),
            99,
            NEEDS_LOWER_RESOLUTION,
        ),
    ] {
        let mut settings = desktop();
        set(&mut settings, needs.0, needs.1);
        assert_eq!(
            shown(&settings, id, &session),
            Some((NoteKind::NoEffect, text.to_owned()))
        );
        set(&mut settings, needs.0, unlocked);
        assert_eq!(shown(&settings, id, &session), None, "{id:?}");
    }
    let mut settings = desktop();
    set(&mut settings, SettingId::RenderResolution, 100);
    set(&mut settings, SettingId::DynamicResolution, 1);
    assert_eq!(shown(&settings, SettingId::Upscaling, &session), None);
}

/// The radius does nothing whenever Far Terrain draws nothing, whatever turned it off.
#[test]
fn full_detail_distance_names_what_keeps_far_terrain_off() {
    let plain = Session::default();
    let pack = Session {
        shader_pack: true,
        far_terrain_blocked: true,
        ..plain
    };
    let [auto, on, off] = FarTerrainMode::ALL.map(FarTerrainMode::index);
    for tier in [Low, Mid, High] {
        let limit = tier.auto_full_detail_chunks();
        let chunks = i32::try_from(limit).unwrap();
        let not_reached = FAR_TERRAIN_NOT_REACHED.replace("%1$s", &limit.to_string());
        for (mode, distance, session, expected) in [
            (off, chunks + 1, plain, Some(NEEDS_FAR_TERRAIN)),
            (off, chunks + 1, pack, Some(NEEDS_FAR_TERRAIN)),
            (on, chunks, plain, None),
            (on, chunks, pack, Some(FAR_TERRAIN_BLOCKED)),
            (auto, chunks, plain, Some(not_reached.as_str())),
            (auto, chunks + 1, plain, None),
            (auto, chunks + 1, pack, Some(FAR_TERRAIN_BLOCKED)),
        ] {
            let mut settings = settings_on(Platform::Windows, (tier, 10, 96));
            set(&mut settings, SettingId::FarTerrain, mode);
            set(&mut settings, SettingId::RenderDistance, distance);
            assert_eq!(
                shown(&settings, SettingId::FullDetailDistance, &session),
                expected.map(|text| (NoteKind::NoEffect, text.to_owned())),
                "mode {mode} at {distance} chunks on {tier:?}"
            );
        }
    }
}

/// A shader pack turns Dynamic Resolution off without changing its saved value.
#[test]
fn upscaling_explains_a_shader_pack_that_stops_dynamic_resolution() {
    let mut settings = desktop();
    set(&mut settings, SettingId::RenderResolution, 100);
    set(&mut settings, SettingId::DynamicResolution, 1);
    let session = Session {
        shader_pack: true,
        ..Default::default()
    };
    assert_eq!(
        shown(&settings, SettingId::Upscaling, &session),
        Some((NoteKind::NoEffect, SHADER_PACK_STOPS_UPSCALING.to_owned()))
    );
    set(&mut settings, SettingId::RenderResolution, 99);
    assert_eq!(shown(&settings, SettingId::Upscaling, &session), None);
}

/// Advice about Vulkan is wrong while another API runs, and useless while the row is locked.
#[test]
fn the_refresh_cap_blames_vulkan_only_while_it_runs_by_choice() {
    let mut settings = desktop();
    set(&mut settings, SettingId::Vsync, VsyncMode::Off as i32);
    set(
        &mut settings,
        SettingId::GraphicsApi,
        Backend::Vulkan as i32 + 1,
    );
    for (active, locked, expected) in [
        (Backend::Vulkan, false, REFRESH_CAP_ON_VULKAN),
        (Backend::Vulkan, true, REFRESH_CAP),
        (Backend::Dx12, false, REFRESH_CAP),
        (Backend::Dx12, true, REFRESH_CAP),
    ] {
        let mut session = launched(&settings, active);
        session.renderer.as_mut().unwrap().environment_locked = locked;
        session.vsync.held_at_refresh = true;
        assert_eq!(
            shown(&settings, SettingId::Vsync, &session).unwrap().1,
            expected,
            "{active:?}, locked: {locked}"
        );
    }
    let session = Session {
        vsync: VsyncView {
            held_at_refresh: true,
            ..Default::default()
        },
        ..launched(&settings, Backend::Vulkan)
    };
    set(
        &mut settings,
        SettingId::GraphicsApi,
        Backend::Dx12 as i32 + 1,
    );
    assert_eq!(
        shown(&settings, SettingId::Vsync, &session).unwrap().1,
        REFRESH_CAP,
        "the player is already leaving Vulkan"
    );
}

#[test]
fn recording_is_not_claimed_while_the_environment_turns_it_off() {
    let mut settings = desktop();
    set(&mut settings, SettingId::RecordNetworkSession, 1);
    let session = Session {
        capture_disabled: true,
        ..Default::default()
    };
    assert_eq!(
        shown(&settings, SettingId::RecordNetworkSession, &session),
        None
    );
}

#[test]
fn long_simulation_distances_are_explained() {
    assert_eq!(simulation_distance(7), None);
    assert_eq!(simulation_distance(8).unwrap().kind, NoteKind::Info);
}
