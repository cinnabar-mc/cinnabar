//! Synthetic release and Mojang archives served only on loopback.

use std::sync::atomic::Ordering;

use bridge::Backend;
use launcher::{
    install_layout::Platform as LayoutPlatform,
    local_worlds::world::{NewWorld, UnavailableReason},
};

use super::super::UnastarRunner;
use super::*;
use crate::local_worlds::{
    Manager, cancel_pair,
    manager::Parts,
    process::Runner,
    provision::RuntimeInfo,
    store::Store,
    test_support::{FakeMojang, VERSION, build_zip, scratch, spec},
};

/// The fixture and its expected digest always cover the same bytes.
fn serve(bytes: Vec<u8>) -> (FakeMojang, Artifact) {
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let size = Some(bytes.len() as u64);
    let server = FakeMojang::start(VERSION, bytes);
    let url = format!("{}/bin-linux/fixture", server.base);
    (server, Artifact { url, sha256, size })
}

/// Match the Unix release layout, including a nested notice that is not an executable.
fn release_tar(binary: &[u8]) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(encoder);
    for (name, bytes) in [
        ("unastar", binary),
        ("notices/license", b"fixture".as_slice()),
    ] {
        let mut header = tar::Header::new_ustar();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, name, bytes).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

/// Stand in for a release binary with and without runtime loading.
fn mock_binary(runtime_data: bool) -> Vec<u8> {
    let output = serde_json::json!({"runtime_data": runtime_data, "generators": ["bedrock"]});
    #[cfg(unix)]
    let script = format!("#!/bin/sh\ntest \"$1\" = --capabilities || exit 1\necho '{output}'\n");
    #[cfg(windows)]
    let script =
        format!("@echo off\r\nif not \"%~1\"==\"--capabilities\" exit /b 1\r\necho {output}\r\n");
    script.into_bytes()
}

/// Use a release target even on hosts that cannot execute official BDS.
fn fixture(root: &Path) -> (UnastarRunner, [FakeMojang; 3]) {
    let layout = launcher::test_support::scratch_at(LayoutPlatform::Linux, root);
    let mut runner = UnastarRunner {
        binary_override: None,
        generator: None,
        ..UnastarRunner::new(&layout)
    };
    let (binary, artifact) = serve(release_tar(&mock_binary(true)));
    let (packs, bds) = serve(build_zip(&[
        ("behavior_packs/vanilla/features/test.json", b"feature"),
        ("definitions/fixture.json", b"definition"),
        ("resource_packs/ignored.json", b"ignored"),
        ("bedrock_server", b"ignored"),
    ]));
    let (jar, java) = serve(build_zip(&[(
        "data/minecraft/worldgen/test.json",
        b"noise",
    )]));
    let ports = [binary.port(), packs.port(), jar.port()];
    let setup = &mut runner.provision;
    setup.downloads.platform = Platform {
        os: "darwin",
        arch: "arm64",
    };
    setup.downloads.allow_host = Arc::new(move |url| {
        url.host_str() == Some("127.0.0.1") && url.port().is_some_and(|port| ports.contains(&port))
    });
    let key = triple(setup.downloads.platform).unwrap();
    let mut sources = Sources::pinned();
    sources.bds = bds;
    sources.java.jar = java;
    sources.release.tag = "unastar-v1.2.0".into();
    sources.release.targets.clear();
    sources.release.targets.insert(
        key.into(),
        Target {
            asset: format!("unastar-{key}.tar.gz"),
            binary: "unastar".into(),
            archive: artifact,
        },
    );
    setup.sources = OnceLock::from(sources);
    (runner, [binary, packs, jar])
}

/// Count requests independently for each source.
fn hits(servers: &[FakeMojang; 3]) -> [usize; 3] {
    servers
        .each_ref()
        .map(|server| server.hits.load(Ordering::SeqCst))
}

/// The runner must set each path explicitly, independently of the test process's environment.
fn env_path(command: &Command, name: &str) -> PathBuf {
    command
        .get_envs()
        .find_map(|(key, value)| (key == name).then(|| PathBuf::from(value.unwrap())))
        .unwrap()
}

