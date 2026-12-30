use std::{fs, path::Path};

use bridge::{Backend, Transport, WorldState};
use launcher::local_worlds::{
    Effect, Event, Input, WorldsMenu,
    prompt::{PromptButton, PromptFor, PromptKind},
    world::{NewWorld, PrefsUpdate, UnavailableReason},
};

use super::*;
use crate::local_worlds::{
    Host, Manager, lock,
    manager::Parts,
    provision::{Provisioner, RuntimeInfo, RuntimeKind},
    store::{LEVEL_DIR, META_FILE, Store},
    test_support::{FakeRunner, scratch, spec},
};

/// Isolate both overrides without changing the environment of other tests.
fn runner(root: &Path) -> UnastarRunner {
    let layout = launcher::test_support::scratch_in(root);
    let mut runner = UnastarRunner {
        binary_override: None,
        generator: None,
        ..UnastarRunner::new(&layout)
    };
    // Keep the missing-release cases offline even after desktop releases ship.
    runner.provision.downloads.platform.os = "fixture";
    runner.provision.downloads.allow_host = Arc::new(|_| false);
    runner
}

#[test]
fn explicit_binary_must_exist_and_precedes_install_then_core_sibling() {
    let dir = scratch();
    let mut runner = runner(dir.path());
    let WorldError::Failed(message) = runner.binary(&Cancel::never()).unwrap_err() else {
        panic!("missing Unastar must explain where to install it");
    };
    assert!(message.contains(BIN_ENV));
    assert!(message.contains(&runner.installed.display().to_string()));
    let name = if cfg!(windows) {
        "unastar.exe"
    } else {
        "unastar"
    };
    let layout = launcher::test_support::scratch_in(dir.path());
    let sibling = layout.core_executable.with_file_name(name);
    let installed = layout.user_data_root.join("unastar").join(name);
    fs::create_dir_all(sibling.parent().unwrap()).unwrap();
    fs::write(&sibling, []).unwrap();
    assert_eq!(runner.binary(&Cancel::never()).unwrap().0, sibling);
    fs::create_dir_all(installed.parent().unwrap()).unwrap();
    fs::write(&installed, []).unwrap();
    runner.binary_override = Some(PathBuf::new());
    assert_eq!(runner.binary(&Cancel::never()).unwrap().0, installed);
    let explicit = dir.path().join("my build");
    runner.binary_override = Some(explicit.clone());
    let message = runner.binary(&Cancel::never()).unwrap_err().to_string();
    assert!(message.contains(BIN_ENV) && message.contains(&explicit.display().to_string()));
    fs::write(&explicit, []).unwrap();
    assert_eq!(runner.binary(&Cancel::never()).unwrap().0, explicit);
}

/// Report a build's capabilities and leave evidence of every probe beside the executable.
fn mock_capabilities(root: &Path, generators: &[&str]) -> PathBuf {
    let json = serde_json::json!({
        "game_version": protocol::GAME_VERSION,
        "protocol": protocol::PROTOCOL_VERSION,
        "generators": generators,
        "transports": ["raknet", BDS_TRANSPORT],
        "future": {"enabled": true},
    });
    #[cfg(unix)]
    {
        let path = root.join("server");
        crate::local_worlds::test_support::write_script(
            &path,
            format!(
                r#"#!/bin/sh
set -eu
echo probed > "${{0%/*}}/probed"
test "$1" = --capabilities
test -n "$UNASTAR_CONFIG"
test ! -e "$UNASTAR_CONFIG"
test ! -e server.properties
echo '{json}'
"#
            )
            .as_bytes(),
        );
        path
    }
    #[cfg(windows)]
    {
        let path = root.join("server.cmd");
        fs::write(
            &path,
            format!(
                r#"@echo off
echo probed > "%~dp0probed"
if not "%~1"=="--capabilities" exit /b 1
if not defined UNASTAR_CONFIG exit /b 1
if exist "%UNASTAR_CONFIG%" exit /b 1
if exist server.properties exit /b 1
echo {json}
"#
            )
            .replace('\n', "\r\n"),
        )
        .unwrap();
        path
    }
}

