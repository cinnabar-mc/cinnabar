//! Release selection and activation against loopback manifests and synthetic executables.

use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(unix)]
use bridge::Backend;

use super::super::{BEDROCK, FLAT, JAVA, UnastarRunner};
#[cfg(unix)]
use super::tests::rewrite;
use super::tests::{
    capabilities, env_path, fixture, hits, mock_binary, publish, release_tar, repin, script,
};
use super::*;
use crate::local_worlds::{
    cancel_pair,
    test_support::{FakeMojang, scratch},
};
#[cfg(unix)]
use crate::local_worlds::{process::Runner, test_support::spec};

/// Simulate the ready marker in selection tests that do not launch a world.
fn open_managed(cache: &UnastarProvision) -> Option<PathBuf> {
    let (path, pending) = cache.managed_binary(&Cancel::never()).unwrap()?;
    cache.activate(pending);
    Some(path)
}

/// Wait for the update behind the last open, if any, to stage its release or give up.
fn settle(cache: &UnastarProvision) {
    test_time::eventually("background update finished", || {
        lock(&cache.update)
            .as_ref()
            .is_none_or(|(_, thread)| thread.is_finished())
    });
}

/// Open on the installed release, then reopen on whatever its background update staged.
fn reopen_updated(cache: &UnastarProvision) -> Option<PathBuf> {
    open_managed(cache);
    settle(cache);
    open_managed(cache)
}

/// Resolve manual overrides as well as managed installs, simulating a successful start.
fn resolved(runner: &UnastarRunner) -> (PathBuf, bool) {
    let (path, pending) = runner.binary(&Cancel::never()).unwrap();
    if let Some(pending) = pending {
        runner.provision.activate(pending);
        (path, true)
    } else {
        (path, false)
    }
}

/// Simulate a client shipped before the first release for this protocol.
fn clear_pin(cache: &mut UnastarProvision) {
    let pin = &mut cache.sources.get_mut().unwrap().release;
    pin.tag.clear();
    pin.commit.clear();
    pin.targets.clear();
}

/// Use the fixture's archive server for both the latest document and tagged assets.
fn update_fixture(root: &Path) -> (UnastarRunner, [FakeMojang; 3]) {
    let (runner, servers) = fixture(root);
    *lock(&runner.provision.next_check) = None;
    runner.provision.downloads.accept_eula().unwrap();
    (runner, servers)
}

/// Build the publisher's wire document without any launcher-only pin fields.
fn manifest(cache: &UnastarProvision, tag: &str, archive: &[u8]) -> serde_json::Value {
    let sources = cache.sources.get().unwrap();
    let key = triple(cache.downloads.platform).unwrap();
    let asset = format!("unastar-{key}.tar.gz");
    let encoded = tag.replace('+', "%2B");
    serde_json::json!({
        "schema": 1, "tag": tag, "commit": "a".repeat(40),
        "protocol": sources.release.protocol, "game_version": sources.release.game_version,
        "targets": {(key): {
            "asset": asset, "binary": "unastar", "size": archive.len(),
            "url": format!("{}/download/{encoded}/{asset}", sources.releases),
            "sha256": format!("{:x}", Sha256::digest(archive)),
        }}
    })
}

/// Give each release a distinct executable and archive digest.
fn tagged_binary(tag: &str) -> Vec<u8> {
    let mut output = capabilities();
    output["tag"] = tag.into();
    script(&output)
}

/// Publish a compatible update on the fixture server.
fn offer(cache: &UnastarProvision, server: &FakeMojang, tag: &str) -> Vec<u8> {
    offer_binary(cache, server, tag, &tagged_binary(tag))
}

/// Serve a correctly hashed archive even for a binary that fails its probe.
fn offer_binary(
    cache: &UnastarProvision,
    server: &FakeMojang,
    tag: &str,
    binary: &[u8],
) -> Vec<u8> {
    let archive = release_tar(binary);
    let document = manifest(cache, tag, &archive);
    let key = triple(cache.downloads.platform).unwrap();
    let url = document["targets"][key]["url"].as_str().unwrap();
    server.reply(url.strip_prefix(&server.base).unwrap(), "200 OK", archive);
    publish(
        cache,
        server,
        "200 OK",
        serde_json::to_vec(&document).unwrap(),
    );
    serde_json::to_vec(&serde_json::from_value::<Release>(document).unwrap()).unwrap()
}

/// The offline pointer survives launcher restarts and is scoped to one protocol.
fn pointer(cache: &UnastarProvision) -> PathBuf {
    selection(cache, "latest")
}

/// Selection files keep these names across launcher versions.
fn selection(cache: &UnastarProvision, name: &str) -> PathBuf {
    let protocol = cache.sources.get().unwrap().release.protocol;
    cache
        .root
        .join("releases")
        .join(format!("{name}-protocol-{protocol}.json"))
}