#[test]
fn release_pins_match_the_target_and_exclude_untrusted_redirects() {
    let mut pins = Sources::pinned();
    assert!(allowed(&Url::parse(&pins.java.jar.url).unwrap()));
    assert!(pins.java.jar.size.is_some_and(|size| size > 0));
    assert!(allowed(&Url::parse(&pins.bds.url).unwrap()));
    assert!(github_release(
        &Url::parse(&format!("{RELEASES}{LATEST}")).unwrap()
    ));
    for url in [
        "https://objects.githubusercontent.com/release",
        "https://release-assets.githubusercontent.com/release",
    ] {
        assert!(github_release(&Url::parse(url).unwrap()));
    }
    for url in [
        "https://github.com/other/axolotl-stack/releases/download/tag/file",
        "https://github.com/cinnabar-mc/axolotl-stack/releases-extra/download/tag/file",
        "https://objects.githubusercontent.com:8443/release",
        "http://release-assets.githubusercontent.com/release",
        &pins.java.jar.url,
        &pins.bds.url,
    ] {
        assert!(!github_release(&Url::parse(url).unwrap()));
    }
    for url in [
        "http://github.com/cinnabar-mc/axolotl-stack",
        "https://piston-data.mojang.com.invalid/server.jar",
        "https://github.com.invalid/release",
        "http://127.0.0.1/release",
    ] {
        assert!(!allowed(&Url::parse(url).unwrap()));
    }
    let release = &mut pins.release;
    let key = triple(Platform {
        os: "windows",
        arch: "amd64",
    })
    .unwrap();
    let asset = format!("unastar-{key}.zip");
    release.tag = "unastar-vfixture".into();
    release.commit = "a".repeat(40);
    let url = format!("{RELEASES}/download/{}/{asset}", release.tag);
    release.targets = serde_json::from_value(serde_json::json!({
        (key): {"asset": asset, "binary": "unastar.exe", "size": 123, "url": url, "sha256": "0".repeat(64)}
    })).unwrap();
    assert!(release.valid(RELEASES));
    release.targets.get_mut(key).unwrap().archive.sha256.clear();
    assert!(!release.valid(RELEASES));
}

/// Use the fixture's archive server for both the latest document and tagged assets.
fn update_fixture(root: &Path) -> (UnastarRunner, [FakeMojang; 3]) {
    let (mut runner, servers) = fixture(root);
    let sources = runner.provision.sources.get_mut().unwrap();
    sources.releases = format!("{}/bin-linux", servers[0].base);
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

/// Make a new check due without sleeping or reopening the fake server.
fn publish(cache: &UnastarProvision, server: &FakeMojang, status: &'static str, body: Vec<u8>) {
    server.reply(&format!("/bin-linux{LATEST}"), status, body);
    *lock(&cache.next_check) = None;
}

/// Each archive has different bytes from the pin and from every other tag.
fn offer(cache: &UnastarProvision, server: &FakeMojang, tag: &str) -> Vec<u8> {
    let archive = release_tar(tag.as_bytes());
    let document = manifest(cache, tag, &archive);
    let key = triple(cache.downloads.platform).unwrap();
    let url = document["targets"][key]["url"].as_str().unwrap();
    server.reply(url.strip_prefix(&server.base).unwrap(), "200 OK", archive);
    let bytes = serde_json::to_vec(&document).unwrap();
    publish(cache, server, "200 OK", bytes.clone());
    bytes
}

/// The offline pointer survives launcher restarts and is scoped to one protocol.
fn pointer(cache: &UnastarProvision) -> PathBuf {
    let protocol = cache.sources.get().unwrap().release.protocol;
    cache
        .root
        .join("releases")
        .join(format!("latest-protocol-{protocol}.json"))
}

#[test]
fn a_newer_compatible_release_upgrades_once_and_reopens_from_disk_offline() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &runner.provision;
    let cancel = Cancel::never();
    publish(cache, &servers[0], "500 Internal Server Error", vec![]);
    let pinned = cache.managed_binary(&cancel).unwrap().unwrap();
    assert_eq!(hits(&servers), [2, 0, 0]);
    assert_eq!(cache.managed_binary(&cancel).unwrap().unwrap(), pinned);
    assert_eq!(hits(&servers), [2, 0, 0]);

    let tag = "unastar-v1.10.0+build.2";
    let bytes = offer(cache, &servers[0], tag);
    let path = cache.managed_binary(&cancel).unwrap().unwrap();
    let hash = format!("{:x}", Sha256::digest(release_tar(tag.as_bytes())));
    assert_eq!(
        path,
        cache
            .root
            .join("releases")
            .join(format!("{tag}-{hash}/unastar"))
    );
    assert_eq!(fs::read(&path).unwrap(), tag.as_bytes());
    assert_eq!(fs::read(pinned).unwrap(), mock_binary(true));
    assert_eq!(fs::read(pointer(cache)).unwrap(), bytes);
    assert_eq!(cache.managed_binary(&cancel).unwrap().unwrap(), path);
    assert_eq!(hits(&servers), [4, 0, 0]);

    let (mut reopened, _) = fixture(dir.path());
    reopened.provision.sources = std::mem::take(&mut runner.provision.sources);
    reopened.provision.downloads.allow_host = Arc::new(|_| false);
    assert_eq!(reopened.binary(&cancel).unwrap(), (path, true));
    assert_eq!(hits(&servers), [4, 0, 0]);
}

