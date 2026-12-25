//! Components that also handle session packets, through real admission and publication.

use super::*;

const BOTH: &str = include_str!("../../../../crates/mod-host/src/packet_mod/tests/both.wat");

/// Prepares the entry's current file for the live drawing session.
fn prepared(world: &World, entry: &Entry) -> Change {
    let mut snapshot = source_snapshot(entry.clone()).unwrap();
    snapshot.drawing = world.get_resource::<ModRuntime>().and_then(|runtime| {
        crate::modding::admission::DrawingContext::capture(runtime.hosts.host(0))
    });
    change(Box::new(build_candidate(snapshot).unwrap()))
}

/// The entry as the watcher decodes it from the saved list, which reads the component's file.
fn decoded(entry: &Entry) -> Entry {
    let list = entry.component.with_file_name(REGISTRATION_FILE);
    let saved = serde_json::json!({
        "version": VERSION, "request_id": "saved", "mods": [entry]
    });
    fs::write(&list, serde_json::to_vec(&saved).unwrap()).unwrap();
    let observed = source::Observer::default().observe(&list, std::time::Instant::now());
    observed.result.unwrap().unwrap().mods.remove(0)
}

/// Replaces the component's file as the watcher sees it: the frame checks the decoded list's
/// authority before the new callbacks are ready.
fn replace_file(world: &mut World, entry: &Entry, source: &str) -> Entry {
    fs::write(&entry.component, wat::parse_str(source).unwrap()).unwrap();
    let entry = decoded(entry);
    {
        let mut desired = world.resource::<Watcher>().desired.lock().unwrap();
        desired.generation += 1;
        desired.registration.as_mut().unwrap().mods = vec![entry.clone()];
    }
    install::sync_authority(world);
    let change = prepared(world, &entry);
    apply(world, vec![entry.clone()], vec![change]);
    entry
}

/// Runs every ordinary guest with its packet exchange and returns whether each is registered,
/// with its label.
fn linked_frames(world: &mut World) -> Vec<(bool, Option<String>)> {
    world.resource_scope(|world, mut runtime: Mut<ModRuntime>| {
        world
            .resource::<crate::modding::packets::PacketMods>()
            .link_guests(&mut runtime);
        (0..runtime.hosts.host_count())
            .map(|index| {
                let host = runtime.hosts.host_mut(index);
                host.frame(false).unwrap();
                let label = host.label().map(str::to_owned);
                (runtime.metadata[index].registration.is_some(), label)
            })
            .collect()
    })
}

/// Runs the only ordinary guest with its packet exchange and returns its label.
fn linked_frame(world: &mut World) -> Option<String> {
    linked_frames(world).remove(0).1
}

/// Starts the packet callbacks of one joined session.
fn joined_relay(world: &World) -> Arc<dyn protocol::PacketRelay> {
    let relay = world
        .resource::<crate::modding::packets::PacketMods>()
        .session_relay(false)
        .unwrap();
    let identity = protocol::session_wire::SessionIdentity {
        display_name: "Steve".into(),
        xuid: "1".into(),
        uuid: "u".into(),
    };
    relay.start(&identity, "{}", &[1]);
    relay
}

/// A saved, enabled entry for the combined fixture, allowed to handle packets.
fn combined_entry(root: &std::path::Path) -> Entry {
    let entry = Entry {
        component: root.join("both.wasm"),
        enabled: true,
        grants: mod_host::ModGrants {
            packets: true,
            ..Default::default()
        },
        ..Default::default()
    };
    fs::write(&entry.component, wat::parse_str(BOTH).unwrap()).unwrap();
    decoded(&entry)
}

/// Writes a component under `root` and returns its path.
fn component_file(root: &std::path::Path, name: &str, source: &str) -> std::path::PathBuf {
    let path = root.join(name);
    fs::write(&path, wat::parse_str(source).unwrap()).unwrap();
    path
}

/// Allows "Session packets" for a mod through Settings.
fn allow_packets(config: &std::path::Path, component: &std::path::Path) -> Result<(), String> {
    let packets = mod_host::ModGrants::CAPABILITIES
        .iter()
        .position(|capability| capability.name == "packets")
        .unwrap();
    selection::permission(config, component, packets, true, "allow".into())
}

/// Each saved mod's packet permission in list order, or nothing for a list that does not load.
fn saved_packet_permissions(config: &std::path::Path) -> Vec<bool> {
    selection::registered(config)
        .iter()
        .map(|registered| registered.entry.grants.packets)
        .collect()
}