#[test]
fn infinite_prefers_java_when_a_managed_release_adds_it() {
    use launcher::local_worlds::world::Generator;

    for upgrade in [false, true] {
        let dir = scratch();
        let (runner, servers) = fixture(dir.path());
        let cache = &runner.provision;
        cache.downloads.accept_eula().unwrap();
        let open = |expected: &str| {
            let (command, kind, pending) =
                runner.prepare(Generator::Normal, &Cancel::never()).unwrap();
            assert_eq!(kind, expected);
            assert!(env_path(&command, "UNASTAR_JAVA_SERVER_JAR").is_file());
            cache.activate(pending.unwrap());
        };
        if upgrade {
            open("bedrock");
        }
        let mut output = capabilities();
        output["generators"] = serde_json::json!([BEDROCK, FLAT, JAVA]);
        offer_binary(cache, &servers[0], "unastar-v2.0.0", &script(&output));
        if upgrade {
            open("bedrock");
            settle(cache);
        }
        open("java");
        open("java");
        assert_eq!(hits(&servers), [if upgrade { 3 } else { 2 }, 1, 1]);
    }
}

#[test]
fn a_newer_compatible_release_upgrades_once_and_reopens_from_disk_offline() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &runner.provision;
    publish(cache, &servers[0], "500 Internal Server Error", vec![]);
    let pinned = open_managed(cache).unwrap();
    assert_eq!(hits(&servers), [2, 0, 0]);
    assert_eq!(open_managed(cache).unwrap(), pinned);
    assert_eq!(hits(&servers), [2, 0, 0]);

    let tag = "unastar-v1.10.0+build.2";
    let bytes = offer(cache, &servers[0], tag);
    assert_eq!(open_managed(cache).unwrap(), pinned);
    settle(cache);
    assert_eq!(fs::read(selection(cache, "staged")).unwrap(), bytes);
    assert_ne!(fs::read(pointer(cache)).unwrap(), bytes);
    let path = open_managed(cache).unwrap();
    assert!(!selection(cache, "staged").exists());
    let hash = format!("{:x}", Sha256::digest(release_tar(&tagged_binary(tag))));
    assert_eq!(
        path,
        cache
            .root
            .join("releases")
            .join(format!("{tag}-{hash}/unastar"))
    );
    assert_eq!(fs::read(&path).unwrap(), tagged_binary(tag));
    assert_eq!(fs::read(pinned).unwrap(), mock_binary(true));
    assert_eq!(fs::read(pointer(cache)).unwrap(), bytes);
    assert_eq!(open_managed(cache).unwrap(), path);
    assert_eq!(hits(&servers), [4, 0, 0]);

    let (mut reopened, _) = fixture(dir.path());
    reopened.provision.sources = std::mem::take(&mut runner.provision.sources);
    reopened.provision.downloads.allow_host = Arc::new(|_| false);
    *lock(&reopened.provision.next_check) = None;
    assert_eq!(resolved(&reopened), (path, true));
    assert_eq!(hits(&servers), [4, 0, 0]);
}

/// Installs, repeat opens, rebuilds and releases that never became ready are not upgrades.
#[test]
fn only_an_activated_upgrade_is_announced_and_only_once() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &mut runner.provision;
    let game = protocol::GAME_VERSION;
    let tag = format!("unastar-v{game}.4");
    repin(cache, &format!("unastar-v{game}.2"));
    publish(cache, &servers[0], "500 Internal Server Error", vec![]);
    let pinned = open_managed(cache).unwrap();
    assert_eq!(cache.take_notice(), None, "first install");
    assert_eq!(open_managed(cache).unwrap(), pinned);
    assert_eq!(cache.take_notice(), None, "unchanged");

    offer(cache, &servers[0], &tag);
    assert_eq!(open_managed(cache).unwrap(), pinned);
    settle(cache);
    let (path, _) = cache.managed_binary(&Cancel::never()).unwrap().unwrap();
    assert_ne!(path, pinned);
    assert_eq!(cache.take_notice(), None, "exited before ready");

    offer(cache, &servers[0], &tag);
    assert_eq!(reopen_updated(cache).unwrap(), path);
    let notice = format!("Unastar updated to {game}.4");
    assert_eq!(cache.take_notice(), Some(notice));
    assert_eq!(cache.take_notice(), None, "already announced");
    assert_eq!(open_managed(cache).unwrap(), path);
    assert_eq!(cache.take_notice(), None, "reopened");

    repin(cache, &format!("unastar-v{game}.5"));
    let newer = open_managed(cache).unwrap();
    assert_ne!(newer, path);
    let notice = format!("Unastar updated to {game}.5");
    assert_eq!(cache.take_notice(), Some(notice), "newer bundled pin");
    repin(cache, &format!("unastar-v{game}.5+rebuilt"));
    assert_ne!(open_managed(cache).unwrap(), newer);
    assert_eq!(cache.take_notice(), None, "rebuilt");
}