#[test]
fn an_empty_pin_can_bootstrap_and_never_forgets_a_working_binary_on_update_failure() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &mut runner.provision;
    let pin = &mut cache.sources.get_mut().unwrap().release;
    pin.tag.clear();
    pin.commit.clear();
    pin.targets.clear();
    let open = || cache.managed_binary(&Cancel::never()).unwrap();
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
    assert_ne!(open().unwrap(), installed);
    assert_eq!(fs::read(pointer(cache)).unwrap(), newer);
}

#[test]
fn neither_the_pin_nor_an_installed_update_can_be_displaced_by_an_older_version() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &mut runner.provision;
    let cancel = Cancel::never();
    offer(cache, &servers[0], "unastar-v1.1.9");
    let pinned = cache.managed_binary(&cancel).unwrap().unwrap();
    assert_eq!(fs::read(pinned).unwrap(), mock_binary(true));
    assert!(!pointer(cache).exists());
    let latest = offer(cache, &servers[0], "unastar-v2.0.0");
    let upgraded = cache.managed_binary(&cancel).unwrap().unwrap();
    for tag in [
        "unastar-v1.9.0",
        "unastar-v2.0.0-rc.1",
        "unastar-v2.0.0+rebuilt",
    ] {
        offer(cache, &servers[0], tag);
        assert_eq!(cache.managed_binary(&cancel).unwrap().unwrap(), upgraded);
    }
    assert_eq!(hits(&servers), [7, 0, 0]);
    assert_eq!(fs::read(pointer(cache)).unwrap(), latest);
    cache.sources.get_mut().unwrap().release.tag = "unastar-v3.0.0".into();
    let next_pin = cache.managed_binary(&cancel).unwrap().unwrap();
    assert_eq!(fs::read(next_pin).unwrap(), mock_binary(true));
    assert_eq!(hits(&servers), [8, 0, 0]);
}

#[test]
fn four_part_tags_order_builds_numerically_and_a_missing_new_pin_keeps_offline_play() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let cache = &mut runner.provision;
    let game = protocol::GAME_VERSION;
    cache.sources.get_mut().unwrap().release.tag = format!("unastar-v{game}.1");
    let open = |cache: &UnastarProvision| cache.managed_binary(&Cancel::never()).unwrap().unwrap();
    for build in [2, 10] {
        let tag = format!("unastar-v{game}.{build}");
        offer(cache, &servers[0], &tag);
        assert_eq!(fs::read(open(cache)).unwrap(), tag.as_bytes());
    }
    let installed = open(cache);
    offer(cache, &servers[0], &format!("unastar-v{game}.9"));
    assert_eq!(open(cache), installed);
    assert_eq!(hits(&servers), [5, 0, 0]);
    cache.sources.get_mut().unwrap().release.tag = format!("unastar-v{game}.11");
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
    let cancel = Cancel::never();
    let installed = cache.managed_binary(&cancel).unwrap().unwrap();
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
        let path = cache.managed_binary(&cancel).unwrap().unwrap();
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
    let cancel = Cancel::never();
    assert_eq!(runner.binary(&cancel).unwrap(), (explicit, false));
    runner.binary_override = None;
    assert_eq!(
        runner.binary(&cancel).unwrap(),
        (runner.installed.clone(), false)
    );
    fs::remove_file(&runner.installed).unwrap();
    assert_eq!(
        runner.binary(&cancel).unwrap(),
        (runner.sibling.clone(), false)
    );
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
    assert!(runner.binary(&Cancel::never()).unwrap().1);
    assert_eq!(hits(&servers), [3, 0, 0]);
}

