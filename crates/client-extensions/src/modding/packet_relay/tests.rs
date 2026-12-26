use super::*;

/// Writes the host's packet-mod test guest, without WASI, as a core module source.
fn guest(directory: &std::path::Path) -> PathBuf {
    let path = directory.join("packet.wat");
    let source = include_str!("../../../../mod-host/src/packet_mod/tests/guest.wat")
        .replace("$IMPORTS", "")
        .replace("$START", "");
    std::fs::write(&path, source).unwrap();
    path
}

fn selection(path: PathBuf) -> PacketModSelection {
    PacketModSelection {
        path,
        grants: ModGrants {
            packets: true,
            ..Default::default()
        },
    }
}

fn identity() -> protocol::session_wire::SessionIdentity {
    protocol::session_wire::SessionIdentity {
        display_name: "Steve".into(),
        xuid: "1".into(),
        uuid: "u".into(),
    }
}

#[test]
fn a_selected_packet_mod_relays_each_session() {
    let directory = tempfile::tempdir().unwrap();
    let loader = PacketModLoader::default();
    assert!(loader.session_relay().is_none(), "nothing is selected");
    drop(loader.select(Some(selection(guest(directory.path())))));
    for _ in 0..2 {
        let relay = loader
            .session_relay()
            .expect("a selected packet mod relays");
        let packs = relay.start(&identity(), "{}", &[1]);
        assert_eq!(packs.len(), 2);
        assert_eq!(packs[0].archive, b"Steve");
        assert_eq!(relay.inbound_startup(&[1]), Some(vec![1]));
        assert_eq!(relay.inbound(&[0]), None);
        assert_eq!(relay.inbound(&[1]), Some(vec![1]));
        assert_eq!(relay.outbound(&[1]), Some(vec![0]));
        assert_eq!(relay.outbound(&[2]), Some(Vec::new()));
        let output = relay.tick();
        assert_eq!(
            (output.to_client, output.to_server),
            (b"c".to_vec(), b"s".to_vec())
        );
        relay.stop();
        assert_eq!(relay.inbound(&[1]), None, "a stopped relay passes through");
    }
}

#[test]
fn a_failing_packet_mod_passes_everything_through() {
    let directory = tempfile::tempdir().unwrap();
    let loader = PacketModLoader::default();
    drop(loader.select(Some(selection(directory.path().join("missing.wasm")))));
    let relay = loader.session_relay().expect("the selection still relays");
    assert!(relay.start(&identity(), "{}", &[]).is_empty());
    assert_eq!(relay.inbound(&[1]), None);
    let output = relay.tick();
    assert!(output.to_client.is_empty() && output.to_server.is_empty());

    let path = guest(directory.path());
    drop(loader.select(Some(selection(path))));
    let relay = loader.session_relay().unwrap();
    relay.start(&identity(), "{}", &[]);
    assert_eq!(relay.inbound(&[3]), None, "a trap passes its batch through");
    assert_eq!(relay.inbound(&[1]), None, "and quarantines the instance");
    drop(loader.select(None));
    assert!(loader.session_relay().is_none());
}

#[test]
fn clearing_or_replacing_the_selection_revokes_existing_sessions() {
    let directory = tempfile::tempdir().unwrap();
    let path = guest(directory.path());
    let selected = selection(path.clone());
    let program = Arc::new(CompiledPacketMod::load(&path, &selected.grants).unwrap());
    let loader = PacketModLoader::default();
    drop(loader.select_prepared(selected.clone(), Arc::clone(&program)));
    let old = loader.session_relay().unwrap();
    old.start(&identity(), "{}", &[1]);
    assert_eq!(old.outbound(&[1]), Some(vec![0]));
    drop(loader.select_prepared(selected, program));
    assert_eq!(
        old.outbound(&[1]),
        None,
        "a replaced source cannot keep acting in its previous session"
    );
    let fresh = loader.session_relay().unwrap();
    fresh.start(&identity(), "{}", &[1]);
    assert_eq!(fresh.outbound(&[1]), Some(vec![0]));
    drop(loader.select(None));
    assert_eq!(fresh.outbound(&[1]), None);
    assert!(fresh.tick().to_client.is_empty());
    assert!(loader.session_relay().is_none());
}

#[test]
fn a_session_created_before_reselection_never_starts_the_replacement() {
    let directory = tempfile::tempdir().unwrap();
    let path = guest(directory.path());
    let selected = selection(path.clone());
    let program = Arc::new(CompiledPacketMod::load(&path, &selected.grants).unwrap());
    let loader = PacketModLoader::default();
    drop(loader.select_prepared(selected.clone(), Arc::clone(&program)));
    let stale = loader.session_relay().unwrap();
    drop(loader.select_prepared(selected, program));
    assert!(stale.start(&identity(), "{}", &[1]).is_empty());
    assert_eq!(stale.outbound(&[1]), None);
}

