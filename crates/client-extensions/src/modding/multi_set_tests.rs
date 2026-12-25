use super::*;

#[test]
fn set_files_keep_order_and_per_mod_grants() {
    let directory = tempfile::tempdir().unwrap();
    let set = directory.path().join("mods.json");
    let write = |json: &str| std::fs::write(&set, json).unwrap();
    let camera = directory.path().join("camera.wasm");
    let effects = directory.path().join("effects.wasm");
    write(
        &serde_json::json!({"version":1,"mods":[
            {"component":camera,"grants":{"camera":true,"commands":["ability"]}},
            {"component":effects,"grants":{"environment":true}}
        ]})
        .to_string(),
    );
    let mods = read_set(&set).unwrap();
    assert_eq!(mods[0].0, ModSource::Component(camera));
    assert!(mods[0].1.camera && !mods[0].1.environment);
    assert_eq!(mods[0].1.commands, ["ability"]);
    assert!(mods[1].1.environment && !mods[1].1.camera);

    for invalid in [
        r#"{"version":2,"mods":[{"component":"/a.wasm"}]}"#,
        r#"{"version":1,"mods":[]}"#,
        r#"{"version":1,"mods":[{"component":"relative.wasm"}]}"#,
        r#"{"version":1,"mods":[{"component":"/a.wasm","grants":{"root":true}}]}"#,
    ] {
        write(invalid);
        assert!(read_set(&set).is_err(), "{invalid}");
    }
    let many = format!(
        r#"{{"version":1,"mods":[{}]}}"#,
        [r#"{"component":"/a.wasm"}"#; MAX_LOADED_MODS + 1].join(",")
    );
    write(&many);
    assert!(read_set(&set).is_err());
}

#[test]
fn set_files_with_a_retired_grant_keep_their_mods_and_other_grants() {
    let directory = tempfile::tempdir().unwrap();
    let set = directory.path().join("mods.json");
    let camera = directory.path().join("camera.wasm");
    let package = directory.path().join("package");
    let write = |package_grants: serde_json::Value| {
        let mods = serde_json::json!({"version":1,"mods":[
            {"component":camera,"grants":{"camera":true,"packet_delay":true}},
            {"package":package,"grants":package_grants},
        ]});
        std::fs::write(&set, mods.to_string()).unwrap();
    };
    write(serde_json::json!({"packet_delay":false,"commands":["ability"]}));
    let camera_only = ModGrants {
        camera: true,
        ..Default::default()
    };
    let commands_only = ModGrants {
        commands: vec!["ability".into()],
        ..Default::default()
    };
    assert_eq!(
        read_set(&set).unwrap(),
        [
            (ModSource::Component(camera.clone()), camera_only),
            (ModSource::Package(package.clone()), commands_only),
        ]
    );
    write(serde_json::json!({"packet_delay":true,"not_a_grant":true}));
    assert!(read_set(&set).unwrap_err().contains("not_a_grant"));
}

#[test]
fn set_entries_name_one_component_or_one_package() {
    let directory = tempfile::tempdir().unwrap();
    let set = directory.path().join("mods.json");
    let bei = directory.path().join("bei");
    let lock = directory.path().join("lock.wasm");
    std::fs::write(
        &set,
        serde_json::json!({"version":1,"mods":[
            {"package":bei,"grants":{"screen":true,"items":true}},
            {"component":lock}
        ]})
        .to_string(),
    )
    .unwrap();
    let mods = read_set(&set).unwrap();
    assert_eq!(mods[0].0, ModSource::Package(bei.clone()));
    assert!(mods[0].1.screen && mods[0].1.items && !mods[0].1.keys);
    assert_eq!(mods[1].0, ModSource::Component(lock.clone()));
    for invalid in [
        serde_json::json!({"version":1,"mods":[{"package":bei,"component":lock}]}),
        serde_json::json!({"version":1,"mods":[{"grants":{"screen":true}}]}),
    ] {
        std::fs::write(&set, invalid.to_string()).unwrap();
        assert!(read_set(&set).is_err(), "{invalid}");
    }
}

#[test]
fn a_set_loads_every_valid_component_in_order_and_skips_broken_ones() {
    let directory = tempfile::tempdir().unwrap();
    let broken = directory.path().join("broken.wat");
    std::fs::write(&broken, "(component").unwrap();
    let runtime = load_set(vec![
        (broken, ModGrants::default()),
        (
            component(directory.path(), "camera.wat"),
            ModGrants {
                camera: true,
                ..Default::default()
            },
        ),
        (
            component(directory.path(), "effects.wat"),
            ModGrants {
                environment: true,
                ..Default::default()
            },
        ),
    ]);
    assert_eq!(runtime.host_count(), 2);
    assert!(runtime.host(0).grants().camera);
    assert!(runtime.host(1).grants().environment);
    assert_eq!(runtime.panel_owner(), 0);
    assert!(runtime.reserved_keys().is_empty());
}

/// A set is bounded independently of its number of entries.
#[test]
fn oversized_set_is_rejected_without_reading_it_whole() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mods.json");
    std::fs::write(&path, vec![b' '; MAX_SET_BYTES + 1]).unwrap();
    let error = read_set(&path).unwrap_err();
    assert!(error.contains("byte limit"), "{error}");
}

/// Nonregular set sources fail admission without waiting for another process.
#[cfg(unix)]
#[test]
fn a_set_source_must_be_a_regular_file() {
    let directory = tempfile::tempdir().unwrap();
    let fifo = directory.path().join("mods.json");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    if !made.is_ok_and(|status| status.success()) {
        eprintln!("Missing fixture: mkfifo is unavailable");
        return;
    }
    let error = read_set(&fifo).unwrap_err();
    assert!(error.contains("regular file"), "{error}");
}

#[test]
fn sets_load_the_ordinary_callbacks_of_a_component_that_also_handles_packets() {
    let directory = tempfile::tempdir().unwrap();
    let write = |name: &str, source: &str| {
        let path = directory.path().join(name);
        std::fs::write(&path, wat::parse_str(source).unwrap()).unwrap();
        path
    };
    let both = write(
        "both.wasm",
        include_str!("../../../mod-host/src/packet_mod/tests/both.wat"),
    );
    let packets = write(
        "packets.wasm",
        &include_str!("../../../mod-host/src/packet_mod/tests/guest.wat")
            .replace("$IMPORTS", "")
            .replace("$START", ""),
    );
    let grants = ModGrants {
        packets: true,
        ..Default::default()
    };
    let entries: Vec<_> = [&both, &packets]
        .map(|path| (ModSource::Component(path.clone()), grants.clone()))
        .into();
    assert_eq!(packet_mod_entry(&entries).unwrap().path, both);
    let hosts = load_entries(entries);
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].source(), &mod_host::Source::Component(both));
}