#[cfg(unix)]
#[test]
fn manifest_request_timeout_still_prepares_the_cached_server_and_worldgen_data() {
    let dir = scratch();
    let (mut runner, servers) = update_fixture(dir.path());
    let archive = release_tar(&mock_binary(true));
    let release = manifest(&runner.provision, "unastar-v2.0.0", &archive);
    publish(
        &runner.provision,
        &servers[0],
        "200 OK",
        serde_json::to_vec(&release).unwrap(),
    );
    let mut spec = spec(dir.path());
    spec.world.backend = Backend::Unastar;
    let (first, _) = runner.configure(&spec, 1, &Cancel::never()).unwrap();
    assert!(Path::new(first.get_program()).starts_with(runner.provision.root.join("releases")));
    assert!(pointer(&runner.provision).is_file());
    assert_eq!(hits(&servers), [2, 1, 1]);

    runner.provision.downloads.stall_timeout = Duration::ZERO;
    *lock(&runner.provision.next_check) = None;
    let (offline, _) = runner.configure(&spec, 1, &Cancel::never()).unwrap();
    assert_eq!(offline.get_program(), first.get_program());
    assert!(env_path(&offline, "UNASTAR_BDS_DIR").is_dir());
    assert!(env_path(&offline, "UNASTAR_JAVA_SERVER_JAR").is_file());
    assert_eq!(
        env_path(&offline, "UNASTAR_CACHE_DIR"),
        runner.provision.root.join("cache")
    );
    assert_eq!(hits(&servers), [2, 1, 1]);
}

#[test]
fn opening_controls_consent_progress_and_cancellation_even_without_docker() {
    let dir = scratch();
    let (mut runner, servers) = fixture(dir.path());
    runner.provision.sources.get_mut().unwrap().releases = format!("{}/bin-linux", servers[0].base);
    publish(
        &runner.provision,
        &servers[0],
        "500 Internal Server Error",
        Vec::new(),
    );
    let cache = runner.provision.root.clone();
    let setup = Arc::new(Provisioner::new(
        runner.provision.downloads.root.clone(),
        VERSION.into(),
    ));
    setup.set_runtime(RuntimeInfo::none(
        "no Docker",
        Some(UnavailableReason::DockerMissing),
    ));
    let mut parts = Parts::new(Arc::new(Store::open(dir.path().join("worlds")).unwrap()));
    parts.setup = Some(setup);
    parts.unastar = Some(Arc::new(runner));
    let manager = Manager::from_parts(parts);
    let world = manager
        .create(&NewWorld {
            name: "Rust".into(),
            backend: Some(Backend::Unastar),
            ..Default::default()
        })
        .unwrap();
    assert!(matches!(
        manager.open(&world.id, None),
        Err(WorldError::EulaRequired)
    ));
    manager.accept_eula().unwrap();
    assert_eq!(hits(&servers), [0, 0, 0]);
    assert!(!cache.exists());
    servers[0].stall_after.store(8, Ordering::SeqCst);
    manager.open(&world.id, None).unwrap();
    test_time::eventually("Rust BDS download progress", || {
        manager.status().setup.is_some_and(|s| {
            s.state == SetupState::Downloading && s.bytes_done == 8 && s.bytes_total > 8
        })
    });
    assert_eq!(
        manager.bds_status().unavailable,
        Some(UnavailableReason::DockerMissing)
    );
    manager.leave();
    manager.shutdown();
    assert_eq!(hits(&servers), [2, 0, 0]);
    assert_eq!(fs::read_dir(cache).unwrap().count(), 0);
}