/// Selection must transfer its executable owner to the caller's disposal worker.
#[test]
fn selection_returns_the_old_executable_for_off_thread_retirement() {
    let directory = tempfile::tempdir().unwrap();
    let path = guest(directory.path());
    let selected = selection(path.clone());
    let program = Arc::new(CompiledPacketMod::load(&path, &selected.grants).unwrap());
    let weak = Arc::downgrade(&program);
    let loader = PacketModLoader::default();
    assert!(loader.select_prepared(selected.clone(), program).is_none());
    let retired = loader.select(None).expect("clearing transfers ownership");
    assert!(
        weak.upgrade().is_some(),
        "select must not destroy its executable"
    );
    let thread = std::thread::spawn(move || drop(retired));
    thread.join().unwrap();
    assert!(
        weak.upgrade().is_none(),
        "the disposal worker released the executable"
    );
    let first = Arc::new(CompiledPacketMod::load(&path, &selected.grants).unwrap());
    let replacement = Arc::new(CompiledPacketMod::load(&path, &selected.grants).unwrap());
    assert!(
        loader
            .select_prepared(selected.clone(), first.clone())
            .is_none()
    );
    let retired = loader.select_prepared(selected, replacement).unwrap();
    assert!(Arc::ptr_eq(&first, &retired));
}

#[test]
fn panel_mailboxes_belong_to_the_current_session_and_revoke_immediately() {
    let directory = tempfile::tempdir().unwrap();
    let mut selected = selection(guest(directory.path()));
    selected.grants.controls = true;
    let loader = PacketModLoader::default();
    loader.select_prepared(
        selected.clone(),
        Arc::new(CompiledPacketMod::load(&selected.path, &selected.grants).unwrap()),
    );
    let first = loader.session_relay().unwrap();
    first.start(&identity(), "{}", &[1]);
    let old = loader.panel().unwrap();
    let second = loader.session_relay().unwrap();
    assert!(loader.panel().is_none());
    second.start(&identity(), "{}", &[1]);
    let current = loader.panel().unwrap();
    assert!(!old.same_instance(&current));
    assert_ne!(old.identity(), current.identity());
    assert_eq!(current.identity(), current.clone().identity());
    first.stop();
    assert!(!old.enabled());
    assert!(loader.panel().unwrap().same_instance(&current));
    second.stop();
    assert!(!current.enabled());
    assert!(loader.panel().is_none());
}

#[test]
fn a_policy_stops_only_the_named_mods_sessions_and_keeps_its_selection() {
    let directory = tempfile::tempdir().unwrap();
    let selected = selection(guest(directory.path()));
    let program = CompiledPacketMod::load(&selected.path, &selected.grants)
        .unwrap()
        .with_signed_id(Some("example.relay".into()));
    let loader = PacketModLoader::default();
    loader.select_prepared(selected.clone(), Arc::new(program));
    let live = loader.session_relay().unwrap();
    live.start(&identity(), "{}", &[1]);
    assert!(!loader.revoke_sessions(|id| id == "example.other"));
    assert_eq!(live.outbound(&[1]), Some(vec![0]));

    assert!(loader.revoke_sessions(|id| id == "example.relay"));
    assert_eq!(live.outbound(&[1]), None, "packets pass through unchanged");
    assert!(live.tick().to_client.is_empty());
    assert!(loader.panel().is_none() && !loader.native_frame_available());
    assert_eq!(loader.selected_grants(), Some(selected.grants));

    let next = loader.session_relay().unwrap();
    next.start(&identity(), "{}", &[1]);
    assert_eq!(next.outbound(&[1]), Some(vec![0]));
    assert_eq!(live.outbound(&[1]), None);
}