/// Cancelling the join after an upgrade leaves its notice unread, which a local build must not show.
#[cfg(unix)]
#[test]
fn a_local_build_discards_the_unread_notice_of_a_managed_upgrade() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let mut spec = spec(dir.path());
    spec.world.backend = Backend::Unastar;
    let local = open_managed(&runner.provision).unwrap();
    offer(&runner.provision, &servers[0], "unastar-v2.0.0");
    assert_ne!(reopen_updated(&runner.provision).unwrap(), local);
    assert!(lock(&runner.provision.notice).is_some());
    runner.binary_override = Some(local);
    let server = runner.start(&spec, &Cancel::never()).unwrap();
    server.stop(test_time::DEFAULT_TIMEOUT).unwrap();
    assert_eq!(runner.take_update_notice(), None);
}

#[cfg(unix)]
#[test]
fn a_rejected_upgrade_keeps_the_previous_release_active_through_an_offline_launch() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let mut spec = spec(dir.path());
    spec.world.backend = Backend::Unastar;
    let cache = &runner.provision;
    let active = offer(cache, &servers[0], "unastar-v2.0.0");
    let (first, _, pending) = runner.configure(&spec, 1, &Cancel::never()).unwrap();
    assert!(!pointer(cache).exists());
    cache.activate(pending.unwrap());
    let mut rejected = vec![b"#!/bin/sh\nexit 1\n".to_vec()];
    for (field, value) in [
        ("protocol", (protocol::PROTOCOL_VERSION + 1).into()),
        ("game_version", "wrong".into()),
        ("transports", serde_json::json!(["raknet"])),
        ("runtime_data", false.into()),
        ("generators", serde_json::json!([BEDROCK])),
        ("generators", serde_json::json!([FLAT])),
        ("generators", serde_json::json!([JAVA, FLAT])),
    ] {
        let mut output = capabilities();
        output[field] = value;
        rejected.push(script(&output));
    }
    for (index, binary) in rejected.iter().enumerate() {
        let tag = format!("unastar-v2.1.{index}");
        offer_binary(cache, &servers[0], &tag, binary);
        let path = reopen_updated(cache).unwrap();
        assert_eq!(path.as_os_str(), first.get_program());
        assert!(!selection(cache, "staged").exists());
        assert_eq!(fs::read(pointer(cache)).unwrap(), active);
        assert_eq!(hits(&servers), [4 + 2 * index, 1, 1]);
    }
    runner.provision.downloads.allow_host = Arc::new(|_| false);
    *lock(&runner.provision.next_check) = None;
    let server = runner.start(&spec, &Cancel::never()).unwrap();
    server.stop(test_time::DEFAULT_TIMEOUT).unwrap();
    assert!(server.exited_cleanly());
    assert_eq!(fs::read(pointer(&runner.provision)).unwrap(), active);
}

#[test]
fn an_installed_pin_survives_an_offline_client_upgrade() {
    let dir = scratch();
    let (mut runner, servers) = fixture(dir.path());
    let cache = &mut runner.provision;
    cache.downloads.accept_eula().unwrap();
    let first = open_managed(cache).unwrap();
    let recorded = fs::read(pointer(cache)).unwrap();
    repin(cache, "unastar-v1.3.0");
    cache.downloads.allow_host = Arc::new(|_| false);
    *lock(&cache.next_check) = None;
    assert_eq!(open_managed(cache).unwrap(), first);
    assert_eq!(fs::read(pointer(cache)).unwrap(), recorded);
    assert_eq!(hits(&servers), [1, 0, 0]);
}

#[cfg(unix)]
#[test]
fn an_upgrade_that_passes_its_probe_but_exits_before_ready_keeps_the_working_server() {
    check_recovery_after_crash(false);
}

#[cfg(unix)]
#[test]
fn a_new_pin_that_crashes_before_ready_never_displaces_the_working_server_offline() {
    check_recovery_after_crash(true);
}