#[test]
fn local_builds_skip_release_downloads_and_reuse_verified_worldgen_data() {
    let dir = scratch();
    let (mut runner, servers) = fixture(dir.path());
    let local = dir
        .path()
        .join(if cfg!(windows) { "local.cmd" } else { "local" });
    #[cfg(unix)]
    crate::local_worlds::test_support::write_script(&local, &mock_binary(true));
    #[cfg(windows)]
    fs::write(&local, mock_binary(true)).unwrap();
    runner.binary_override = Some(local.clone());
    runner.provision.downloads.accept_eula().unwrap();
    let mut spec = spec(dir.path());
    spec.world.backend = Backend::Unastar;
    let data = runner.provision.root.join("worldgen-data");
    let sources = runner.provision.sources.get().unwrap();
    let bds = data.join("bds").join(format!(
        "{}-{}",
        server_pin().server_version,
        sources.bds.sha256
    ));
    let jar = data
        .join("java")
        .join(format!(
            "{}-{}",
            sources.java.version, sources.java.jar.sha256
        ))
        .join("server.jar");
    for _ in 0..2 {
        let (command, _) = runner.configure(&spec, 1, &Cancel::never()).unwrap();
        assert_eq!(command.get_program(), local.as_os_str());
        assert_eq!(env_path(&command, "UNASTAR_BDS_DIR"), bds);
        assert_eq!(env_path(&command, "UNASTAR_DATA_DIR"), bds);
        assert_eq!(env_path(&command, "UNASTAR_JAVA_SERVER_JAR"), jar);
        assert_eq!(hits(&servers), [0, 1, 1]);
        assert!(runner.setup_progress().is_none());
    }
    assert!(!runner.installed.exists());
    assert!(
        bds.join("behavior_packs/vanilla/features/test.json")
            .is_file()
    );
    assert!(bds.join("definitions/fixture.json").is_file());
    assert!(!bds.join("resource_packs").exists());
    assert!(!bds.join("bedrock_server").exists());
    let publish = || {
        runner
            .provision
            .install_jar(&jar, &sources.java, &Cancel::never())
    };
    publish().unwrap();
    let damaged = vec![0; fs::read(&jar).unwrap().len()];
    fs::write(&jar, &damaged).unwrap();
    assert!(runner.configure(&spec, 1, &Cancel::never()).is_err());
    assert_eq!(hits(&servers), [0, 1, 2]);
    assert!(publish().is_err());
    assert_eq!(fs::read(&jar).unwrap(), damaged);
    fs::remove_file(&jar).unwrap();
    runner.configure(&spec, 1, &Cancel::never()).unwrap();
    assert!(verified(&jar, &sources.java.jar, &Cancel::never()).unwrap());
    fs::remove_dir_all(bds.join(DEFINITIONS)).unwrap();
    assert!(runner.configure(&spec, 1, &Cancel::never()).is_err());
    assert!(bds.join(PACKS).is_dir());
    assert_eq!(hits(&servers), [0, 1, 4]);
    fs::remove_dir_all(&bds).unwrap();
    runner.configure(&spec, 1, &Cancel::never()).unwrap();
    assert_eq!(hits(&servers), [0, 2, 4]);
}

#[cfg(unix)]
#[test]
fn only_required_data_propagates_bedrock_cache_lookup_errors() {
    let dir = scratch();
    let (runner, servers) = fixture(dir.path());
    let cache = &runner.provision;
    cache.downloads.accept_eula().unwrap();
    let data = cache.root.join("worldgen-data");
    fs::create_dir_all(&data).unwrap();
    std::os::unix::fs::symlink("bds", data.join("bds")).unwrap();
    let configure =
        |required| cache.configure_data(&mut Command::new("unused"), required, &Cancel::never());
    configure(false).unwrap();
    assert!(configure(true).is_err());
    assert_eq!(hits(&servers), [0, 0, 0]);
}

#[test]
fn a_late_publisher_keeps_the_winning_pack_directory_and_checks_its_digest() {
    let dir = scratch();
    let (runner, servers) = fixture(dir.path());
    let cache = &runner.provision;
    cache.downloads.accept_eula().unwrap();
    let source = &cache.sources.get().unwrap().bds;
    let dest = cache.root.join("fixture");
    let publish = || cache.install_packs(&dest, source, &Cancel::never());
    publish().unwrap();
    let sentinel = dest.join("winner");
    fs::write(&sentinel, b"original").unwrap();
    publish().unwrap();
    assert_eq!(hits(&servers), [0, 2, 0]);
    assert_eq!(fs::read(&sentinel).unwrap(), b"original");
    fs::write(dest.join(INSTALL_MANIFEST), b"{}").unwrap();
    assert!(publish().is_err());
    assert_eq!(fs::read(&sentinel).unwrap(), b"original");
    assert_eq!(fs::read_dir(&cache.root).unwrap().count(), 1);
}