#[test]
fn a_policy_discards_the_output_of_calls_accepted_before_it() {
    let directory = tempfile::tempdir().unwrap();
    let selected = selection(guest(directory.path()));
    let program = CompiledPacketMod::load(&selected.path, &selected.grants)
        .unwrap()
        .with_signed_id(Some("example.relay".into()));
    let loader = PacketModLoader::default();
    loader.select_prepared(selected, Arc::new(program));
    for (denied, replaced) in [("example.other", Some(vec![0])), ("example.relay", None)] {
        let (generation, authority) = {
            let state = loader.state();
            (state.generation, Arc::clone(&state.authority))
        };
        let (requests, receive) = mpsc::channel();
        let (started, _packs) = mpsc::sync_channel(1);
        let (reply, answer) = mpsc::sync_channel(1);
        let start = Request::Start {
            identity: SessionIdentity {
                display_name: "Steve".into(),
                xuid: "1".into(),
                uuid: "u".into(),
            },
            client_data: "{}".into(),
            startup: vec![1],
            reply: started,
        };
        let batch = Request::Batch {
            direction: Direction::FromClient,
            startup: false,
            body: vec![1],
            reply,
        };
        requests.send(start).unwrap();
        requests.send(batch).unwrap();
        drop(requests);
        loader.revoke_sessions(|id| id == denied);
        let frames = NativeFrames::new(Arc::clone(&authority));
        serve(
            &loader,
            receive,
            generation,
            &authority,
            &frames,
            &Mutex::new(None),
        );
        assert_eq!(answer.recv().unwrap(), replaced, "{denied}");
    }
}

#[test]
fn a_packet_mod_without_a_stable_id_cannot_be_named() {
    let directory = tempfile::tempdir().unwrap();
    let selected = selection(guest(directory.path()));
    let program = CompiledPacketMod::load(&selected.path, &selected.grants).unwrap();
    let loader = PacketModLoader::default();
    loader.select_prepared(selected, Arc::new(program));
    assert!(!loader.revoke_sessions(|_| true));
}

#[test]
fn callbacks_restored_after_a_session_without_them_run_in_the_next_one() {
    let directory = tempfile::tempdir().unwrap();
    let selected = selection(guest(directory.path()));
    let program = Arc::new(CompiledPacketMod::load(&selected.path, &selected.grants).unwrap());
    let next = || Some((selected.clone(), Arc::clone(&program)));
    let loader = PacketModLoader::default();
    loader.replace_prepared(next());
    let running = loader.session_relay().unwrap();
    running.start(&identity(), "{}", &[1]);
    assert_eq!(running.outbound(&[1]), Some(vec![0]));
    loader.replace_prepared(None);
    assert!(loader.session_relay().is_none());
    assert_eq!(running.outbound(&[1]), None);

    loader.replace_prepared(next());
    let restored = loader.session_relay().unwrap();
    restored.start(&identity(), "{}", &[1]);
    assert_eq!(restored.outbound(&[1]), Some(vec![0]));
}

#[test]
fn a_replacement_waits_for_the_next_session_and_a_policy_names_the_running_program() {
    let directory = tempfile::tempdir().unwrap();
    let selected = selection(guest(directory.path()));
    let program = |id: &str| {
        let program = CompiledPacketMod::load(&selected.path, &selected.grants).unwrap();
        Arc::new(program.with_signed_id(Some(id.into())))
    };
    let next = |id| Some((selected.clone(), program(id)));
    let loader = PacketModLoader::default();
    loader.select_prepared(selected.clone(), program("example.old"));
    let live = loader.session_relay().unwrap();
    live.start(&identity(), "{}", &[1]);
    loader.replace_prepared(next("example.new"));
    assert_eq!(live.outbound(&[1]), Some(vec![0]));
    assert!(!loader.revoke_sessions(|id| id == "example.new"));
    assert_eq!(live.outbound(&[1]), Some(vec![0]));
    assert!(loader.revoke_sessions(|id| id == "example.old"));
    assert_eq!(live.outbound(&[1]), None);

    loader.select_prepared(selected.clone(), program("example.old"));
    let ended = loader.session_relay().unwrap();
    ended.start(&identity(), "{}", &[1]);
    loader.replace(selected.clone());
    assert_eq!(ended.outbound(&[1]), Some(vec![0]));
    let recompiled = loader.session_relay().unwrap();
    assert_eq!(ended.outbound(&[1]), None, "the next session ends this one");
    recompiled.start(&identity(), "{}", &[1]);
    assert_eq!(recompiled.outbound(&[1]), Some(vec![0]));

    loader.select_prepared(selected.clone(), program("example.new"));
    let joined = loader.session_relay().unwrap();
    joined.start(&identity(), "{}", &[1]);
    assert!(!loader.revoke_sessions(|id| id == "example.old"));
    assert_eq!(joined.outbound(&[1]), Some(vec![0]));
    loader.replace_prepared(None);
    assert_eq!(joined.outbound(&[1]), Some(vec![0]));
    assert!(loader.session_relay().is_none());

    loader.select_prepared(selected.clone(), program("example.old"));
    let joining = loader.session_relay().unwrap();
    loader.replace_prepared(next("example.new"));
    joining.start(&identity(), "{}", &[1]);
    assert_eq!(joining.outbound(&[1]), Some(vec![0]));
    assert!(loader.revoke_sessions(|id| id == "example.new"));
    assert_eq!(joining.outbound(&[1]), None);
}