/// Exercise real startup, including the next open while the failed update is still offered.
#[cfg(unix)]
fn check_recovery_after_crash(bundled: bool) {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    clear_pin(&mut runner.provision);
    let mut spec = spec(dir.path());
    spec.world.backend = Backend::Unastar;
    let cancel = Cancel::never();
    let path = pointer(&runner.provision);
    let active = offer(&runner.provision, &servers[0], "unastar-v2.0.0");
    let server = runner.start(&spec, &cancel).unwrap();
    assert_eq!(fs::read(&path).unwrap(), active);
    server.stop(test_time::DEFAULT_TIMEOUT).unwrap();

    let crashing = format!(
        "#!/bin/sh\nif test \"$1\" = --capabilities; then echo '{}'; exit 0; fi\nexit 1\n",
        capabilities()
    );
    let candidate = offer_binary(
        &runner.provision,
        &servers[0],
        "unastar-v2.1.0",
        crashing.as_bytes(),
    );
    if bundled {
        runner.provision.sources.get_mut().unwrap().release =
            serde_json::from_slice(&candidate).unwrap();
    } else {
        let server = runner.start(&spec, &cancel).unwrap();
        server.stop(test_time::DEFAULT_TIMEOUT).unwrap();
        settle(&runner.provision);
        assert_eq!(
            fs::read(selection(&runner.provision, "staged")).unwrap(),
            candidate
        );
    }
    assert!(matches!(
        runner.start(&spec, &cancel),
        Err(WorldError::Failed(message)) if message.contains("exited during startup")
    ));
    assert_eq!(fs::read(&path).unwrap(), active);
    assert!(!selection(&runner.provision, "staged").exists());
    assert_eq!(hits(&servers), [4, 1, 1]);

    let server = runner.start(&spec, &cancel).unwrap();
    server.stop(test_time::DEFAULT_TIMEOUT).unwrap();
    assert_eq!(fs::read(&path).unwrap(), active);
    assert_eq!(runner.take_update_notice(), None);
    *lock(&runner.provision.next_check) = None;
    runner.provision.downloads.allow_host = Arc::new(|_| false);
    let server = runner.start(&spec, &cancel).unwrap();
    server.stop(test_time::DEFAULT_TIMEOUT).unwrap();
    assert!(server.exited_cleanly());
    assert_eq!(fs::read(path).unwrap(), active);
    assert_eq!(hits(&servers), [4, 1, 1]);
}

#[test]
fn a_failed_first_manifest_request_retries_as_soon_as_the_world_reopens() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &mut runner.provision;
    clear_pin(cache);
    let document = offer(cache, &servers[0], "unastar-v1.0.0");
    let route = format!("/bin-linux{LATEST}");
    servers[0].reply(&route, "500 Internal Server Error", Vec::new());
    assert!(open_managed(cache).is_none());
    assert!(lock(&cache.next_check).is_none());
    servers[0].reply(&route, "200 OK", document.clone());
    assert!(open_managed(cache).is_some());
    assert_eq!(fs::read(pointer(cache)).unwrap(), document);
    assert_eq!(hits(&servers), [3, 0, 0]);
}

#[test]
fn a_failed_first_manifest_write_can_retry_without_downloading_the_archive_again() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &mut runner.provision;
    clear_pin(cache);
    let document = offer(cache, &servers[0], "unastar-v1.0.0");
    let path = pointer(cache);
    create_private_dir(&path).unwrap();
    let first = open_managed(cache).unwrap();
    assert!(path.is_dir());
    assert!(lock(&cache.next_check).is_none());
    fs::remove_dir(&path).unwrap();
    assert_eq!(open_managed(cache).unwrap(), first);
    assert_eq!(fs::read(path).unwrap(), document);
    assert_eq!(hits(&servers), [3, 0, 0]);
}

#[test]
fn an_unorderable_tag_is_never_activated_and_a_failed_bootstrap_can_retry_immediately() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &mut runner.provision;
    clear_pin(cache);
    let invalid = offer(cache, &servers[0], "unastar-vfixture");
    assert!(cache.managed_binary(&Cancel::never()).unwrap().is_none());
    assert_eq!(hits(&servers), [1, 0, 0]);
    let path = pointer(cache);
    create_private_dir(path.parent().unwrap()).unwrap();
    fs::write(&path, invalid).unwrap();
    let key = triple(cache.downloads.platform).unwrap();
    assert!(cache.sources.get().unwrap().installed(key, &path).is_none());
    fs::remove_file(&path).unwrap();
    offer_binary(cache, &servers[0], "unastar-v1.0.0", &mock_binary(false));
    let error = cache.managed_binary(&Cancel::never()).unwrap_err();
    assert!(error.to_string().contains("--capabilities"));
    assert!(!path.exists());
    assert!(lock(&cache.next_check).is_none());
    assert!(cache.managed_binary(&Cancel::never()).is_err());
    assert_eq!(hits(&servers), [5, 0, 0]);
}