#[test]
fn legacy_binary_without_runtime_support_never_fetches_anything() {
    let dir = scratch();
    let (mut runner, servers) = fixture(dir.path());
    let path = dir.path().join(if cfg!(windows) {
        "legacy.cmd"
    } else {
        "legacy"
    });
    #[cfg(unix)]
    crate::local_worlds::test_support::write_script(&path, &mock_binary(false));
    #[cfg(windows)]
    fs::write(&path, mock_binary(false)).unwrap();
    runner.sibling = path;
    runner.provision.downloads.accept_eula().unwrap();
    runner
        .configure(&spec(dir.path()), 1, &Cancel::never())
        .unwrap();
    assert_eq!(hits(&servers), [0, 0, 0]);
    assert!(!runner.provision.root.exists());
}

#[test]
fn both_release_formats_publish_only_the_verified_binary() {
    let dir = scratch();
    let (mut runner, servers) = fixture(dir.path());
    let cache = &mut runner.provision;
    assert!(matches!(
        cache.managed_binary(&Cancel::never()),
        Err(WorldError::EulaRequired)
    ));
    assert_eq!(hits(&servers), [0, 0, 0]);
    cache.downloads.accept_eula().unwrap();
    let dest = cache.managed_binary(&Cancel::never()).unwrap().unwrap();
    assert!(!runner.installed.exists());
    assert!(dest.starts_with(cache.root.join("releases")));
    assert_eq!(fs::read(&dest).unwrap(), mock_binary(true));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(dest).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    assert_eq!(hits(&servers), [1, 0, 0]);

    let (zip, archive) = serve(build_zip(&[
        ("unastar.exe", b"server"),
        ("LICENSE", b"text"),
    ]));
    let port = zip.port();
    cache.downloads.allow_host =
        Arc::new(move |url| url.host_str() == Some("127.0.0.1") && url.port() == Some(port));
    cache.downloads.platform = Platform {
        os: "windows",
        arch: "amd64",
    };
    let key = triple(cache.downloads.platform).unwrap();
    cache.sources.get_mut().unwrap().release.targets.insert(
        key.into(),
        Target {
            asset: format!("unastar-{key}.zip"),
            binary: "unastar.exe".into(),
            archive,
        },
    );
    let windows = cache.managed_binary(&Cancel::never()).unwrap().unwrap();
    assert_eq!(fs::read(&windows).unwrap(), b"server");
    assert!(!windows.with_file_name("LICENSE").exists());
}

#[test]
fn upgrading_and_rolling_back_resolve_the_current_pin_after_local_installs() {
    let dir = scratch();
    let (mut runner, servers) = fixture(dir.path());
    runner.provision.downloads.accept_eula().unwrap();
    let cancel = Cancel::never();
    let (first, managed) = runner.binary(&cancel).unwrap();
    assert!(managed);
    let release = &mut runner.provision.sources.get_mut().unwrap().release;
    let original = std::mem::replace(&mut release.tag, "unastar-vnext".into());
    let (next, managed) = runner.binary(&cancel).unwrap();
    assert!(managed);
    assert_ne!(first, next);
    assert_eq!(hits(&servers), [2, 0, 0]);
    runner.provision.sources.get_mut().unwrap().release.tag = original;
    assert_eq!(runner.binary(&cancel).unwrap(), (first, true));
    let key = triple(runner.provision.downloads.platform).unwrap();
    let release = &mut runner.provision.sources.get_mut().unwrap().release;
    release.targets.get_mut(key).unwrap().archive.sha256 = "0".repeat(64);
    assert!(
        runner
            .binary(&cancel)
            .unwrap_err()
            .to_string()
            .contains("SHA-256")
    );
    assert_eq!(hits(&servers), [3, 0, 0]);
    fs::create_dir_all(runner.sibling.parent().unwrap()).unwrap();
    fs::write(&runner.sibling, b"sibling").unwrap();
    assert_eq!(
        runner.binary(&cancel).unwrap(),
        (runner.sibling.clone(), false)
    );
    fs::write(&runner.installed, b"manual").unwrap();
    assert_eq!(runner.binary(&cancel).unwrap(), (runner.installed, false));
    assert_eq!(hits(&servers), [3, 0, 0]);
}

