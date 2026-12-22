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

/// Runs one ordinary callback with its packet exchange and returns the guest's label.
fn linked_frame(world: &mut World) -> Option<String> {
    world.resource_scope(|world, mut runtime: Mut<ModRuntime>| {
        world
            .resource::<crate::modding::packets::PacketMods>()
            .link_guests(&mut runtime.hosts);
        let host = runtime.hosts.host_mut(0);
        host.frame(false).unwrap();
        host.label().map(str::to_owned)
    })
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
    fs::write(&entry.component, wat::parse_str(next).unwrap()).unwrap();
    let change = prepared(&world, &entry);
    apply(&mut world, vec![entry.clone()], vec![change]);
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
    let fallback = root.path().join("fallback.wat");
    let source = include_str!("../../../../crates/mod-host/src/packet_mod/tests/guest.wat")
        .replace("$IMPORTS", "")
        .replace("$START", "");
    fs::write(&fallback, source).unwrap();
    world
        .resource_mut::<crate::modding::packets::PacketMods>()
        .select_environment(
            client_extensions::modding::packet_relay::PacketModSelection {
                path: fallback,
                grants: entry.grants.clone(),
            },
        );
    let ordinary = fixture(false, "", "Hello");
    fs::write(&entry.component, wat::parse_str(ordinary).unwrap()).unwrap();
    let change = prepared(&world, &entry);
    apply(&mut world, vec![entry.clone()], vec![change]);
    assert_eq!(relay.inbound(b"a"), Some(b"settings".to_vec()));

    let joined = joined_relay(&world);
    assert_eq!(relay.inbound(b"b"), None);
    assert_eq!(joined.outbound(&[1]), Some(vec![0]));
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
            let (mut world, _retiring, entry, relay) = running_combined_mod(root.path());
            for source in &replacements {
                fs::write(&entry.component, wat::parse_str(source).unwrap()).unwrap();
                let change = prepared(&world, &entry);
                apply(&mut world, vec![entry.clone()], vec![change]);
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