#[test]
fn an_empty_pin_can_bootstrap_and_never_forgets_a_working_binary_on_update_failure() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &mut runner.provision;
    clear_pin(cache);
    let open = || {
        let path = open_managed(cache);
        settle(cache);
        path
    };
    publish(cache, &servers[0], "200 OK", b"{}".to_vec());
    assert!(open().is_none());
    let bytes = offer(cache, &servers[0], "unastar-v1.0.0");
    let installed = open().unwrap();
    assert_eq!(hits(&servers), [3, 0, 0]);
    let mut mismatch = manifest(cache, "unastar-v2.0.0", b"unused");
    mismatch["protocol"] = (protocol::PROTOCOL_VERSION + 11).into();
    let mut oversized = bytes.clone();
    oversized.resize(MAX_MANIFEST_BYTES + 1, b' ');
    for (status, body) in [
        ("500 Internal Server Error", Vec::new()),
        ("200 OK", serde_json::to_vec(&mismatch).unwrap()),
        ("200 OK", b"{".to_vec()),
        ("200 OK", oversized),
    ] {
        publish(cache, &servers[0], status, body);
        assert_eq!(open().unwrap(), installed);
    }
    assert_eq!(hits(&servers), [7, 0, 0]);
    // A valid newer document with a mismatched archive must leave the old pointer intact.
    let broken = manifest(cache, "unastar-v2.0.0", b"corrupt");
    publish(
        cache,
        &servers[0],
        "200 OK",
        serde_json::to_vec(&broken).unwrap(),
    );
    assert_eq!(open().unwrap(), installed);
    assert_eq!(hits(&servers), [9, 0, 0]);
    assert_eq!(fs::read(pointer(cache)).unwrap(), bytes);
    let newer = offer(cache, &servers[0], "unastar-v2.1.0");
    assert_eq!(open().unwrap(), installed);
    assert_ne!(open().unwrap(), installed);
    assert_eq!(fs::read(pointer(cache)).unwrap(), newer);
}

#[test]
fn neither_the_pin_nor_an_installed_update_can_be_displaced_by_an_older_version() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &mut runner.provision;
    offer(cache, &servers[0], "unastar-v1.1.9");
    let pinned = open_managed(cache).unwrap();
    assert_eq!(fs::read(pinned).unwrap(), mock_binary(true));
    assert_eq!(
        fs::read(pointer(cache)).unwrap(),
        serde_json::to_vec(&cache.sources.get().unwrap().release).unwrap()
    );
    let latest = offer(cache, &servers[0], "unastar-v2.0.0");
    let upgraded = reopen_updated(cache).unwrap();
    assert_ne!(fs::read(&upgraded).unwrap(), mock_binary(true));
    for tag in [
        "unastar-v1.9.0",
        "unastar-v2.0.0-rc.1",
        "unastar-v2.0.0+rebuilt",
    ] {
        offer(cache, &servers[0], tag);
        assert_eq!(reopen_updated(cache).unwrap(), upgraded);
    }
    assert_eq!(hits(&servers), [7, 0, 0]);
    assert_eq!(fs::read(pointer(cache)).unwrap(), latest);
    repin(cache, "unastar-v3.0.0");
    let next_pin = open_managed(cache).unwrap();
    assert_eq!(fs::read(next_pin).unwrap(), mock_binary(true));
    assert_eq!(hits(&servers), [8, 0, 0]);
}

#[test]
fn four_part_tags_order_builds_numerically_and_a_missing_new_pin_keeps_offline_play() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &mut runner.provision;
    let game = protocol::GAME_VERSION;
    repin(cache, &format!("unastar-v{game}.1"));
    let open = |cache: &UnastarProvision| reopen_updated(cache).unwrap();
    for build in [2, 10] {
        let tag = format!("unastar-v{game}.{build}");
        offer(cache, &servers[0], &tag);
        assert_eq!(fs::read(open(cache)).unwrap(), tagged_binary(&tag));
    }
    let installed = open(cache);
    offer(cache, &servers[0], &format!("unastar-v{game}.9"));
    assert_eq!(open(cache), installed);
    assert_eq!(hits(&servers), [5, 0, 0]);
    repin(cache, &format!("unastar-v{game}.11"));
    cache.downloads.allow_host = Arc::new(|_| false);
    assert_eq!(open(cache), installed);
}