#[test]
fn bad_hashes_never_replace_a_cache_or_publish_a_binary() {
    let dir = scratch();
    let (mut runner, servers) = fixture(dir.path());
    let cache = &mut runner.provision;
    cache.downloads.accept_eula().unwrap();
    let key = triple(cache.downloads.platform).unwrap();
    let pins = cache.sources.get_mut().unwrap();
    pins.release.targets.get_mut(key).unwrap().archive.sha256 = "0".repeat(64);
    let jar = cache
        .root
        .join("worldgen-data/java")
        .join(format!("{}-{}", pins.java.version, pins.java.jar.sha256))
        .join("server.jar");
    create_private_dir(jar.parent().unwrap()).unwrap();
    fs::write(&jar, b"old cache").unwrap();
    pins.java.jar.sha256 = "0".repeat(64);
    assert!(
        cache
            .managed_binary(&Cancel::never())
            .unwrap_err()
            .to_string()
            .contains("SHA-256")
    );
    assert!(!runner.installed.exists());
    let error = cache
        .configure_data(&mut Command::new("unused"), true, &Cancel::never())
        .unwrap_err();
    assert!(error.to_string().contains("SHA-256"));
    assert_eq!(fs::read(jar).unwrap(), b"old cache");
    assert_eq!(hits(&servers), [1, 1, 1]);
    assert_eq!(fs::read_dir(&cache.root).unwrap().count(), 1);
}

#[test]
fn data_only_extraction_checks_unselected_paths_and_requires_both_trees() {
    let dir = scratch();
    let (mut runner, _) = fixture(dir.path());
    let cache = &mut runner.provision;
    cache.downloads.accept_eula().unwrap();
    let dest = cache.root.join("fixture");
    for name in ["../escape", "behavior_packs/../../escape", "other/missing"] {
        let (server, source) = serve(build_zip(&[("definitions/file", b"data"), (name, b"bad")]));
        cache.downloads.allow_host = Arc::clone(&server.provisioner(dir.path()).allow_host);
        let error = cache
            .install_packs(&dest, &source, &Cancel::never())
            .unwrap_err();
        if name.contains("..") {
            assert!(matches!(error, WorldError::Rejected(_)));
        } else {
            assert!(error.to_string().contains("lacks worldgen data"));
        }
        assert!(!dest.exists());
        assert_eq!(fs::read_dir(&cache.root).unwrap().count(), 0);
    }
}