/// Read the effective generator from the same TOML the server receives.
fn configured_kind(runner: &UnastarRunner, generator: Generator) -> String {
    let mut spec = spec(&runner.runtime);
    spec.world.generator = generator;
    spec.world.backend = Backend::Unastar;
    runner.configure(&spec, 1, &Cancel::never()).unwrap();
    let config = fs::read_to_string(runner.runtime.join(CONFIG_FILE)).unwrap();
    let value: toml::Value = toml::from_str(&config).unwrap();
    assert_eq!(value["server"]["online_mode"].as_bool(), Some(false));
    value["world"]["generator"]["kind"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn infinite_prefers_java_on_local_builds_without_runtime_data() {
    for (generators, choice) in [
        (&[BEDROCK, JAVA][..], None),
        (&[JAVA][..], Some("")),
        (&[BEDROCK][..], Some(JAVA)),
    ] {
        let dir = scratch();
        let mut runner = runner(dir.path());
        runner.binary_override = Some(mock_capabilities(dir.path(), generators));
        runner.generator = choice.map(str::to_owned);
        assert_eq!(configured_kind(&runner, Generator::Normal), "java");
    }
}

#[test]
fn infinite_falls_back_to_bedrock_then_flat_when_a_local_binary_changes() {
    let dir = scratch();
    let mut runner = runner(dir.path());
    let binary = mock_capabilities(dir.path(), &["super_flat", "runtime_overworld", "bedrock"]);
    runner.binary_override = Some(binary.clone());
    assert_eq!(configured_kind(&runner, Generator::Normal), "bedrock");
    let probed = dir.path().join("probed");
    fs::remove_file(&probed).unwrap();
    runner.generator = Some(String::new());
    assert_eq!(configured_kind(&runner, Generator::Normal), "bedrock");
    assert!(!probed.exists(), "an unchanged binary was probed again");

    runner.generator = None;
    let len = binary.metadata().unwrap().len();
    let replaced = mock_capabilities(dir.path(), &["super_flat", "runtime_overworld"]);
    assert_eq!(replaced, binary);
    assert_ne!(replaced.metadata().unwrap().len(), len);
    assert_eq!(configured_kind(&runner, Generator::Normal), "super_flat");
    assert!(probed.exists());
}

#[test]
fn infinite_probes_legacy_servers_with_a_missing_config_even_after_a_launch() {
    let dir = scratch();
    let mut runner = runner(dir.path());
    runner.binary_override = Some(mock_server(dir.path()));
    assert_eq!(configured_kind(&runner, Generator::Flat), "super_flat");
    assert_eq!(configured_kind(&runner, Generator::Normal), "super_flat");
    assert!(dir.path().join("missing-config").is_file());
}

#[test]
fn only_the_generator_list_is_required_for_selection() {
    let build: Capabilities = serde_json::from_str(r#"{"generators":["bedrock"]}"#).unwrap();
    assert_eq!(build.generators, ["bedrock"]);
    assert!(!build.runtime_data);
    assert!(serde_json::from_str::<Capabilities>("{}").is_err());
}

#[cfg(unix)]
#[test]
fn infinite_rejects_failed_or_oversized_probes_even_after_valid_json() {
    use std::io::Write;

    let dir = scratch();
    let mut runner = runner(dir.path());
    let padding = format!("printf '%{MAX_CAPABILITIES_BYTES}s' ''");
    for tail in ["exit 1", "echo garbage", &padding] {
        let binary = mock_capabilities(dir.path(), &["bedrock"]);
        let mut script = fs::OpenOptions::new().append(true).open(&binary).unwrap();
        writeln!(script, "{tail}").unwrap();
        drop(script);
        runner.binary_override = Some(binary);
        assert_eq!(
            configured_kind(&runner, Generator::Normal),
            "super_flat",
            "{tail}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_stalled_probe_can_time_out_or_be_cancelled_before_launch() {
    let dir = scratch();
    let binary = dir.path().join("server");
    crate::local_worlds::test_support::write_script(
        &binary,
        br#"#!/bin/sh
echo '{"generators":["bedrock"]}'
echo started > "${0%/*}/started"
kill -STOP $$
"#,
    );
    let (handle, cancel) = crate::local_worlds::cancel_pair();
    let mut runner = runner(dir.path());
    runner.binary_override = Some(binary.clone());
    let mut spec = spec(dir.path());
    spec.world.generator = Generator::Normal;
    std::thread::scope(|scope| {
        let task = scope.spawn(|| runner.configure(&spec, 1, &cancel));
        test_time::eventually("probe started", || dir.path().join("started").is_file());
        drop(handle);
        assert!(matches!(task.join().unwrap(), Err(WorldError::Cancelled)));
    });
    assert!(!runner.runtime.join(CONFIG_FILE).exists());
    let timeout =
        probe_capabilities(&binary, dir.path(), &Cancel::never(), Duration::ZERO).unwrap_err();
    assert_eq!(
        timeout.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::TimedOut
    );
}

#[test]
fn an_already_cancelled_start_never_executes_the_binary() {
    let dir = scratch();
    let mut runner = runner(dir.path());
    runner.binary_override = Some(mock_capabilities(dir.path(), &["bedrock"]));
    let mut spec = spec(dir.path());
    spec.world.generator = Generator::Normal;
    let (handle, cancel) = crate::local_worlds::cancel_pair();
    drop(handle);
    assert!(matches!(
        runner.start(&spec, &cancel),
        Err(WorldError::Cancelled)
    ));
    assert!(!dir.path().join("probed").exists());
}

#[test]
fn flat_and_explicit_generators_take_precedence_over_the_data_probe_and_cannot_inject_config() {
    let dir = scratch();
    let mut runner = runner(dir.path());
    runner.binary_override = Some(mock_capabilities(dir.path(), &[FLAT, BEDROCK, JAVA]));
    let quoted = "bedrock\"\n[server]\nonline_mode = true\n#\\";
    for (generator, choice, expected) in [
        (Generator::Flat, None, "super_flat"),
        (Generator::Flat, Some("bedrock"), "super_flat"),
        (Generator::Flat, Some("java"), "super_flat"),
        (Generator::Normal, Some("bedrock"), "bedrock"),
        (Generator::Normal, Some(quoted), quoted),
    ] {
        runner.generator = choice.map(str::to_owned);
        assert_eq!(configured_kind(&runner, generator), expected);
    }
    assert!(dir.path().join("probed").exists());
}

#[test]
fn launch_files_agree_on_the_level_ports_options_and_current_operator() {
    let dir = scratch();
    let mut runner = runner(dir.path());
    runner.binary_override = Some(mock_server(dir.path()));
    let mut spec = spec(dir.path());
    let xuid = "2535400000000001";
    spec.host_xuid = Some(xuid.into());
    spec.view_distance = Some(24);
    spec.world.name = "test;save".into();
    assert_eq!(runner.host_grant(), HostGrant::AtLaunch);
    let (command, port, _) = runner.configure(&spec, 3, &Cancel::never()).unwrap();
    let cache = command
        .get_envs()
        .find(|(name, _)| *name == "UNASTAR_CACHE_DIR");
    assert_eq!(
        cache.and_then(|(_, path)| path).map(Path::new),
        Some(runner.provision.root.join("cache").as_path())
    );
    let read = |name| fs::read_to_string(runner.runtime.join(name)).unwrap();
    let value: toml::Value = toml::from_str(&read(CONFIG_FILE)).unwrap();
    let server = &value["server"];
    for (key, expected) in [
        ("transport", "nethernet"),
        ("compression_algorithm", "snappy"),
        ("bind_address", loopback(port).as_str()),
        ("bind_address_v6", ""),
        ("default_gamemode", "survival"),
        ("difficulty", "easy"),
        ("level_name", spec.world.id.as_str()),
    ] {
        assert_eq!(server[key].as_str(), Some(expected), "{key}");
    }
    for key in ["online_mode", "lan_visibility", "encryption_enabled"] {
        assert_eq!(server[key].as_bool(), Some(false), "{key}");
    }
    assert_eq!(server["allow_legacy_auth"].as_bool(), Some(true));
    assert_eq!(server["compression_level"].as_integer(), Some(0));
    assert_eq!(server["compression_threshold"].as_integer(), Some(0));
    assert_eq!(server["max_chunk_radius"].as_integer(), Some(24));
    assert_eq!(server["max_players"].as_integer(), Some(3));
    assert_eq!(server["allow_cheats"].as_bool(), Some(false));
    assert_eq!(server["tick_distance"].as_integer(), Some(4));
    assert_eq!(value["world"]["generation_threads"].as_integer(), Some(0));
    assert_eq!(
        value["players"]["data_dir"].as_str().unwrap(),
        format!("worlds/{}/playerdata", spec.world.id)
    );
    let properties = read(bds::PROPERTIES_FILE);
    assert!(!properties.contains(';'));
    for line in [
        "level-name=0123456789abcdef",
        "level-seed=-7",
        "gamemode=survival",
        "difficulty=easy",
        "view-distance=24",
        "online-mode=false",
        &format!("server-udp-ports={port}-{}", port + 2),
    ] {
        assert!(
            properties.lines().any(|property| property == line),
            "{line}"
        );
    }
    let permissions =
        || serde_json::from_str::<serde_json::Value>(&read(bds::PERMISSIONS_FILE)).unwrap();
    assert_eq!(
        permissions(),
        serde_json::json!([{"permission":"operator","xuid":xuid}])
    );
    spec.host_xuid = None;
    for (id, value) in [
        (O::ActivateCheats, 1),
        (O::SimulationDistance, 12),
        (O::GenerationThreads, 64),
    ] {
        spec.world.options.set(id, value);
    }
    runner.configure(&spec, 1, &Cancel::never()).unwrap();
    assert_eq!(permissions(), serde_json::json!([]));
    let value: toml::Value = toml::from_str(&read(CONFIG_FILE)).unwrap();
    assert_eq!(value["server"]["allow_cheats"].as_bool(), Some(true));
    assert_eq!(value["server"]["tick_distance"].as_integer(), Some(12));
    assert_eq!(value["world"]["generation_threads"].as_integer(), Some(64));
    #[cfg(unix)]
    for file in [CONFIG_FILE, bds::PROPERTIES_FILE, bds::PERMISSIONS_FILE] {
        use std::os::unix::fs::PermissionsExt;
        let mode = runner
            .runtime
            .join(file)
            .metadata()
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0);
    }
}

#[test]
fn saved_backend_alone_selects_the_runner_and_bds_gates() {
    let dir = scratch();
    let store = Arc::new(Store::open(dir.path().join("worlds")).unwrap());
    let mut parts = Parts::new(store.clone());
    let bds = Arc::new(FakeRunner::default());
    let unastar = Arc::new(FakeRunner {
        host_grant: Some(HostGrant::AtLaunch),
        ..Default::default()
    });
    let setup = Arc::new(Provisioner::new(dir.path().join("bds"), String::new()));
    setup.set_runtime(RuntimeInfo::none(
        "no Docker",
        Some(UnavailableReason::DockerMissing),
    ));
    parts.setup = Some(setup.clone());
    parts.runner = Some(bds.clone());
    parts.unastar = Some(unastar.clone());
    let manager = Manager::from_parts(parts);
    let new = NewWorld {
        name: "world".into(),
        ..Default::default()
    };
    assert!(matches!(
        manager.create(&new),
        Err(WorldError::BackendUnavailable)
    ));

    let bds_world = store.create(&new).unwrap();
    let bds_dir = store.dir(&bds_world.id).unwrap();
    fs::create_dir(bds_dir.join("unastar")).unwrap();
    let rust = manager
        .create(&NewWorld {
            backend: Some(Backend::Unastar),
            ..new
        })
        .unwrap();
    let metadata = store.dir(&rust.id).unwrap().join(META_FILE);
    let record: serde_json::Value = serde_json::from_slice(&fs::read(metadata).unwrap()).unwrap();
    assert_eq!(record["backend"], "unastar");
    assert_eq!(manager.get(&rust.id).unwrap().backend, Backend::Unastar);
    let xuid = "2535400000000001";
    manager.set_host(Host::Xuid(xuid.into()));
    assert!(matches!(
        manager.open(&rust.id, None),
        Err(WorldError::EulaRequired)
    ));
    assert!(lock(&unastar.started).is_empty());
    manager.accept_eula().unwrap();
    manager.open(&rust.id, None).unwrap();
    test_time::eventually("Unastar started", || {
        manager.status().state == WorldState::Running
    });
    assert_eq!(manager.status().backend, Some(Backend::Unastar));
    assert!(manager.status().setup.is_none());
    assert!(manager.status().backend_unavailable_reason.is_none());
    let report = manager.core_report();
    let info = report.world.unwrap();
    assert_eq!(info.backend, Backend::Unastar);
    assert!(info.multiplayer_disabled);
    assert_eq!(report.target.unwrap().transport, Transport::NetherNet);
    assert_eq!(lock(&unastar.hosts).as_slice(), &[Some(xuid.to_owned())]);
    assert!(lock(&bds.made).is_empty());
    manager.shutdown();
    assert_eq!(manager.get(&bds_world.id).unwrap().backend, Backend::Bds);
    assert!(matches!(
        manager.open(&bds_world.id, None),
        Err(WorldError::BackendUnavailable)
    ));
    // The Rust BDS prompt already recorded the same Minecraft EULA.
    setup.set_runtime(RuntimeInfo::native());
    assert!(manager.status().setup.unwrap().eula_accepted);
    manager.open(&bds_world.id, None).unwrap();
    test_time::eventually("BDS started", || {
        manager.status().state == WorldState::Running
    });
    assert_eq!(manager.status().backend, Some(Backend::Bds));
    assert_eq!(lock(&bds.started)[0].id, bds_world.id);
    manager.shutdown();

    manager.open(&rust.id, None).unwrap();
    test_time::eventually("Unastar reopened", || {
        manager.status().state == WorldState::Running
    });
    manager.shutdown();
    assert_eq!(lock(&bds.made).len(), 1);
    let starts = lock(&unastar.started);
    assert_eq!(starts.len(), 2);
    assert!(starts.iter().all(|world| world.id == rust.id));
}

#[test]
fn rust_bds_keeps_docker_detection_and_retry_available_for_bds() {
    let dir = scratch();
    let store = Arc::new(Store::open(dir.path().join("worlds")).unwrap());
    let setup = Arc::new(Provisioner::new(dir.path().join("bds"), String::new()));
    let (answer, probe) = crossbeam_channel::bounded(1);
    setup.set_detector(Arc::new(move || probe.recv().unwrap()));
    setup.detect_in_background(RuntimeInfo::checking());
    let mut parts = Parts::new(store);
    parts.setup = Some(setup.clone());
    parts.unastar = Some(Arc::new(FakeRunner::default()));
    let manager = Manager::from_parts(parts);
    let rust = manager
        .create(&NewWorld {
            name: "Rust world".into(),
            backend: Some(Backend::Unastar),
            ..Default::default()
        })
        .unwrap();
    let read_prefs = |redetect| {
        Event::Prefs(
            manager
                .prefs(PrefsUpdate {
                    redetect,
                    ..Default::default()
                })
                .unwrap(),
            manager.bds_status(),
        )
    };
    let mut menu = WorldsMenu::default();
    assert_eq!(menu.apply(read_prefs(false)), vec![Effect::PollPrefs]);
    manager.accept_eula().unwrap();
    manager.open(&rust.id, None).unwrap();
    test_time::eventually("Rust server started", || {
        manager.status().state == WorldState::Running
    });
    assert_eq!(menu.apply(read_prefs(false)), vec![Effect::PollPrefs]);

    let reason = UnavailableReason::DockerNotRunning;
    answer
        .send(RuntimeInfo::none("Docker stopped", Some(reason)))
        .unwrap();
    assert!(setup.await_runtime(test_time::DEFAULT_TIMEOUT));
    assert!(menu.apply(read_prefs(false)).is_empty());
    assert!(manager.status().setup.is_none());
    manager.leave();

    assert!(menu.update(Input::BeginCreate).is_empty());
    let redetect = vec![Effect::SetPrefs {
        dismiss_docker_prompt: false,
        redetect: true,
    }];
    assert_eq!(menu.update(Input::SubmitCreate), redetect);
    setup.set_detector(Arc::new(move || {
        RuntimeInfo::none("Docker stopped", Some(reason))
    }));
    assert!(menu.apply(read_prefs(true)).is_empty());
    let prompt = menu.prompt().expect("BDS offers Docker Retry");
    assert_eq!(prompt.kind, PromptKind::DockerNotRunning);
    assert_eq!(prompt.blocking, PromptFor::CreateBds);
    assert_eq!(menu.update(Input::Prompt(PromptButton::Retry)), redetect);
    setup.set_detector(Arc::new(|| RuntimeInfo {
        kind: RuntimeKind::Container,
        reason: "Docker started".into(),
        unavailable: None,
    }));
    let effects = menu.apply(read_prefs(true));
    let [Effect::Create(spec)] = effects.as_slice() else {
        panic!("Docker is available: {effects:?}");
    };
    assert_eq!(manager.create(spec).unwrap().backend, Backend::Bds);
}

#[test]
fn a_missing_unastar_binary_never_falls_back_to_bds() {
    let dir = scratch();
    let root = dir.path().join("worlds");
    let store = Store::open(root.clone()).unwrap();
    let world = store
        .create(&NewWorld {
            name: "Rust".into(),
            backend: Some(Backend::Unastar),
            ..Default::default()
        })
        .unwrap();
    let mut parts = Parts::new(Arc::new(Store::open(root).unwrap()));
    let bds = Arc::new(FakeRunner::default());
    let setup = Arc::new(Provisioner::new(dir.path().join("bds"), String::new()));
    setup.set_runtime(RuntimeInfo::native());
    parts.setup = Some(setup);
    parts.runner = Some(bds.clone());
    parts.unastar = Some(Arc::new(runner(dir.path())));
    let manager = Manager::from_parts(parts);
    manager.accept_eula().unwrap();
    manager.open(&world.id, None).unwrap();
    test_time::eventually("missing server failed", || {
        manager.status().state == WorldState::Failed
    });
    assert!(lock(&bds.started).is_empty());
    assert_eq!(manager.get(&world.id).unwrap().backend, Backend::Unastar);
    manager.shutdown();
}

/// Stand in for the server without relying on a shell installed outside Windows.
#[cfg(windows)]
fn mock_server(root: &Path) -> PathBuf {
    let path = root.join("server.cmd");
    fs::write(
        &path,
        r#"@echo off
if not defined UNASTAR_CONFIG exit /b 1
if not exist "%UNASTAR_CONFIG%" (
    for %%F in ("%UNASTAR_CONFIG%") do if exist "%%~dpF" exit /b 2
    echo missing > "%~dp0missing-config"
    exit /b 1
)
if not "%RUST_LOG%"=="info" exit /b 2
if not exist server.properties exit /b 3
if not exist "%UNASTAR_CACHE_DIR%\" exit /b 5
echo [INFO] Server ready, entering tick loop
set /p line=
if not "%line%"=="stop" exit /b 4
echo saved>stopped
exit /b 0
"#
        .replace('\n', "\r\n"),
    )
    .unwrap();
    path
}

/// Verify the working directory and process contract through real pipes.
#[cfg(unix)]
fn mock_server(root: &Path) -> PathBuf {
    let path = root.join("server");
    crate::local_worlds::test_support::write_script(
        &path,
        br#"#!/bin/sh
set -eu
test -n "$UNASTAR_CONFIG"
if ! test -f "$UNASTAR_CONFIG"; then
    test ! -d "${UNASTAR_CONFIG%/*}"
    echo missing > "${0%/*}/missing-config"
    exit 1
fi
test "$RUST_LOG" = info
test -f server.properties
test -d "$UNASTAR_CACHE_DIR"
echo '[INFO] Server ready, entering tick loop'
IFS= read -r line
test "$line" = stop
echo saved > stopped
"#,
    );
    path
}

#[cfg(unix)]
#[test]
fn a_local_build_rejecting_level_zero_reports_the_remedy_without_leaking_its_output() {
    for stream in ["stdout", "stderr"] {
        let dir = scratch();
        let mut runner = runner(dir.path());
        let binary = dir.path().join("old-server");
        let redirect = if stream == "stderr" { ">&2" } else { "" };
        crate::local_worlds::test_support::write_script(
            &binary,
            format!("#!/bin/sh\necho '/private/config: server.compression_level must be 1..=9' {redirect}\nexit 1\n").as_bytes(),
        );
        runner.binary_override = Some(binary);
        let Err(error) = runner.start(&spec(dir.path()), &Cancel::never()) else {
            panic!("the server rejected its configuration");
        };
        let message = error.status_text();
        assert!(message.contains("compression_level"), "{message}");
        assert!(message.contains(BIN_ENV) && message.contains("rebuild"));
        assert!(!message.contains("/private/config"));
    }
}

#[test]
fn standalone_server_links_only_its_own_save_and_stops_gracefully() {
    let dir = scratch();
    let mut runner = runner(dir.path());
    runner.binary_override = Some(mock_server(dir.path()));
    let runtime = runner.runtime.clone();
    let store = Arc::new(Store::open(dir.path().join("worlds")).unwrap());
    let mut parts = Parts::new(store.clone());
    parts.unastar = Some(Arc::new(runner));
    parts.setup = Some(Arc::new(Provisioner::new(
        dir.path().join("bds"),
        String::new(),
    )));
    let manager = Manager::from_parts(parts);
    manager.accept_eula().unwrap();
    let world = manager
        .create(&NewWorld {
            name: "world".into(),
            backend: Some(Backend::Unastar),
            ..Default::default()
        })
        .unwrap();
    let world_dir = store.dir(&world.id).unwrap();
    let bds_level = world_dir.join(LEVEL_DIR);
    fs::create_dir(&bds_level).unwrap();
    fs::write(bds_level.join("marker"), b"original").unwrap();
    manager.open(&world.id, None).unwrap();
    test_time::eventually("Unastar start finished", || {
        manager.status().state != WorldState::Starting
    });
    let link = runtime.join(WORLDS_DIR).join(&world.id);
    let linked = link.canonicalize();
    let report = manager.core_report();
    manager.shutdown();
    assert_eq!(report.state, WorldState::Running, "{:?}", report.error);
    assert_eq!(
        linked.unwrap(),
        world_dir.join("unastar").canonicalize().unwrap()
    );
    let value: toml::Value =
        toml::from_str(&fs::read_to_string(runtime.join(CONFIG_FILE)).unwrap()).unwrap();
    let target = report.target.unwrap();
    assert_eq!(
        value["server"]["bind_address"].as_str(),
        Some(target.address.as_str())
    );
    assert!(runtime.join("stopped").is_file());
    assert!(fs::symlink_metadata(&link).is_err());
    assert_eq!(fs::read(bds_level.join("marker")).unwrap(), b"original");
    assert!(matches!(
        manager.packs(&world.id),
        Err(WorldError::Rejected(_))
    ));
    let destination = dir.path().join("export.mcworld");
    assert!(matches!(
        manager.export(&world.id, &destination, &|| false),
        Err(WorldError::Rejected(_))
    ));
    assert!(!destination.exists());
}

/// Starts `spec` on a server that records its console, returning what it was sent before stopping.
#[cfg(unix)]
fn console_of_a_start(runner: &UnastarRunner, spec: &StartSpec, console: &Path) -> String {
    let instance = runner.start(spec, &Cancel::never()).expect("start");
    instance.stop(test_time::DEFAULT_TIMEOUT).expect("stop");
    let sent = fs::read_to_string(console).unwrap_or_default();
    let _ = fs::remove_file(console);
    sent
}

/// A new world has no level data to write its rules into, so its server is told them; later starts
/// write them into the level data instead.
#[cfg(unix)]
#[test]
fn chosen_rules_reach_new_and_saved_worlds() {
    let dir = scratch();
    let binary = dir.path().join("server");
    crate::local_worlds::test_support::write_script(
        &binary,
        b"#!/bin/sh\n[ \"$1\" = --capabilities ] && exit 1\necho 'Server ready, entering tick loop'\nwhile IFS= read -r line; do\n  [ \"$line\" = stop ] && exit 0\n  echo \"$line\" >> \"${0%/*}/console\"\ndone\n",
    );
    let console = dir.path().join("console");
    let mut runner = runner(dir.path());
    runner.binary_override = Some(binary);
    let mut spec = spec(&dir.path().join("world"));
    spec.world.backend = Backend::Unastar;
    for (id, value) in [
        (O::AlwaysDay, 1),
        (O::RandomTickSpeed, 3),
        (O::PlayerWaypoints, 0),
        (O::SimulationDistance, 6),
    ] {
        spec.world.options.set(id, value);
    }
    assert_eq!(
        console_of_a_start(&runner, &spec, &console),
        "alwaysday true\ngamerule dodaylightcycle false\ngamerule randomtickspeed 3\n"
    );

    let level = spec.dir.join(UNASTAR_LEVEL_DIR);
    crate::local_worlds::test_support::write_created_level_dat(&level);
    assert_eq!(console_of_a_start(&runner, &spec, &console), "");
    let saved = crate::local_worlds::level_dat::try_read_options(&level.join("level.dat")).unwrap();
    assert!(saved.enabled(O::AlwaysDay));
    assert_eq!(saved.get(O::RandomTickSpeed), 3);
    assert!(
        saved.enabled(O::PlayerWaypoints),
        "a rule the launcher does not offer here stays the server's own"
    );
}

/// A new world never opens without the rules it was created with.
#[cfg(unix)]
#[test]
fn a_new_world_whose_rules_cannot_be_sent_fails_to_start() {
    let dir = scratch();
    let binary = dir.path().join("server");
    crate::local_worlds::test_support::write_script(
        &binary,
        b"#!/bin/sh\n[ \"$1\" = --capabilities ] && exit 1\nexec 0<&-\necho 'Server ready, entering tick loop'\nkill -STOP $$\n",
    );
    let mut runner = runner(dir.path());
    runner.binary_override = Some(binary);
    let mut spec = spec(&dir.path().join("world"));
    spec.world.backend = Backend::Unastar;
    spec.world.options.set(O::KeepInventory, 1);
    let Err(WorldError::Failed(message)) = runner.start(&spec, &Cancel::never()) else {
        panic!("the server took no rules");
    };
    assert!(message.contains("gamerule keepinventory true"), "{message}");
    let link = runner.runtime.join(WORLDS_DIR).join(&spec.world.id);
    assert!(
        fs::symlink_metadata(link).is_err(),
        "the server was stopped"
    );
}

/// Opens a world on `backend` with cheats as given and no player in it yet.
fn open_with_cheats(
    backend: Backend,
    cheats: i32,
) -> (tempfile::TempDir, Manager, World, Arc<FakeRunner>) {
    let dir = scratch();
    let mut parts = Parts::new(Arc::new(Store::open(dir.path().join("worlds")).unwrap()));
    let runner = Arc::new(FakeRunner::default());
    let setup = Provisioner::new(dir.path().join("bds"), String::new());
    setup.set_runtime(RuntimeInfo::native());
    parts.setup = Some(Arc::new(setup));
    parts.runner = Some(runner.clone());
    parts.unastar = Some(runner.clone());
    let manager = Manager::from_parts(parts);
    manager.accept_eula().unwrap();
    let mut new = NewWorld {
        name: "world".into(),
        backend: Some(backend),
        ..Default::default()
    };
    new.options.set(O::ActivateCheats, cheats);
    let world = manager.create(&new).unwrap();
    manager.open(&world.id, None).unwrap();
    test_time::eventually("the server started", || {
        manager.status().state == WorldState::Running
    });
    (dir, manager, world, runner)
}

/// Rust BDS trusts no XUID while offline, so its host is made an operator by name once per join.
#[test]
fn a_joining_host_operates_a_rust_world_with_cheats() {
    for (backend, cheats, expected) in [
        (Backend::Unastar, 1, 2),
        (Backend::Unastar, 0, 0),
        (Backend::Bds, 1, 0),
    ] {
        let (_dir, manager, _, runner) = open_with_cheats(backend, cheats);
        // The name repeats while the host plays and empties when it leaves.
        for name in ["", "Local Player", "Local Player", "", "Local Player"] {
            manager.set_player_name(name);
        }
        let console = lock(&runner.last().console).clone();
        assert_eq!(console.len(), expected, "{backend:?}: {console:?}");
        assert!(console.iter().all(|line| line == "op \"Local Player\""));
        manager.shutdown();
    }
}

/// An upgrade is reported only while a Rust BDS world runs, and only once.
#[test]
fn only_a_running_rust_world_reports_its_servers_upgrade() {
    for (backend, expected) in [(Backend::Unastar, Some("updated")), (Backend::Bds, None)] {
        let (_dir, manager, _, runner) = open_with_cheats(backend, 0);
        *lock(&runner.update_notice) = Some("updated".into());
        assert_eq!(manager.take_update_notice().as_deref(), expected);
        assert_eq!(manager.take_update_notice(), None);
        *lock(&runner.update_notice) = Some("updated".into());
        manager.shutdown();
        assert_eq!(manager.take_update_notice(), None);
    }
}

/// A grant stays due until a running server takes it: after a failed write, and again for a world
/// that restarts under a host whose name never changed.
#[test]
fn an_operator_grant_is_retried_until_the_running_server_takes_it() {
    let (_dir, manager, world, runner) = open_with_cheats(Backend::Unastar, 1);
    let ops = || lock(&runner.last().console).len();
    let failing = |fails| {
        let server = runner.last();
        server.console_fails.store(fails, Ordering::SeqCst);
    };
    failing(true);
    manager.set_player_name("Local Player");
    failing(false);
    assert_eq!(ops(), 0);
    for _ in 0..2 {
        manager.set_player_name("Local Player");
        assert_eq!(ops(), 1);
    }

    manager.close();
    test_time::eventually("the server stopped", || {
        manager.status().state == WorldState::Idle
    });
    manager.set_player_name("Local Player");
    assert_eq!(ops(), 1, "a stopped server takes no grant");
    manager.open(&world.id, None).unwrap();
    test_time::eventually("the server restarted", || {
        manager.status().state == WorldState::Running
    });
    assert_eq!(ops(), 0);
    for _ in 0..2 {
        manager.set_player_name("Local Player");
        assert_eq!(*lock(&runner.last().console), ["op \"Local Player\""]);
    }
    manager.shutdown();
}

/// Turning cheats on in a running Rust BDS world lets its host use them at once.
#[test]
fn live_cheats_make_the_host_of_a_rust_world_an_operator() {
    use launcher::local_worlds::in_world::{Action, update};
    let (_dir, manager, world, runner) = open_with_cheats(Backend::Unastar, 0);
    manager.set_player_name("Local Player");
    let on = update(&world, Action::Option(O::ActivateCheats, 1)).unwrap();
    let applied = manager.apply(&world.id, &on).unwrap();
    assert!(!applied.missed);
    let keep = update(&applied.world, Action::Option(O::KeepInventory, 1)).unwrap();
    let applied = manager.apply(&world.id, &keep).unwrap();
    let off = update(&applied.world, Action::Option(O::ActivateCheats, 0)).unwrap();
    manager.apply(&world.id, &off).unwrap();
    assert_eq!(
        *lock(&runner.last().console),
        [
            "changesetting allow-cheats true",
            "op \"Local Player\"",
            "gamerule keepinventory true",
            "changesetting allow-cheats false",
        ]
    );
    manager.shutdown();
}