#[test]
fn invalid_wire_and_disk_manifests_fall_back_to_the_pin_without_fetching_assets() {
    let dir = scratch();
    let (runner, servers) = update_fixture(dir.path());
    let cache = &runner.provision;
    let key = triple(cache.downloads.platform).unwrap();
    let tag = "unastar-v3.0.0";
    let valid = offer(cache, &servers[0], tag);
    let installed = open_managed(cache).unwrap();
    let json = |value| serde_json::to_vec(&value).unwrap();
    let mut invalid = Vec::new();
    for (field, value) in [
        ("protocol", (protocol::PROTOCOL_VERSION + 11).into()),
        ("game_version", "wrong".into()),
        ("schema", 2.into()),
        ("commit", "not a commit".into()),
        ("targets", serde_json::json!({})),
        ("manifest_url", "https://example.invalid".into()),
    ] {
        let mut bad: serde_json::Value = serde_json::from_slice(&valid).unwrap();
        bad[field] = value;
        invalid.push(json(bad));
    }
    for (field, value) in [
        (
            "url",
            serde_json::json!("https://github.com/other/repo/releases/download/unastar-v3.0.0/x"),
        ),
        ("asset", "different.tar.gz".into()),
        ("binary", "../unastar".into()),
        ("size", 0.into()),
        ("sha256", "a".repeat(63).into()),
        ("extra", true.into()),
    ] {
        let mut bad: serde_json::Value = serde_json::from_slice(&valid).unwrap();
        bad["targets"][key][field] = value;
        invalid.push(json(bad));
    }
    let mut oversized = valid.clone();
    oversized.resize(MAX_MANIFEST_BYTES + 1, b' ');
    invalid.push(oversized);
    invalid.push(b"broken".to_vec());
    let checks = invalid.len();
    for bytes in invalid {
        fs::write(pointer(cache), &bytes).unwrap();
        publish(cache, &servers[0], "200 OK", bytes);
        let path = open_managed(cache).unwrap();
        assert_ne!(path, installed);
        assert_eq!(fs::read(path).unwrap(), mock_binary(true));
    }
    assert_eq!(hits(&servers), [checks + 3, 0, 0]);
}

#[test]
fn explicit_installed_and_sibling_binaries_never_check_for_updates() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    offer(&runner.provision, &servers[0], "unastar-v2.0.0");
    let explicit = dir.path().join("override");
    for path in [&runner.sibling, &runner.installed, &explicit] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"local").unwrap();
    }
    runner.binary_override = Some(explicit.clone());
    assert_eq!(resolved(&runner), (explicit, false));
    runner.binary_override = None;
    assert_eq!(resolved(&runner), (runner.installed.clone(), false));
    fs::remove_file(&runner.installed).unwrap();
    assert_eq!(resolved(&runner), (runner.sibling.clone(), false));
    assert_eq!(hits(&servers), [0, 0, 0]);
    assert!(!pointer(&runner.provision).exists());
}

#[test]
fn cancelling_a_stalled_manifest_never_starts_the_pin_and_allows_an_immediate_retry() {
    let dir = scratch();
    let (runner, servers) = update_fixture(dir.path());
    let cache = &runner.provision;
    servers[0].stall_after.store(1, Ordering::SeqCst);
    let (handle, cancel) = cancel_pair();
    std::thread::scope(|scope| {
        let task = scope.spawn(|| runner.binary(&cancel));
        test_time::eventually("manifest requested", || hits(&servers)[0] == 1);
        drop(handle);
        assert!(matches!(task.join().unwrap(), Err(WorldError::Cancelled)));
    });
    assert_eq!(hits(&servers), [1, 0, 0]);
    assert!(!pointer(cache).exists());
    assert!(lock(&cache.next_check).is_none());
    servers[0].stall_after.store(0, Ordering::SeqCst);
    offer(cache, &servers[0], "unastar-v2.0.0");
    assert!(resolved(&runner).1);
    assert_eq!(hits(&servers), [3, 0, 0]);
}

#[test]
fn a_stalled_check_times_out_and_falls_back_to_a_pin_that_has_never_started() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &mut runner.provision;
    let (first, _) = cache.managed_binary(&Cancel::never()).unwrap().unwrap();
    assert_eq!(hits(&servers), [2, 0, 0]);
    cache.check_timeout = Duration::from_millis(500);
    servers[0].stall_after.store(8, Ordering::SeqCst);
    let (path, _) = cache.managed_binary(&Cancel::never()).unwrap().unwrap();
    assert_eq!(path, first);
    assert_eq!(hits(&servers), [3, 0, 0]);
}