#[test]
fn cancellation_mid_data_download_leaves_no_partial_install() {
    let dir = scratch();
    let (runner, servers) = fixture(dir.path());
    let cache = &runner.provision;
    cache.downloads.accept_eula().unwrap();
    servers[1].stall_after.store(15, Ordering::SeqCst);
    let (handle, cancel) = cancel_pair();
    std::thread::scope(|scope| {
        let task = scope.spawn(|| cache.configure_data(&mut Command::new("unused"), true, &cancel));
        test_time::eventually("BDS bytes arrived", || {
            cache
                .downloads
                .active_download()
                .is_some_and(|s| s.bytes_done == 15)
        });
        drop(handle);
        assert!(matches!(task.join().unwrap(), Err(WorldError::Cancelled)));
    });
    assert_eq!(hits(&servers), [0, 1, 0]);
    assert_eq!(fs::read_dir(&cache.root).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn managed_retries_require_a_successful_probe_and_finish_interrupted_data_setup() {
    use crate::local_worlds::test_support::write_script;

    let dir = scratch();
    let (runner, servers) = fixture(dir.path());
    runner.provision.downloads.accept_eula().unwrap();
    let mut spec = spec(dir.path());
    spec.world.backend = Backend::Unastar;
    spec.world.generator = launcher::local_worlds::world::Generator::Normal;
    servers[1].stall_after.store(15, Ordering::SeqCst);
    let (handle, cancel) = cancel_pair();
    std::thread::scope(|scope| {
        let task = scope.spawn(|| runner.configure(&spec, 1, &cancel));
        test_time::eventually("managed release started downloading packs", || {
            hits(&servers)[1] == 1 && runner.setup_progress().is_some_and(|s| s.bytes_done == 15)
        });
        drop(handle);
        assert!(matches!(task.join().unwrap(), Err(WorldError::Cancelled)));
    });
    servers[1].stall_after.store(0, Ordering::SeqCst);
    let (binary, managed) = runner.binary(&Cancel::never()).unwrap();
    assert!(managed);
    write_script(&binary, b"#!/bin/sh\nexit 1\n");
    let error = runner.configure(&spec, 1, &Cancel::never()).unwrap_err();
    assert!(error.to_string().contains("--capabilities"));
    assert_eq!(hits(&servers), [1, 1, 0]);
    write_script(&binary, &mock_binary(false));
    let (command, _) = runner.configure(&spec, 1, &Cancel::never()).unwrap();
    assert_eq!(command.get_program(), binary.as_os_str());
    assert!(env_path(&command, "UNASTAR_BDS_DIR").is_dir());
    assert!(env_path(&command, "UNASTAR_JAVA_SERVER_JAR").is_file());
    assert_eq!(hits(&servers), [1, 2, 1]);
}

#[cfg(unix)]
#[test]
fn a_cold_open_installs_once_then_reuses_every_artifact_offline() {
    let dir = scratch();
    let (runner, servers) = fixture(dir.path());
    runner.provision.downloads.accept_eula().unwrap();
    let mut spec = spec(dir.path());
    spec.world.backend = Backend::Unastar;
    for _ in 0..2 {
        let (command, _) = runner.configure(&spec, 1, &Cancel::never()).unwrap();
        assert!(
            Path::new(command.get_program()).starts_with(runner.provision.root.join("releases"))
        );
        assert!(!runner.installed.exists());
        assert!(env_path(&command, "UNASTAR_BDS_DIR").is_dir());
        assert!(env_path(&command, "UNASTAR_JAVA_SERVER_JAR").is_file());
        assert_eq!(hits(&servers), [1, 1, 1]);
    }
}

/// Place the executable name in PAX metadata and force a GNU long name for a notice.
fn extended_tar(archive: &Path, path: &[u8], kind: tar::EntryType) {
    let encoder =
        flate2::write::GzEncoder::new(File::create(archive).unwrap(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(encoder);
    let mut append = |kind, name: &str, bytes: &[u8]| {
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(kind);
        header.set_size(bytes.len() as u64);
        tar.append_data(&mut header, name, bytes).unwrap();
    };
    append(tar::EntryType::XGlobalHeader, "GlobalHead", b"11 uid=123\n");
    append(tar::EntryType::Directory, "notices/", b"");
    append(
        tar::EntryType::Regular,
        &format!("notices/{}", "a".repeat(140)),
        b"text",
    );
    tar.append_pax_extensions([("path", path)]).unwrap();
    let mut header = tar::Header::new_ustar();
    header.set_entry_type(kind);
    header.set_size(6);
    tar.append_data(&mut header, "placeholder", b"server".as_slice())
        .unwrap();
    tar.into_inner().unwrap().finish().unwrap();
}

#[test]
fn tar_resolves_extensions_and_accepts_a_dot_prefixed_root_binary() {
    let dir = scratch();
    let archive = dir.path().join("release");
    let binary = dir.path().join("unastar");
    extended_tar(&archive, b"./unastar", tar::EntryType::Regular);
    extract_tar(&archive, &binary, &Cancel::never()).unwrap();
    assert_eq!(fs::read(binary).unwrap(), b"server");
    assert!(!dir.path().join("notices").exists());
}

#[test]
fn resolved_tar_entries_still_reject_traversal_links_and_special_files() {
    use tar::EntryType;

    let dir = scratch();
    let archive = dir.path().join("release");
    let binary = dir.path().join("unastar");
    for (path, kind) in [
        ("../unastar", EntryType::Regular),
        ("unastar", EntryType::Link),
        ("unastar", EntryType::Symlink),
        ("unastar", EntryType::Fifo),
        ("unastar", EntryType::Char),
        ("unastar", EntryType::Block),
    ] {
        extended_tar(&archive, path.as_bytes(), kind);
        assert!(matches!(
            extract_tar(&archive, &binary, &Cancel::never()),
            Err(WorldError::Rejected(_))
        ));
        assert!(!binary.exists());
    }
}

#[test]
fn a_tar_entry_cannot_escape_the_staging_directory() {
    let dir = scratch();
    let archive = dir.path().join("release");
    let encoder =
        flate2::write::GzEncoder::new(File::create(&archive).unwrap(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(encoder);
    let mut header = tar::Header::new_ustar();
    header.as_mut_bytes()[..9].copy_from_slice(b"../escape");
    header.set_size(1);
    header.set_cksum();
    tar.append(&header, b"x".as_slice()).unwrap();
    tar.into_inner().unwrap().finish().unwrap();
    let binary = dir.path().join("stage/unastar");
    assert!(matches!(
        extract_tar(&archive, &binary, &Cancel::never()),
        Err(WorldError::Rejected(_))
    ));
    assert!(!dir.path().join("escape").exists());
}
