use super::*;
use client_session::markers::{DISABLE_CHUNK_CACHE, PACKET_CAPTURE};
use std::{ffi::OsStr, os::unix::fs::PermissionsExt, path::PathBuf};

/// Starts a session core with `cache`; returns whether it was told to advertise the blob cache
/// and whether the connection still holds one.
fn started_core_cache(cache: BlobCache) -> (bool, bool) {
    let root = tempfile::tempdir().unwrap();
    let layout =
        launcher::test_support::scratch_at(launcher::install_layout::Platform::Linux, root.path());
    std::fs::create_dir_all(layout.core_executable.parent().unwrap()).unwrap();
    std::fs::write(
        &layout.core_executable,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$0.args\"\nread -r hold\n",
    )
    .unwrap();
    std::fs::set_permissions(
        &layout.core_executable,
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let args_path = PathBuf::from(format!("{}.args", layout.core_executable.display()));
    let menu = MenuRuntime::new_with_layout(
        false,
        None,
        "Fixture".into(),
        layout,
        client_shell::player_skin::LocalPlayerSkin::generated_default("Fixture"),
    );
    let mut controller = SessionController::default().with_blob_cache(cache);
    let started = controller
        .start_core(&menu, "fixture.invalid", false, None, 1)
        .unwrap();
    test_time::eventually("the session core records its login flags", || {
        args_path.is_file()
    });
    controller.core.stop();
    let args = std::fs::read_to_string(args_path).unwrap();
    drop(started);
    (
        args.lines().any(|arg| arg == "-upstream-client-cache"),
        controller.blob_cache.cache().is_some(),
    )
}

#[test]
fn session_core_spawn_uses_the_cache_mode_selected_from_active_packet_grants() {
    for packets in [false, true] {
        let cache = crate::modding::packets::PacketMods::connection_cache(
            &BlobCache::default(),
            None,
            [mod_host::ModGrants {
                packets,
                ..Default::default()
            }],
        );
        assert_eq!(started_core_cache(cache), (!packets, !packets));
    }
}

/// A capture of cached chunks holds only their hashes, so its terrain cannot be replayed.
#[test]
fn captures_and_the_switch_start_the_session_core_without_the_blob_cache() {
    for (capture, disable, record_setting, cached) in [
        (None, None, false, true),
        (Some("0"), None, true, true),
        (Some("1"), None, false, false),
        (Some("run.cnbrcap"), None, false, false),
        (None, None, true, false),
        (None, Some("1"), false, false),
        (None, Some("0"), false, true),
    ] {
        let owner = BlobCache::default();
        let cache = crate::modding::packets::complete_chunk_cache_for(
            &owner,
            capture.map(OsStr::new),
            disable.map(OsStr::new),
            record_setting,
        );
        assert_eq!(
            started_core_cache(cache),
            (cached, cached),
            "{PACKET_CAPTURE}={capture:?} {DISABLE_CHUNK_CACHE}={disable:?} setting={record_setting}"
        );
        assert!(owner.cache().is_some(), "later sessions keep the cache");
    }
}

/// A session a packet mod already denied the cache stays without it.
#[test]
fn an_ordinary_session_does_not_restore_a_withheld_cache() {
    let withheld = BlobCache::default().for_session(false);
    let cache = crate::modding::packets::complete_chunk_cache_for(&withheld, None, None, false);
    assert!(cache.cache().is_none());
}

/// A direct `--address` launch reads the saved setting before the menu exists.
#[test]
fn a_saved_record_setting_withholds_the_startup_cache() {
    use launcher::graphics_backend::Platform;
    use launcher::menu::settings_options::{
        SETTINGS_FILE, SETTINGS_OPTIONS, SettingId, SettingsOptions,
    };

    let index = SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == SettingId::RecordNetworkSession)
        .unwrap();
    for record in [false, true] {
        let config = tempfile::tempdir().unwrap();
        let mut saved = SettingsOptions::default();
        saved.set(index, i32::from(record));
        saved.save(&config.path().join(SETTINGS_FILE)).unwrap();
        for platform in [Platform::Linux, Platform::Ios] {
            let cache = crate::modding::packets::PacketMods::default().startup_cache(
                &BlobCache::default(),
                config.path(),
                platform,
            );
            assert_eq!(cache.cache().is_some(), !record, "{platform:?}");
        }
    }
}