#[cfg(unix)]
#[test]
fn a_stalled_update_server_never_delays_an_installed_server_and_the_next_open_upgrades() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let mut spec = spec(dir.path());
    spec.world.backend = Backend::Unastar;
    let cancel = Cancel::never();
    let (first, _, pending) = runner.configure(&spec, 1, &cancel).unwrap();
    assert!(!pointer(&runner.provision).exists());
    runner.provision.activate(pending.unwrap());
    let pinned = fs::read(pointer(&runner.provision)).unwrap();
    assert_eq!(hits(&servers), [2, 1, 1]);

    // A start that waited for the stalled check would leave none running below.
    runner.provision.check_timeout = 6 * test_time::DEFAULT_TIMEOUT;
    servers[0].stall_after.store(8, Ordering::SeqCst);
    *lock(&runner.provision.next_check) = None;
    let (offline, _, _) = runner.configure(&spec, 1, &cancel).unwrap();
    assert_eq!(offline.get_program(), first.get_program());
    assert!(env_path(&offline, "UNASTAR_BDS_DIR").is_dir());
    assert!(env_path(&offline, "UNASTAR_JAVA_SERVER_JAR").is_file());
    assert_eq!(
        env_path(&offline, "UNASTAR_CACHE_DIR"),
        runner.provision.root.join("cache")
    );
    let server = runner.start(&spec, &cancel).unwrap();
    test_time::eventually("manifest requested", || hits(&servers)[0] == 3);
    let update = lock(&runner.provision.update);
    assert!(!update.as_ref().unwrap().1.is_finished());
    drop(update);
    server.stop(test_time::DEFAULT_TIMEOUT).unwrap();
    assert_eq!(hits(&servers), [3, 1, 1]);

    runner.provision.stop_update();
    servers[0].stall_after.store(0, Ordering::SeqCst);
    let newer = offer(&runner.provision, &servers[0], "unastar-v2.0.0");
    for (expected, notice) in [(&pinned, None), (&newer, Some("Unastar updated to 2.0.0"))] {
        let server = runner.start(&spec, &cancel).unwrap();
        server.stop(test_time::DEFAULT_TIMEOUT).unwrap();
        settle(&runner.provision);
        assert_eq!(&fs::read(pointer(&runner.provision)).unwrap(), expected);
        assert_eq!(runner.take_update_notice().as_deref(), notice);
    }
    assert_eq!(hits(&servers), [5, 1, 1]);
}

#[test]
fn a_background_download_hides_its_progress_and_ends_with_the_launcher() {
    let dir = scratch();
    let (runner, servers) = update_fixture(dir.path());
    let cache = &runner.provision;
    let installed = open_managed(cache).unwrap();
    cache.downloads.set_op(None, None, 0, 0);
    let document = manifest(cache, "unastar-v2.0.0", b"stalled");
    servers[0].stall_after.store(8, Ordering::SeqCst);
    publish(
        cache,
        &servers[0],
        "200 OK",
        serde_json::to_vec(&document).unwrap(),
    );
    assert_eq!(open_managed(cache).unwrap(), installed);
    test_time::eventually("archive requested", || hits(&servers)[0] == 4);
    assert!(cache.downloads.active_download().is_none());
    assert_eq!(open_managed(cache).unwrap(), installed);
    assert_eq!(hits(&servers), [4, 0, 0]);

    let root = cache.root.clone();
    drop(runner);
    let left: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["releases"]);
}

#[test]
fn a_staged_update_survives_a_restart_and_a_missing_one_falls_back_without_downloading() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &runner.provision;
    let installed = open_managed(cache).unwrap();
    let staged = offer(cache, &servers[0], "unastar-v2.0.0");
    assert_eq!(open_managed(cache).unwrap(), installed);
    settle(cache);

    let (mut restarted, _) = fixture(dir.path());
    restarted.provision.sources = std::mem::take(&mut runner.provision.sources);
    restarted.provision.downloads.allow_host = Arc::new(|_| false);
    let cache = &restarted.provision;
    let updated = open_managed(cache).unwrap();
    assert_ne!(updated, installed);
    assert_eq!(fs::read(pointer(cache)).unwrap(), staged);

    let mut missing: serde_json::Value = serde_json::from_slice(&staged).unwrap();
    missing["tag"] = "unastar-v3.0.0".into();
    for target in missing["targets"].as_object_mut().unwrap().values_mut() {
        let url = target["url"].as_str().unwrap().replace("v2.0.0", "v3.0.0");
        target["url"] = url.into();
    }
    fs::write(
        selection(cache, "staged"),
        serde_json::to_vec(&missing).unwrap(),
    )
    .unwrap();
    assert_eq!(open_managed(cache).unwrap(), updated);
    assert!(!selection(cache, "staged").exists());
    assert_eq!(fs::read(pointer(cache)).unwrap(), staged);
    assert_eq!(hits(&servers), [4, 0, 0]);
}

#[test]
fn cancelling_a_staged_updates_probe_keeps_it_for_the_next_open() {
    static PROBING: AtomicBool = AtomicBool::new(false);

    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &mut runner.provision;
    let installed = open_managed(cache).unwrap();
    let staged = offer(cache, &servers[0], "unastar-v2.0.0");
    assert_eq!(open_managed(cache).unwrap(), installed);
    settle(cache);

    let probe = std::mem::replace(&mut cache.probe, |_, cancel| {
        PROBING.store(true, Ordering::SeqCst);
        let _ = cancel.receiver().recv();
        Err(failed("probe stopped"))
    });
    let (handle, cancel) = cancel_pair();
    std::thread::scope(|scope| {
        let task = scope.spawn(|| cache.managed_binary(&cancel));
        test_time::eventually("staged probe", || PROBING.load(Ordering::SeqCst));
        drop(handle);
        assert!(matches!(task.join().unwrap(), Err(WorldError::Cancelled)));
    });
    cache.probe = probe;
    assert_ne!(open_managed(cache).unwrap(), installed);
    assert_eq!(fs::read(pointer(cache)).unwrap(), staged);
    assert!(!selection(cache, "staged").exists());
    assert_eq!(hits(&servers), [4, 0, 0]);
}