/// A packet mod selected through the developer environment.
fn select_developer(world: &mut World, path: std::path::PathBuf) {
    world.init_resource::<crate::modding::packets::PacketMods>();
    world
        .resource_mut::<crate::modding::packets::PacketMods>()
        .select_environment(
            client_extensions::modding::packet_relay::PacketModSelection {
                path,
                grants: mod_host::ModGrants {
                    packets: true,
                    ..Default::default()
                },
            },
        );
}

/// Writes a packet mod that replaces the batch `[1]` with `[0]` going out.
fn packet_file(root: &std::path::Path) -> std::path::PathBuf {
    let path = root.join("fallback.wat");
    let source = include_str!("../../../../crates/mod-host/src/packet_mod/tests/guest.wat")
        .replace("$IMPORTS", "")
        .replace("$START", "");
    fs::write(&path, source).unwrap();
    path
}

/// A running session whose old ordinary callbacks have published state it has not read yet.
fn running_combined_mod(
    root: &std::path::Path,
) -> (
    World,
    Receiver<Retired>,
    Entry,
    Arc<dyn protocol::PacketRelay>,
) {
    let (mut world, _, retiring) = world();
    let entry = combined_entry(root);
    let first = prepared(&world, &entry);
    apply(&mut world, vec![entry.clone()], vec![first]);
    let relay = joined_relay(&world);
    linked_frame(&mut world);
    (world, retiring, entry, relay)
}

#[test]
fn a_replaced_file_handles_packets_from_the_next_join_only() {
    let root = tempfile::tempdir().unwrap();
    let (mut world, _retiring, entry, relay) = running_combined_mod(root.path());
    let next = BOTH.replace("settingsended", "replacedended");
    replace_file(&mut world, &entry, &next);
    assert_eq!(relay.inbound(b"a"), Some(b"settings".to_vec()));
    assert_eq!(
        linked_frame(&mut world),
        None,
        "the new callbacks do not read the old file's packet state"
    );
    assert_eq!(relay.inbound(b"b"), None, "nor publish into its session");

    let joined = joined_relay(&world);
    assert_eq!(joined.inbound(b"c"), Some(b"replaced".to_vec()));
    assert_eq!(linked_frame(&mut world).as_deref(), Some("c"));
}

#[test]
fn a_developer_fallback_waits_for_the_next_join_when_the_file_stops_handling_packets() {
    let root = tempfile::tempdir().unwrap();
    let (mut world, _retiring, entry, relay) = running_combined_mod(root.path());
    select_developer(&mut world, packet_file(root.path()));
    replace_file(&mut world, &entry, &fixture(false, "", "Hello"));
    assert_eq!(relay.inbound(b"a"), Some(b"settings".to_vec()));

    let joined = joined_relay(&world);
    assert_eq!(relay.inbound(b"b"), None);
    assert_eq!(joined.outbound(&[1]), Some(vec![0]));
}

#[test]
fn saved_packet_consent_outlives_a_file_that_cannot_use_it() {
    let root = tempfile::tempdir().unwrap();
    let (mut world, _retiring, entry, relay) = running_combined_mod(root.path());
    let ordinary = replace_file(&mut world, &entry, &fixture(false, "", "Hello"));
    assert!(ordinary.grants.packets && !ordinary.applicable_grants().packets);
    let active = world.resource::<Watcher>().active_grants();
    assert!(!active[0].packets, "joins keep the chunk cache");
    assert_eq!(relay.inbound(b"a"), Some(b"settings".to_vec()));

    let combined = replace_file(&mut world, &ordinary, BOTH);
    assert!(combined.applicable_grants().packets);
    let joined = joined_relay(&world);
    assert_eq!(relay.inbound(b"b"), None);
    linked_frame(&mut world);
    assert_eq!(joined.inbound(b"c"), Some(b"settings".to_vec()));
}

#[test]
fn allowing_another_packet_mod_ends_consent_that_a_replaced_file_left_unused() {
    for returns in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        let first = component_file(root.path(), "first.wasm", BOTH);
        let second = component_file(root.path(), "second.wasm", BOTH);
        for component in [&first, &second] {
            selection::select(&config, component, true, "enable".into()).unwrap();
        }
        allow_packets(&config, &first).unwrap();
        assert!(allow_packets(&config, &second).is_err());

        component_file(root.path(), "first.wasm", &fixture(false, "", "Hello"));
        assert_eq!(saved_packet_permissions(&config), [true, false]);
        allow_packets(&config, &second).unwrap();
        if returns {
            component_file(root.path(), "first.wasm", BOTH);
        } else {
            fs::remove_file(&first).unwrap();
        }
        assert_eq!(saved_packet_permissions(&config), [false, true]);

        let third = component_file(root.path(), "third.wasm", BOTH);
        selection::select(&config, &third, true, "enable".into()).unwrap();
        selection::reload(&config, &second, "reload".into()).unwrap();
        selection::disable(&config, &first, "disable".into()).unwrap();
        assert_eq!(saved_packet_permissions(&config), [false, true, false]);
    }
}

