use super::*;

/// WASI preview 1 imports the WASI fixture calls, and the checks `start` makes before returning.
const WASI_IMPORTS: &str = r#"
  (import "wasi_snapshot_preview1" "fd_prestat_get" (func $prestat (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "environ_sizes_get" (func $env (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "args_sizes_get" (func $args (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "sock_accept" (func $accept (param i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "clock_time_get" (func $clock (param i32 i64 i32) (result i32)))
  (import "wasi_snapshot_preview1" "random_get" (func $random (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
"#;
/// Refuses `start` unless descriptor 3 is no preopened directory (EBADF), the environment and
/// arguments are empty, and clocks, randomness and stdout work.
const WASI_CHECKS: &str = r#"
    (if (i32.ne (call $prestat (i32.const 3) (i32.const 64)) (i32.const 8)) (then (return (call $fail))))
    (if (call $env (i32.const 64) (i32.const 68)) (then (return (call $fail))))
    (if (i32.load (i32.const 64)) (then (return (call $fail))))
    (if (call $args (i32.const 64) (i32.const 68)) (then (return (call $fail))))
    (if (i32.load (i32.const 64)) (then (return (call $fail))))
    (if (call $clock (i32.const 1) (i64.const 1) (i32.const 64)) (then (return (call $fail))))
    (if (call $random (i32.const 64) (i32.const 8)) (then (return (call $fail))))
    (i32.store (i32.const 80) (i32.const 1048))
    (i32.store (i32.const 84) (i32.const 6))
    (if (call $write (i32.const 1) (i32.const 80) (i32.const 1) (i32.const 88)) (then (return (call $fail))))
"#;
/// Refuses `start` if accepting a connection on descriptor 3 succeeds.
const SOCKET_CHECK: &str = r#"
    (if (i32.eqz (call $accept (i32.const 3) (i32.const 0) (i32.const 64))) (then (return (call $fail))))
"#;

/// The fixture as a core module, with or without WASI imports and their checks.
fn core_module(wasi: bool, checks: &str) -> Vec<u8> {
    let imports = if wasi { WASI_IMPORTS } else { "" };
    let source = include_str!("tests/guest.wat")
        .replace("$IMPORTS", imports)
        .replace("$START", checks);
    wat::parse_str(source).unwrap()
}

/// Both accepted forms of the same guest: the core module and its packed component.
fn programs(wasi: bool) -> [(&'static str, Vec<u8>); 2] {
    let core = core_module(wasi, if wasi { WASI_CHECKS } else { "" });
    let component = packet_mod_component(&core).unwrap();
    [("core", core), ("component", component)]
}

fn grants(wasi: bool) -> ModGrants {
    ModGrants {
        packets: true,
        wasi,
        ..Default::default()
    }
}

fn identity() -> SessionIdentity {
    SessionIdentity {
        display_name: "Steve".into(),
        xuid: "2535".into(),
        uuid: "uuid".into(),
    }
}

fn instance(bytes: &[u8], wasi: bool) -> PacketMod {
    CompiledPacketMod::compile(bytes, &grants(wasi))
        .unwrap()
        .instantiate()
        .unwrap()
}

#[test]
fn start_receives_the_session_and_returns_packs() {
    for (form, bytes) in programs(false) {
        let mut guest = instance(&bytes, false);
        let packs = guest.start(&identity(), "{\"a\":1}", &[1, 2]).unwrap();
        assert_eq!(
            packs,
            [
                SessionPack {
                    archive: b"Steve".to_vec(),
                    above_server: true,
                },
                SessionPack {
                    archive: b"{\"a\":1}".to_vec(),
                    above_server: false,
                },
            ],
            "{form}"
        );
    }
}

#[test]
fn batches_pass_through_get_replaced_or_dropped() {
    for (form, bytes) in programs(false) {
        let mut guest = instance(&bytes, false);
        assert_eq!(
            guest.on_batch(Direction::FromClient, &[0, 9]).unwrap(),
            None,
            "{form}"
        );
        assert_eq!(
            guest.on_batch(Direction::FromClient, &[1]).unwrap(),
            Some(vec![0]),
            "{form}"
        );
        assert_eq!(
            guest.on_batch(Direction::FromServer, &[1]).unwrap(),
            Some(vec![1]),
            "{form}"
        );
        assert_eq!(
            guest.on_batch(Direction::FromServer, &[2]).unwrap(),
            Some(Vec::new()),
            "{form}"
        );
        assert_eq!(
            guest.tick().unwrap(),
            Outbound {
                to_client: b"c".to_vec(),
                to_server: b"s".to_vec(),
            },
            "{form}"
        );
        assert!(guest.is_active(), "{form}");
    }
}

#[test]
fn startup_uses_the_join_budget_and_play_retains_its_strict_budget() {
    for (form, bytes) in programs(false) {
        let mut guest = instance(&bytes, false);
        guest.call_deadline = Duration::ZERO;
        assert_eq!(
            guest.on_startup_batch(&[1]).unwrap(),
            Some(vec![1]),
            "{form}"
        );
        assert!(guest.is_active(), "{form}: startup should remain admitted");
        assert!(
            guest.on_batch(Direction::FromServer, &[1]).is_err(),
            "{form}"
        );
        assert!(
            !guest.is_active(),
            "{form}: play still enforces its deadline"
        );
    }
}

#[test]
fn failures_quarantine_into_passthrough() {
    for (form, bytes) in programs(false) {
        // Trap, guest refusal, memory past the limit, and a returned list out of bounds.
        for op in [3, 5, 6, 7] {
            let mut guest = instance(&bytes, false);
            assert!(
                guest.on_batch(Direction::FromServer, &[op]).is_err(),
                "{form} {op}"
            );
            assert!(!guest.is_active(), "{form} {op}");
            assert_eq!(
                guest.on_batch(Direction::FromServer, &[1]).unwrap(),
                None,
                "{form} {op}"
            );
            assert_eq!(guest.tick().unwrap().to_client, Vec::<u8>::new());
            assert!(guest.start(&identity(), "", &[]).unwrap().is_empty());
        }
    }
}

#[test]
fn a_missed_deadline_quarantines_the_instance() {
    for (form, bytes) in programs(false) {
        let mut guest = instance(&bytes, false);
        guest.call_deadline = Duration::from_millis(20);
        let error = guest.on_batch(Direction::FromClient, &[4]).unwrap_err();
        assert_eq!(
            error.root_cause().downcast_ref::<wasmtime::Trap>(),
            Some(&wasmtime::Trap::Interrupt),
            "{form}: {error:#}"
        );
        assert_eq!(guest.on_batch(Direction::FromClient, &[1]).unwrap(), None);
    }
}

#[test]
fn stop_ends_relaying() {
    for (form, bytes) in programs(false) {
        let mut guest = instance(&bytes, false);
        guest.stop();
        assert!(!guest.is_active(), "{form}");
        assert_eq!(guest.on_batch(Direction::FromClient, &[1]).unwrap(), None);
    }
}

#[test]
fn admission_needs_the_packets_grant_and_bounds_size() {
    let bytes = core_module(false, "");
    let denied = CompiledPacketMod::compile(&bytes, &ModGrants::default());
    assert!(format!("{:#}", denied.err().unwrap()).contains("packets grant"));
    let oversized = vec![0; MAX_PACKET_MOD_BYTES + 1];
    let error = CompiledPacketMod::compile(&oversized, &grants(true)).err();
    assert!(format!("{:#}", error.unwrap()).contains("exceeds"));
}

#[test]
fn wasi_stays_unlinked_without_its_grant() {
    for (form, bytes) in programs(true) {
        let error = CompiledPacketMod::compile(&bytes, &grants(false))
            .err()
            .expect("WASI must be unlinked");
        assert!(format!("{error:#}").contains("wasi"), "{form}: {error:#}");
    }
}

#[test]
fn granted_wasi_has_no_files_environment_or_sockets() {
    for (form, bytes) in programs(true) {
        let mut guest = instance(&bytes, true);
        let packs = guest.start(&identity(), "{}", &[]);
        assert_eq!(packs.unwrap().len(), 2, "{form}");
    }
}

#[test]
fn source_admission_accepts_packet_components_with_wasi() {
    for (form, bytes) in programs(true) {
        crate::validate_source(&bytes).unwrap_or_else(|error| panic!("{form}: {error:#}"));
    }
    assert!(crate::validate_source(b"(component)").is_err());
}

#[test]
fn wasi_clock_waits_quarantine_at_the_callback_deadline() {
    let source = include_str!("tests/guest.wat")
        .replace(
            "$IMPORTS",
            r#"(import "wasi_snapshot_preview1" "poll_oneoff"
            (func $poll (param i32 i32 i32 i32) (result i32)))"#,
        )
        .replace("$START", "")
        .replace(
            "(local $op i32)",
            r#"(local $op i32)
            (i32.store8 (i32.const 2056) (i32.const 0))
            (i32.store (i32.const 2064) (i32.const 1))
            (i64.store (i32.const 2072) (i64.const 1000000000))
            (drop (call $poll (i32.const 2048) (i32.const 2112) (i32.const 1) (i32.const 2176)))"#,
        );
    let core = wat::parse_str(source).unwrap();
    for bytes in [&core, &packet_mod_component(&core).unwrap()] {
        let mut guest = instance(bytes, true);
        guest.call_deadline = Duration::from_millis(20);
        assert!(guest.on_batch(Direction::FromClient, &[0]).is_err());
        assert!(!guest.is_active());
        assert_eq!(guest.on_batch(Direction::FromClient, &[1]).unwrap(), None);
    }
}

#[test]
fn granted_wasi_refuses_sockets() {
    let core = core_module(true, SOCKET_CHECK);
    let mut guest = instance(&core, true);
    assert_eq!(guest.start(&identity(), "{}", &[]).unwrap().len(), 2);
    // The preview 1 adapter has no sockets at all: calling one traps.
    let component = packet_mod_component(&core).unwrap();
    let mut guest = instance(&component, true);
    assert!(guest.start(&identity(), "{}", &[]).is_err());
    assert!(!guest.is_active());
}

/// Frame work waits on the global pool, so neither form may compile there.
#[test]
fn both_forms_compile_while_the_global_pool_is_busy() {
    // No other test compiles this module, so the program cache cannot answer for it.
    let core = core_module(false, "(nop)");
    let component = packet_mod_component(&core).unwrap();
    let _busy = execution::tests::BusyGlobalPool::new();
    for (form, bytes) in [("core", core), ("component", component)] {
        let compile = std::thread::spawn(move || {
            CompiledPacketMod::compile(&bytes, &grants(false)).map(drop)
        });
        test_time::eventually(&format!("the {form} compile to finish"), || {
            compile.is_finished()
        });
        compile.join().unwrap().unwrap();
    }
}

#[test]
fn untrusted_cache_artifacts_cannot_replace_the_selected_source() {
    use std::hash::{DefaultHasher, Hash, Hasher};

    use sha2::{Digest, Sha256};

    let replacement = wat::parse_str(
        include_str!("tests/guest.wat")
            .replace("$IMPORTS", "")
            .replace("$START", "")
            .replace("\"c\"", "\"x\""),
    )
    .unwrap();
    for (form, source) in programs(false) {
        let (engine, _ticker, workers) = execution::trusted_engine().unwrap();
        let artifact = workers.compile(
            &engine,
            &replacement,
            move |engine, replacement| match form {
                "core" => wasmtime::Module::new(engine, replacement)
                    .unwrap()
                    .serialize()
                    .unwrap(),
                "component" => wasmtime::component::Component::new(
                    engine,
                    packet_mod_component(replacement).unwrap(),
                )
                .unwrap()
                .serialize()
                .unwrap(),
                _ => unreachable!(),
            },
        );
        // Seed the legacy source-adjacent filename with different, compatible native code.
        let mut settings = DefaultHasher::new();
        engine.precompile_compatibility_hash().hash(&mut settings);
        let mut digest = Sha256::new();
        digest.update(&source);
        digest.update(settings.finish().to_le_bytes());
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mod.wasm");
        std::fs::write(&path, &source).unwrap();
        let cache = directory.path().join(".packet-cache");
        std::fs::create_dir(&cache).unwrap();
        let cached = cache.join(format!("packet-mod-{:x}.cwasm", digest.finalize()));
        std::fs::write(&cached, &artifact).unwrap();
        for linked in [false, true] {
            if linked {
                #[cfg(unix)]
                {
                    let target = directory.path().join("replacement.cwasm");
                    std::fs::write(&target, &artifact).unwrap();
                    std::fs::remove_file(&cached).unwrap();
                    std::os::unix::fs::symlink(target, &cached).unwrap();
                }
                #[cfg(not(unix))]
                continue;
            }
            let compiled = CompiledPacketMod::load(&path, &grants(false)).unwrap();
            let mut guest = compiled.instantiate().unwrap();
            assert_eq!(
                guest.tick().unwrap().to_client,
                b"c",
                "{form}, linked={linked}"
            );
        }
    }
}

/// A packet component past the frame component ceiling still runs here, so its ID must too.
#[test]
fn a_packet_component_larger_than_a_frame_component_keeps_its_declared_id() {
    use wasm_encoder::{ComponentSection, CustomSection};
    let mut bytes = packet_mod_component(&core_module(false, "")).unwrap();
    for (name, data) in [
        ("padding", vec![0; crate::MAX_COMPONENT_SOURCE_BYTES]),
        (mod_api::MOD_ID_SECTION, b"example.relay".to_vec()),
    ] {
        CustomSection {
            name: name.into(),
            data: data.into(),
        }
        .append_to_component(&mut bytes);
    }
    let compiled = CompiledPacketMod::compile(&bytes, &grants(false)).unwrap();
    assert_eq!(compiled.id(), Some("example.relay"));
}

/// One component with ordinary and packet callbacks, loaded as the app loads it.
fn both(grants: ModGrants) -> (tempfile::TempDir, Vec<u8>, crate::ModHost) {
    let bytes = wat::parse_str(include_str!("tests/both.wat")).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let host = crate::ModHost::load_snapshot_with_grants(
        &directory.path().join("both.wasm"),
        &bytes,
        grants,
    )
    .unwrap();
    (directory, bytes, host)
}

#[test]
fn a_component_with_both_kinds_of_callbacks_shares_state_between_its_instances() {
    let (_directory, bytes, mut host) = both(grants(false));
    assert!(crate::handles_packets(&bytes));
    assert!(!crate::is_packet_source(&bytes) && !crate::is_frame_source(&bytes));
    crate::validate_source(&bytes).unwrap();
    let program = CompiledPacketMod::compile(&bytes, &grants(false)).unwrap();
    host.set_packet_link(Some(Arc::clone(program.link())));
    let mut packets = program.instantiate().unwrap();
    assert!(packets.start(&identity(), "{}", &[]).unwrap().is_empty());
    assert_eq!(packets.on_batch(Direction::FromServer, b"a").unwrap(), None);
    host.frame(false).unwrap();
    assert_eq!(host.label(), Some("a"));
    assert_eq!(
        packets.on_batch(Direction::FromServer, b"b").unwrap(),
        Some(b"settings".to_vec())
    );
    assert_eq!(packets.on_batch(Direction::FromClient, b"c").unwrap(), None);
    host.frame(false).unwrap();
    assert_eq!(host.label(), Some("c"));
    packets.on_batch(Direction::FromServer, b"?").unwrap();
    assert!(packets.is_active(), "its clock advances");
    packets.stop();
    host.frame(false).unwrap();
    assert_eq!(host.label(), Some("ended"));

    let mut next = program.instantiate().unwrap();
    assert_eq!(
        next.on_batch(Direction::FromServer, b"d").unwrap(),
        Some(b"settings".to_vec()),
        "the next session reads the ordinary instance's latest state"
    );
}

#[test]
fn ordinary_imports_end_only_the_packet_instance() {
    let (_directory, bytes, mut host) = both(grants(false));
    let program = CompiledPacketMod::compile(&bytes, &grants(false)).unwrap();
    host.set_packet_link(Some(Arc::clone(program.link())));
    let mut packets = program.instantiate().unwrap();
    packets.on_batch(Direction::FromServer, b"a").unwrap();
    host.frame(false).unwrap();
    assert!(packets.on_batch(Direction::FromServer, b"!").is_err());
    assert!(!packets.is_active());
    host.frame(false).unwrap();
    assert!(host.is_active());
    assert_eq!(host.label(), Some("ended"));
}

#[test]
fn ordinary_callbacks_run_without_the_packets_grant_and_exchange_nothing() {
    let (_directory, bytes, mut host) = both(ModGrants::default());
    assert!(CompiledPacketMod::compile(&bytes, &ModGrants::default()).is_err());
    let program = CompiledPacketMod::compile(&bytes, &grants(false)).unwrap();
    host.set_packet_link(Some(Arc::clone(program.link())));
    let mut packets = program.instantiate().unwrap();
    packets.on_batch(Direction::FromServer, b"a").unwrap();
    host.frame(false).unwrap();
    assert!(host.is_active());
    assert_eq!(host.label(), None);
    assert_eq!(packets.on_batch(Direction::FromServer, b"b").unwrap(), None);
}

#[test]
fn a_replaced_ordinary_guest_rejoins_a_running_packet_instance() {
    let (directory, bytes, mut host) = both(grants(false));
    let program = CompiledPacketMod::compile(&bytes, &grants(false)).unwrap();
    host.set_packet_link(Some(Arc::clone(program.link())));
    let mut packets = program.instantiate().unwrap();
    packets.on_batch(Direction::FromServer, b"a").unwrap();
    host.frame(false).unwrap();
    let mut replacement = crate::ModHost::load_snapshot_with_grants(
        &directory.path().join("both.wasm"),
        &bytes,
        grants(false),
    )
    .unwrap();
    replacement.set_packet_link(Some(Arc::clone(program.link())));
    replacement.frame(false).unwrap();
    assert_eq!(replacement.label(), Some("a"));
    assert!(packets.is_active());
}