/// The archived binary and the JAR are read once per version, however often the world reopens.
#[cfg(unix)]
#[test]
fn unchanged_binaries_and_jars_are_verified_once_and_changed_ones_again() {
    use crate::local_worlds::test_support::write_script;

    let dir = scratch();
    let (runner, servers) = update_fixture(dir.path());
    let mut spec = spec(dir.path());
    spec.world.backend = Backend::Unastar;
    let cache = &runner.provision;
    let open = || {
        let (command, _, pending) = runner.configure(&spec, 1, &Cancel::never())?;
        cache.activate(pending.unwrap());
        Ok::<_, WorldError>(command)
    };
    let command = open().unwrap();
    let binary = PathBuf::from(command.get_program());
    let probes = binary.with_file_name("probes");
    let counted = |body: &str| {
        let script = String::from_utf8(mock_binary(true)).unwrap();
        let count = format!("#!/bin/sh\necho >> '{}'\n{body}", probes.display());
        script.replacen("#!/bin/sh\n", &count, 1).into_bytes()
    };
    write_script(&binary, &counted(""));
    for _ in 0..3 {
        open().unwrap();
    }
    assert_eq!(fs::read(&probes).unwrap().len(), 1);
    write_script(&binary, &counted(": replaced\n"));
    for _ in 0..2 {
        open().unwrap();
    }
    assert_eq!(fs::read(&probes).unwrap().len(), 2);

    // Hashing checks for cancellation, so only a kept result can succeed here.
    let (handle, cancelled) = cancel_pair();
    drop(handle);
    let configure = || cache.configure_data(&mut Command::new("unused"), true, &cancelled);
    configure().unwrap();
    let jar = env_path(&command, "UNASTAR_JAVA_SERVER_JAR");
    let bytes = fs::read(&jar).unwrap();
    rewrite(&jar, &bytes);
    assert!(matches!(configure(), Err(WorldError::Cancelled)));
    open().unwrap();
    configure().unwrap();
    rewrite(&jar, &vec![0; bytes.len()]);
    assert!(
        open()
            .unwrap_err()
            .to_string()
            .contains("invalid Java cache")
    );
    fs::remove_file(&jar).unwrap();
    open().unwrap();
    assert_eq!(fs::read(&jar).unwrap(), bytes);

    write_script(&binary, b"#!/bin/sh\nexit 1\n");
    assert_eq!(open().unwrap().get_program(), binary.as_os_str());
    assert_eq!(fs::read(&binary).unwrap(), mock_binary(true));
    settle(cache);
    assert_eq!(hits(&servers)[1..], [1, 2]);
}

#[test]
fn a_rolled_back_pin_keeps_the_newer_install_and_local_binaries_still_win() {
    let dir = scratch();
    let (mut runner, servers) = fixture(dir.path());
    runner.provision.downloads.accept_eula().unwrap();
    let (first, managed) = resolved(&runner);
    assert!(managed);
    repin(&mut runner.provision, "unastar-v1.3.0");
    let (next, managed) = resolved(&runner);
    assert!(managed);
    assert_ne!(first, next);
    assert_eq!(hits(&servers), [2, 0, 0]);
    repin(&mut runner.provision, "unastar-v1.2.0");
    assert_eq!(resolved(&runner), (next.clone(), true));
    repin(&mut runner.provision, "unastar-v1.3.0");
    let recorded = fs::read(pointer(&runner.provision)).unwrap();
    let key = triple(runner.provision.downloads.platform).unwrap();
    let release = &mut runner.provision.sources.get_mut().unwrap().release;
    release.targets.get_mut(key).unwrap().archive.sha256 = "0".repeat(64);
    assert_eq!(resolved(&runner), (next, true));
    assert_eq!(fs::read(pointer(&runner.provision)).unwrap(), recorded);
    assert_eq!(hits(&servers), [3, 0, 0]);
    fs::create_dir_all(runner.sibling.parent().unwrap()).unwrap();
    fs::write(&runner.sibling, b"sibling").unwrap();
    assert_eq!(resolved(&runner), (runner.sibling.clone(), false));
    fs::write(&runner.installed, b"manual").unwrap();
    assert_eq!(resolved(&runner), (runner.installed, false));
    assert_eq!(hits(&servers), [3, 0, 0]);
}