#[test]
fn enabling_a_mod_beside_a_packet_mod_ends_consent_its_file_cannot_use() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    let first = component_file(root.path(), "first.wasm", BOTH);
    let second = component_file(root.path(), "second.wasm", BOTH);
    selection::select(&config, &first, true, "enable".into()).unwrap();
    allow_packets(&config, &first).unwrap();
    selection::disable(&config, &first, "disable".into()).unwrap();
    selection::select(&config, &second, true, "enable".into()).unwrap();
    allow_packets(&config, &second).unwrap();
    assert_eq!(saved_packet_permissions(&config), [true, true]);
    assert!(selection::select(&config, &first, true, "enable".into()).is_err());

    component_file(root.path(), "first.wasm", &fixture(false, "", "Hello"));
    selection::select(&config, &first, true, "enable".into()).unwrap();
    component_file(root.path(), "first.wasm", BOTH);
    assert_eq!(saved_packet_permissions(&config), [false, true]);
}

#[test]
fn a_saved_list_with_two_packet_mods_loads_and_its_order_selects_one() {
    let root = tempfile::tempdir().unwrap();
    let (mut world, _messages, _retiring) = world();
    let config = root.path().join("config");
    let next = BOTH.replace("settingsended", "replacedended");
    let first = component_file(root.path(), "first.wasm", BOTH);
    let second = component_file(root.path(), "second.wasm", &next);
    let third = component_file(root.path(), "third.wasm", BOTH);
    let mods = [&first, &second].map(|component| {
        serde_json::json!({"component": component, "enabled": true, "grants": {"packets": true}})
    });
    let saved = serde_json::json!({"version": VERSION, "request_id": "saved", "mods": mods});
    fs::create_dir_all(&config).unwrap();
    let list = serde_json::to_vec(&saved).unwrap();
    fs::write(config.join(REGISTRATION_FILE), list).unwrap();
    let entries = || -> Vec<Entry> {
        let saved = selection::registered(&config).into_iter();
        saved.map(|registered| registered.entry).collect()
    };

    let changes = entries()
        .iter()
        .map(|entry| prepared(&world, entry))
        .collect();
    apply(&mut world, entries(), changes);
    let relay = joined_relay(&world);
    linked_frames(&mut world);
    assert_eq!(relay.inbound(b"a"), Some(b"settings".to_vec()));

    selection::move_entry(&config, &first, false, "down".into()).unwrap();
    apply(&mut world, entries(), Vec::new());
    let relay = joined_relay(&world);
    linked_frames(&mut world);
    assert_eq!(relay.inbound(b"b"), Some(b"replaced".to_vec()));

    fs::remove_file(&first).unwrap();
    selection::select(&config, &third, true, "enable".into()).unwrap();
    assert!(allow_packets(&config, &third).is_err());
    selection::disable(&config, &first, "disable".into()).unwrap();
    assert_eq!(saved_packet_permissions(&config), [true, true, false]);
}

#[test]
fn a_developer_fallback_returns_with_the_callbacks_last_accepted_for_it() {
    for replaced in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (mut world, _messages, _retiring) = world();
        let fallback = packet_file(root.path());
        select_developer(&mut world, fallback.clone());
        assert_eq!(joined_relay(&world).outbound(&[1]), Some(vec![0]));

        let entry = combined_entry(root.path());
        let first = prepared(&world, &entry);
        apply(&mut world, vec![entry], vec![first]);
        if replaced {
            let displaced = world
                .resource_mut::<crate::modding::packets::PacketMods>()
                .replace_environment(&fallback, None);
            assert!(displaced.is_some(), "the caller frees the old callbacks");
        }
        fs::write(&fallback, "edited since").unwrap();
        apply(&mut world, Vec::new(), Vec::new());
        let relay = world
            .resource::<crate::modding::packets::PacketMods>()
            .session_relay(false);
        assert_eq!(relay.is_none(), replaced);
        if !replaced {
            assert_eq!(joined_relay(&world).outbound(&[1]), Some(vec![0]));
        }
    }
}

