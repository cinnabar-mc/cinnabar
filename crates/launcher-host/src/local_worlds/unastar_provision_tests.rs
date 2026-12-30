//! Synthetic release and Mojang archives served only on loopback.

use std::sync::atomic::Ordering;

use bridge::Backend;
use launcher::local_worlds::world::{Generator, NewWorld, UnavailableReason};

use super::super::{BDS_TRANSPORT, BEDROCK, FLAT, JAVA, UnastarRunner};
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
pub(super) fn release_tar(binary: &[u8]) -> Vec<u8> {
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

/// A complete capability report from a managed server.
pub(super) fn capabilities() -> serde_json::Value {
    serde_json::json!({
        "runtime_data": true, "generators": [BEDROCK, FLAT],
        "protocol": protocol::PROTOCOL_VERSION, "game_version": protocol::GAME_VERSION,
        "transports": [BDS_TRANSPORT]
    })
}

/// Stand in for a release binary with and without runtime loading.
pub(super) fn mock_binary(runtime_data: bool) -> Vec<u8> {
    let mut output = capabilities();
    output["runtime_data"] = runtime_data.into();
    script(&output)
}

/// A real subprocess that reports the supplied capabilities and can serve an offline open.
pub(super) fn script(output: &serde_json::Value) -> Vec<u8> {
    #[cfg(unix)]
    let script = format!(
        r#"#!/bin/sh
if test "$1" = --capabilities; then echo '{output}'; exit 0; fi
test -d "$UNASTAR_CACHE_DIR" || exit 1
echo '{}'
read -r line
test "$line" = stop
"#,
        super::super::UNASTAR_READY_MARKER
    );
    #[cfg(windows)]
    let script =
        format!("@echo off\r\nif not \"%~1\"==\"--capabilities\" exit /b 1\r\necho {output}\r\n");
    script.into_bytes()
}

/// Use a release target even on hosts that cannot execute official BDS.
pub(super) fn fixture(root: &Path) -> (UnastarRunner, [FakeMojang; 3]) {
    let layout = launcher::test_support::scratch_in(root);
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
    sources.releases = format!("{}/bin-linux", binary.base);
    sources.release.commit = "a".repeat(40);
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
    repin(setup, "unastar-v1.2.0");
    *lock(&setup.next_check) = Some(Instant::now() + CHECK_INTERVAL);
    #[cfg(windows)]
    {
        // Windows needs a .cmd extension to run the archived fixture script.
        setup.probe = |path, cancel| {
            let dir = scratch();
            let cmd = dir.path().join("unastar.cmd");
            fs::copy(path, &cmd).unwrap();
            super::super::validate_managed(&cmd, cancel)
        };
    }
    (runner, [binary, packs, jar])
}

/// Keep the archive URL tied to the simulated client pin.
pub(super) fn repin(cache: &mut UnastarProvision, tag: &str) {
    let sources = cache.sources.get_mut().unwrap();
    let encoded = tag.replace('+', "%2B");
    sources.release.tag = tag.into();
    for target in sources.release.targets.values_mut() {
        target.archive.url = format!("{}/download/{encoded}/{}", sources.releases, target.asset);
    }
}

/// Make a new check due without sleeping or reopening the fake server.
pub(super) fn publish(
    cache: &UnastarProvision,
    server: &FakeMojang,
    status: &'static str,
    body: Vec<u8>,
) {
    server.reply(&format!("/bin-linux{LATEST}"), status, body);
    *lock(&cache.next_check) = None;
}

/// Change a file in place at a time of its own, however coarse the filesystem's clock is.
pub(super) fn rewrite(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(std::time::SystemTime::now() - CHECK_INTERVAL)
        .unwrap();
}

/// Count requests independently for each source.
pub(super) fn hits(servers: &[FakeMojang; 3]) -> [usize; 3] {
    servers
        .each_ref()
        .map(|server| server.hits.load(Ordering::SeqCst))
}

/// The runner must set each path explicitly, independently of the test process's environment.
pub(super) fn env_path(command: &Command, name: &str) -> PathBuf {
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
    let platforms = [
        ("darwin", "arm64"),
        ("darwin", "amd64"),
        ("linux", "amd64"),
        ("linux", "arm64"),
        ("windows", "amd64"),
    ];
    assert_eq!(release.version().0, release.game_version);
    assert_eq!(release.targets.len(), platforms.len());
    for (os, arch) in platforms {
        let key = triple(Platform { os, arch }).unwrap();
        assert!(release.targets.contains_key(key), "missing {key}");
    }
    assert!(release.valid(RELEASES));
    let target = release.targets.values_mut().next().unwrap();
    target.archive.sha256.clear();
    assert!(!release.valid(RELEASES));
}

#[test]
fn opening_controls_consent_progress_and_cancellation_even_without_docker() {
    let dir = scratch();
    let (runner, servers) = fixture(dir.path());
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
    let mut build = capabilities();
    build["generators"] = serde_json::json!([BEDROCK, JAVA, FLAT]);
    #[cfg(unix)]
    crate::local_worlds::test_support::write_script(&local, &script(&build));
    #[cfg(windows)]
    fs::write(&local, script(&build)).unwrap();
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
    for generator in [Generator::Flat, Generator::Normal] {
        spec.world.generator = generator;
        let (command, _, _) = runner.configure(&spec, 1, &Cancel::never()).unwrap();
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
    rewrite(&jar, &damaged);
    assert!(matches!(
        runner.configure(&spec, 1, &Cancel::never()),
        Err(WorldError::Failed(message)) if message.contains("invalid Java cache")
    ));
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

#[cfg(unix)]
#[test]
fn a_java_capable_local_build_reopens_a_bedrock_world_offline_without_a_jar() {
    use crate::local_worlds::{
        store::UNASTAR_LEVEL_DIR,
        test_support::{write_created_level_dat, write_script},
    };

    let dir = scratch();
    let (mut runner, servers) = fixture(dir.path());
    runner.provision.downloads.accept_eula().unwrap();
    runner.provision.downloads.allow_host = Arc::new(|_| false);
    let local = dir.path().join("local");
    let mut build = capabilities();
    build["runtime_data"] = false.into();
    build["generators"] = serde_json::json!([BEDROCK, JAVA, FLAT]);
    write_script(&local, &script(&build));
    runner.binary_override = Some(local);
    let mut spec = spec(dir.path());
    spec.world.backend = Backend::Unastar;
    spec.world.generator = Generator::Normal;
    let open = |runner: &UnastarRunner| {
        let server = runner.start(&spec, &Cancel::never()).unwrap();
        server.stop(test_time::DEFAULT_TIMEOUT).unwrap();
    };
    runner.generator = Some(BEDROCK.into());
    open(&runner);
    write_created_level_dat(&spec.dir.join(UNASTAR_LEVEL_DIR));
    runner.generator = None;
    open(&runner);
    assert_eq!(hits(&servers), [0, 0, 0]);
    assert!(!runner.provision.root.join("worldgen-data").exists());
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
    let (dest, _) = cache.managed_binary(&Cancel::never()).unwrap().unwrap();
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
        ("unastar.exe", &mock_binary(true)),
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
    let (windows, _) = cache.managed_binary(&Cancel::never()).unwrap().unwrap();
    assert_eq!(fs::read(&windows).unwrap(), mock_binary(true));
    assert!(!windows.with_file_name("LICENSE").exists());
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
    spec.world.generator = Generator::Normal;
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
    assert!(managed.is_some());
    write_script(&binary, b"#!/bin/sh\nexit 1\n");
    let (repaired, _) = runner.binary(&Cancel::never()).unwrap();
    assert_eq!(repaired, binary);
    assert_eq!(fs::read(&repaired).unwrap(), mock_binary(true));
    assert_eq!(hits(&servers), [2, 1, 0]);
    fs::write(&binary, []).unwrap();
    let (command, _, _) = runner.configure(&spec, 1, &Cancel::never()).unwrap();
    assert_eq!(command.get_program(), binary.as_os_str());
    assert!(env_path(&command, "UNASTAR_BDS_DIR").is_dir());
    assert!(env_path(&command, "UNASTAR_JAVA_SERVER_JAR").is_file());
    assert_eq!(hits(&servers), [3, 2, 1]);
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
        let (command, _, _) = runner.configure(&spec, 1, &Cancel::never()).unwrap();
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