#[test]
fn only_the_selected_owner_of_a_file_exchanges_state_with_its_packet_callbacks() {
    let root = tempfile::tempdir().unwrap();
    let (mut world, _messages, _retiring) = world();
    let entry = combined_entry(root.path());
    let load = || ModHost::load_with_grants(&entry.component, entry.grants.clone()).unwrap();
    let mut runtime = ModRuntime::new(load(), HostMetadata::environment(0));
    runtime.push_host(load(), HostMetadata::environment(1));
    world.insert_resource(runtime);
    select_developer(&mut world, entry.component.clone());
    let first = prepared(&world, &entry);
    apply(&mut world, vec![entry.clone()], vec![first]);
    let relay = joined_relay(&world);
    relay.inbound(b"a");
    let mut frames = linked_frames(&mut world);
    frames.sort();
    let label = Some("a".to_owned());
    assert_eq!(frames, [(false, None), (false, None), (true, label)]);

    apply(&mut world, Vec::new(), Vec::new());
    let relay = joined_relay(&world);
    relay.inbound(b"b");
    let label = Some("b".to_owned());
    assert_eq!(linked_frames(&mut world), [(false, label), (false, None)]);
}

#[test]
fn a_replaced_file_still_stops_at_once_when_its_authority_ends() {
    let both = BOTH.replace("settingsended", "replacedended");
    let ordinary = fixture(false, "", "Hello");
    let withdrawals: [fn(&mut Vec<Entry>); 4] = [
        |_| {},
        |mods| mods[0].enabled = false,
        |mods| mods[0].grants.packets = false,
        |mods| mods.clear(),
    ];
    for replacements in [vec![&both], vec![&ordinary], vec![&ordinary, &both]] {
        for (index, withdraw) in withdrawals.iter().enumerate() {
            let root = tempfile::tempdir().unwrap();
            let (mut world, _retiring, mut entry, relay) = running_combined_mod(root.path());
            for source in &replacements {
                entry = replace_file(&mut world, &entry, source);
            }
            {
                let mut desired = world.resource::<Watcher>().desired.lock().unwrap();
                desired.generation += 1;
                withdraw(&mut desired.registration.as_mut().unwrap().mods);
            }
            install::sync_authority(&mut world);
            let running = (index == 0).then(|| b"settings".to_vec());
            assert_eq!(relay.inbound(b"a"), running, "withdrawal {index}");
        }
    }
}

#[test]
fn a_component_with_both_kinds_of_callbacks_keeps_its_session_when_a_join_replaces_its_guest() {
    let root = tempfile::tempdir().unwrap();
    let (mut world, messages, _retiring) = world();
    let path = root.path().join("both.wasm");
    let bytes = wat::parse_str(BOTH).unwrap();
    fs::write(&path, bytes).unwrap();
    let mut entry = Entry {
        component: path.clone(),
        enabled: true,
        grants: mod_host::ModGrants {
            packets: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let first = prepared(&world, &entry);
    apply(&mut world, vec![entry.clone()], vec![first]);
    let Message::Acknowledge {
        installed,
        statuses,
        ..
    } = messages.try_recv().unwrap()
    else {
        panic!("admission was not acknowledged")
    };
    assert_eq!(statuses[0].state, "loaded");
    assert_eq!(installed.len(), 1);
    let relay = joined_relay(&world);
    assert_eq!(relay.inbound(b"a"), None);
    assert_eq!(linked_frame(&mut world).as_deref(), Some("a"));
    assert_eq!(relay.inbound(b"b"), Some(b"settings".to_vec()));

    world
        .resource_mut::<ModRuntime>()
        .hosts
        .host_mut(0)
        .bind_drawing_session(mod_api::drawing::DrawingSession {
            connection: 1,
            ..Default::default()
        });
    assert!(world.resource::<ModRuntime>().hosts.host(0).is_revoked());
    let joined = prepared(&world, &entry);
    apply(&mut world, vec![entry.clone()], vec![joined]);
    assert_eq!(
        linked_frame(&mut world).as_deref(),
        Some("b"),
        "the new guest reads the running session's state"
    );
    assert_eq!(relay.inbound(b"c"), Some(b"settings".to_vec()));

    entry.grants.packets = false;
    let revoked = prepared(&world, &entry);
    apply(&mut world, vec![entry.clone()], vec![revoked]);
    assert_eq!(relay.inbound(b"d"), None);
    assert!(world.resource::<ModRuntime>().hosts.host(0).is_active());
    assert!(
        world
            .resource::<crate::modding::packets::PacketMods>()
            .session_relay(false)
            .is_none()
    );
}

#[test]
fn the_packets_permission_is_offered_to_components_that_handle_packets() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    let component = root.path().join("both.wasm");
    let bytes = wat::parse_str(BOTH).unwrap();
    fs::write(&component, bytes).unwrap();
    selection::select(&config, &component, true, "enable".into()).unwrap();
    selection::grant_all(&config, &component, "grant".into()).unwrap();
    let entry = selection::registered(&config).pop().unwrap().entry;
    assert!(entry.grants.packets);
    let candidate = build_candidate(source_snapshot(entry).unwrap()).unwrap();
    assert!(candidate.packet_part.is_some());
    assert!(candidate.frame_host().unwrap().grants().packets);
}
