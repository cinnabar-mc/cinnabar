use client_packs::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use protocol::test_support::transactions::{ItemUseAction, TransactionBody, observe_transaction};
use protocol::{ActorMetadataValue, ActorUseAction};
use {super::*, gameplay::block_use::RepeatClock};

/// Adds a selectable actor after the fixture's latest terrain update.
pub(super) fn spawn(world: &mut World, z: f32) {
    spawn_kind(
        world,
        z,
        protocol::ActorKind::Entity {
            identifier: "minecraft:villager_v2".into(),
        },
    );
}

/// Commits a selectable actor of the requested kind into the fixture's stream.
fn spawn_kind(world: &mut World, z: f32, kind: protocol::ActorKind) {
    spawn_without_pick(world, z, kind);
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    world
        .run_system_cached(crate::block_use::retain_block_use_pick)
        .unwrap();
}

/// Commits new actor geometry without changing the already retained frame observation.
pub(super) fn spawn_without_pick(world: &mut World, z: f32, kind: protocol::ActorKind) {
    {
        let mut client = world.resource_mut::<session_world::ClientWorld>();
        let stream = client.stream_mut().unwrap();
        let sequence = stream.committed_sequence() + 1;
        stream
            .submit(
                sequence,
                protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(
                    protocol::ActorSpawnEvent {
                        dimension: 0,
                        unique_id: 99,
                        runtime_id: 99,
                        kind,
                        position: [4.5, 1.5, z],
                        velocity: [0.0; 3],
                        pitch: 0.0,
                        yaw: 0.0,
                        head_yaw: 0.0,
                        body_yaw: 0.0,
                        held_item: protocol::NetworkItemStack::empty(),
                        metadata: [].into(),
                        attributes: [].into(),
                        properties: [].into(),
                        links: [].into(),
                    },
                )),
            )
            .unwrap();
        test_time::eventually("fixture actor spawn", || {
            stream.poll([4.5, 2.620_01, 8.5], 0);
            stream.committed_sequence() >= sequence
        });
    }
}

#[test]
fn actor_use_is_admitted_on_the_press_frame_before_the_next_physics_tick() {
    let (mut world, mut captured) = fixture();
    spawn(&mut world, 7.5);
    let tick = world.resource::<MovementTicker>().completed_tick();
    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(world.resource::<MovementTicker>().completed_tick(), tick);
    let packets = captured.drain();
    assert_eq!(packets.len(), 1);
    let packet =
        observe_transaction(&packets[0]).expect("the press must emit an actor transaction");
    let tx = packet
        .actor_use()
        .expect("the nearer actor must consume the block and air use");
    assert_eq!(tx.action, Some(ActorUseAction::Interact));
    assert_eq!(tx.runtime_id, 99);
    assert_eq!(tx.slot, 0);
    assert_eq!(tx.from_position, [4.5, 2.620_01, 8.5]);
    assert!(world.resource::<BlockUseRuntime>().press_consumed());
    hold_use(&mut world);
    world.run_system_cached(produce_block_use).unwrap();
    assert!(
        captured.drain().is_empty(),
        "holding must not duplicate an actor press"
    );
}

#[test]
fn a_block_occludes_actor_use() {
    let (mut world, mut captured) = fixture();
    spawn(&mut world, 5.5);
    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(transaction_targets(&mut captured), [[4, 2, 6]]);
}

#[test]
fn a_refused_actor_press_remains_pending_without_consuming_air_use() {
    let (mut world, _) = fixture();
    spawn(&mut world, 7.5);
    let (network, _guard) = NetworkHandle::<PackApplication>::with_command_capacity(1);
    network
        .send_inventory_packet(protocol::swing_arm_packet(42, protocol::SwingSource::Build))
        .unwrap();
    world.insert_resource(network);
    world.run_system_cached(produce_block_use).unwrap();
    let runtime = world.resource::<BlockUseRuntime>();
    assert!(!runtime.press_consumed());
    assert!(
        runtime
            .due(
                true,
                102,
                RepeatClock {
                    now: Duration::from_millis(1_000),
                    sneaking: false,
                    speed: 0.0,
                    survival: true
                }
            )
            .is_some()
    );
    let (network, mut captured) = NetworkHandle::<PackApplication>::stub_capturing_packets();
    world.insert_resource(network);
    hold_use(&mut world);
    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(captured.drain().len(), 1);
    assert!(world.resource::<BlockUseRuntime>().press_consumed());
}

#[test]
fn a_refused_actor_use_retry_over_air_keeps_the_pose_suppressed_until_a_fresh_press() {
    let (mut world, mut captured) = fixture_with_network(
        NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(1),
    );
    item_use_tests::hold_air_item(&mut world, "minecraft:iron_sword", 1, [].into());
    spawn(&mut world, 7.5);
    sync_local_player(
        &mut world,
        protocol_ids::ActorDataKey::InteractText,
        ActorMetadataValue::String("action.interact.fixture".into()),
    );
    let filler = protocol::swing_arm_packet(42, protocol::SwingSource::Build);
    world
        .resource::<NetworkHandle<PackApplication>>()
        .send_inventory_packet(filler.clone())
        .unwrap();

    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(captured.drain(), [filler]);
    assert!(world.resource::<BlockUseRuntime>().press_pending());

    remove(&mut world);
    clear_line(&mut world);
    hold_use(&mut world);
    world.run_system_cached(produce_block_use).unwrap();
    assert!(captured.drain().is_empty());
    let runtime = world.resource::<BlockUseRuntime>();
    assert!(!runtime.press_pending());
    assert!(!runtime.press_consumed());
    assert!(runtime.suppresses_held_pose());

    for menu_visible in [true, false] {
        world
            .resource_mut::<client_state::ScreenFocus>()
            .menu_visible = menu_visible;
        world.run_system_cached(produce_block_use).unwrap();
        assert!(world.resource::<BlockUseRuntime>().suppresses_held_pose());
    }
    assert!(captured.drain().is_empty());

    let mut router = crate::semantic_controls::SemanticInputRuntime::default();
    hold(&mut world, &mut router, vec![], vec![2]);
    world.run_system_cached(produce_block_use).unwrap();
    assert!(!world.resource::<BlockUseRuntime>().suppresses_held_pose());
}

/// Syncs data to the local player through the committed world events the server sends.
pub(super) fn sync_local_player(
    world: &mut World,
    key: protocol_ids::ActorDataKey,
    value: ActorMetadataValue,
) {
    let mut client = world.resource_mut::<session_world::ClientWorld>();
    let stream = client.stream_mut().unwrap();
    let sequence = stream.committed_sequence() + 1;
    stream
        .submit(
            sequence,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Metadata(
                protocol::ActorMetadataUpdateEvent {
                    dimension: 0,
                    runtime_id: stream.local_player_runtime_id(),
                    metadata: [protocol::ActorMetadata {
                        key: key.wire_value(),
                        value,
                    }]
                    .into(),
                    properties: [].into(),
                    tick: 0,
                },
            )),
        )
        .unwrap();
    test_time::eventually("local player data", || {
        stream.poll([4.5, 2.620_01, 8.5], 0);
        stream.committed_sequence() >= sequence
    });
}

/// Resolves one press through block use and then item use, returning its transactions in order.
fn press_transactions(
    world: &mut World,
    captured: &mut client_session::CapturedPackets,
) -> Vec<TransactionBody> {
    world.run_system_cached(produce_block_use).unwrap();
    produce_air_use(world);
    captured
        .drain()
        .iter()
        .filter_map(observe_transaction)
        .map(|transaction| transaction.body)
        .collect()
}

/// Names each transaction, checking that actor uses are interactions with the fixture actor.
fn kinds(transactions: &[TransactionBody]) -> Vec<&'static str> {
    transactions
        .iter()
        .map(|body| match body {
            TransactionBody::ItemUseOnActor(tx) => {
                assert_eq!(tx.action, Some(ActorUseAction::Interact));
                assert_eq!(tx.runtime_id, 99);
                "interact"
            }
            TransactionBody::ItemUse(_) => "use",
            _ => "other",
        })
        .collect()
}

/// Presses use with one `item` on a fresh `kind` after the server synced `interact_text`.
fn use_item_on(kind: protocol::ActorKind, item: &str, interact_text: &str) -> Vec<&'static str> {
    let (mut world, mut captured) = fixture();
    super::item_use_tests::hold_air_item(&mut world, item, 1, [].into());
    spawn_kind(&mut world, 7.5, kind);
    sync_local_player(
        &mut world,
        protocol_ids::ActorDataKey::InteractText,
        ActorMetadataValue::String(interact_text.into()),
    );
    kinds(&press_transactions(&mut world, &mut captured))
}

fn entity(identifier: &str) -> protocol::ActorKind {
    protocol::ActorKind::Entity {
        identifier: identifier.into(),
    }
}

/// Throwables and held uses must start at any mob the server offers no interaction for, in
/// the same press and after the interact transaction.
#[test]
fn a_held_item_is_used_after_interacting_with_an_actor_that_offers_nothing() {
    let player = protocol::ActorKind::Player {
        uuid: [7; 16],
        username: "target".into(),
    };
    for (kind, item) in [
        (player, "minecraft:snowball"),
        (entity("minecraft:zombie"), "minecraft:snowball"),
        (entity("minecraft:skeleton"), "minecraft:egg"),
        (entity("minecraft:cow"), "minecraft:snowball"),
        (entity("minecraft:cow"), "minecraft:ender_pearl"),
        (entity("minecraft:horse"), "minecraft:splash_potion"),
        (entity("minecraft:iron_golem"), "minecraft:snowball"),
        (entity("minecraft:creeper"), "minecraft:potion"),
    ] {
        assert_eq!(
            use_item_on(kind.clone(), item, ""),
            ["interact", "use"],
            "{item} at {kind:?}"
        );
    }
}

#[test]
fn a_server_offered_interaction_consumes_the_use() {
    let player = protocol::ActorKind::Player {
        uuid: [7; 16],
        username: "target".into(),
    };
    for kind in [
        player,
        entity("minecraft:cow"),
        entity("minecraft:horse"),
        entity("minecraft:villager_v2"),
    ] {
        assert_eq!(
            use_item_on(
                kind.clone(),
                "minecraft:snowball",
                "action.interact.fixture"
            ),
            ["interact"],
            "{kind:?}"
        );
    }
}

/// Villagers, armor stands and NPCs never have a held item used on them.
#[test]
fn an_actor_that_prevents_default_interaction_keeps_the_held_item() {
    for identifier in [
        "minecraft:villager_v2",
        "minecraft:wandering_trader",
        "minecraft:armor_stand",
        "minecraft:npc",
    ] {
        assert_eq!(
            use_item_on(entity(identifier), "minecraft:snowball", ""),
            ["interact"],
            "{identifier}"
        );
    }
}

/// Both transactions carry the pre-tick eye, slot and stack; the throw names no block.
#[test]
fn a_throw_at_a_mob_follows_its_interaction_with_the_same_stack_and_position() {
    let (mut world, mut captured) = fixture();
    super::item_use_tests::hold_snowball(&mut world);
    spawn_kind(&mut world, 7.5, entity("minecraft:cow"));
    let (point, _) = ray_hit(&world);
    let transactions = press_transactions(&mut world, &mut captured);
    let [
        TransactionBody::ItemUseOnActor(interact),
        TransactionBody::ItemUse(throw),
    ] = &transactions[..]
    else {
        panic!("{transactions:?}");
    };
    assert_eq!(interact.action, Some(ActorUseAction::Interact));
    assert_eq!(interact.runtime_id, 99);
    assert_eq!(interact.slot, 0);
    assert_eq!((interact.item.network_id, interact.item.count), (300, 16));
    assert_eq!(interact.from_position, [4.5, 2.620_01, 8.5]);
    assert_eq!(interact.hit_position, point);
    assert_eq!(throw.action, ItemUseAction::ClickAir);
    assert_eq!((throw.position, throw.face), ([0; 3], 255));
    assert_eq!(throw.slot, interact.slot);
    assert_eq!(throw.item, interact.item);
    assert_eq!(throw.from_position, interact.from_position);
}

/// What a use of the held item on the fixture actor would do now.
pub(super) fn outcome(world: &World) -> client_world::ActorUseOutcome {
    let client = world.resource::<session_world::ClientWorld>();
    let authority = client.stream().unwrap().authority();
    let selection = client_interaction::block_use::verified_use_selection(
        world.resource::<client_state::PlayerRuntime>(),
        world.resource::<UiRuntimeResource>(),
    )
    .unwrap();
    authority
        .actor_use(authority.actor(99).unwrap(), &selection.item)
        .outcome
}

/// Sending the use withdraws a ride offer, so only the first press on the actor is blocked.
#[test]
fn a_sent_actor_use_withdraws_the_servers_ride_offer() {
    let (mut world, mut captured) = fixture();
    super::item_use_tests::hold_snowball(&mut world);
    spawn_kind(&mut world, 7.5, entity("minecraft:cow"));
    sync_local_player(
        &mut world,
        protocol_ids::ActorDataKey::CanRideTarget,
        ActorMetadataValue::Byte(1),
    );
    assert_eq!(outcome(&world), client_world::ActorUseOutcome::Blocked);
    assert_eq!(
        kinds(&press_transactions(&mut world, &mut captured)),
        ["interact"]
    );
    assert_eq!(outcome(&world), client_world::ActorUseOutcome::UsesItem);
}

/// A negotiated startup registry followed by an empty live one keeps the native throw.
#[test]
fn native_startup_then_empty_live_registry_still_throws_after_actor_interact() {
    let (mut world, mut captured) = fixture();
    let mut entry = protocol::vanilla_item_registry()
        .iter()
        .find(|entry| entry.identifier.as_ref() == "minecraft:snowball")
        .unwrap()
        .clone();
    entry.component_based = true;
    entry.version = protocol::ItemRegistryVersion::None;
    entry.components = None;
    entry.canonical_empty_component_data = true;
    let network_id = entry.network_id;
    let startup = protocol::ItemRegistryEvent {
        entries: [entry].into(),
    };
    let live = protocol::ItemRegistryEvent { entries: [].into() };
    {
        let mut client = world.resource_mut::<session_world::ClientWorld>();
        let stream = client.stream_mut().unwrap();
        assert!(stream.seed_item_registry(startup.clone()));
        let sequence = stream.committed_sequence() + 1;
        stream
            .submit(
                sequence,
                protocol::WorldEvent::ItemActor(protocol::ItemActorEvent::Registry(live.clone())),
            )
            .unwrap();
        test_time::eventually("empty live item registry", || {
            stream.poll([4.5, 2.620_01, 8.5], 0);
            stream.committed_sequence() >= sequence
        });
    }
    {
        let mut player = world.resource_mut::<client_state::PlayerRuntime>();
        player.inventory.ledger_mut().apply_registry(&startup);
        player.inventory.ledger_mut().apply_registry(&live);
    }
    super::item_use_tests::hold_air_stack(&mut world, network_id, 16, [].into());
    spawn_kind(&mut world, 7.5, entity("minecraft:zombie"));
    assert_eq!(
        kinds(&press_transactions(&mut world, &mut captured)),
        ["interact", "use"]
    );
}

/// Removes the fixture chest so the eye ray reaches actors beyond it.
pub(super) fn clear_line(world: &mut World) {
    {
        let mut client = world.resource_mut::<session_world::ClientWorld>();
        let stream = client.stream_mut().unwrap();
        stream.predict_block([4, 2, 6], 0, stream.air_block_id());
    }
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    world
        .run_system_cached(crate::block_use::retain_block_use_pick)
        .unwrap();
}

/// The fixture actor's intercept and its distance from the eye along the full mouse pick ray.
pub(super) fn ray_hit(world: &World) -> ([f32; 3], f64) {
    let client = world.resource::<session_world::ClientWorld>();
    let authority = client.stream().unwrap().authority();
    let hit = gameplay::melee::pick_actor(
        authority.remote_actors(),
        [4.5, 2.5, 8.5],
        [0.0, 0.0, -1.0],
        gameplay::mining::survival_reach(protocol::PlayerInputMode::Mouse),
    )
    .unwrap();
    (hit.point, hit.distance)
}

#[test]
fn actor_use_targets_an_actor_only_within_the_survival_cap() {
    for (z, within) in [(5.6, true), (4.1, false)] {
        let (mut world, mut captured) = fixture();
        spawn(&mut world, z);
        clear_line(&mut world);
        let (point, distance) = ray_hit(&world);
        // Both actors lie on the pick ray; only the near one is inside the 3-block cap.
        assert_eq!(distance + 0.1 < 3.0, within, "distance {distance}");
        world.run_system_cached(produce_block_use).unwrap();
        let interactions: Vec<_> = captured
            .drain()
            .iter()
            .filter_map(observe_transaction)
            .filter_map(|tx| tx.actor_use().cloned())
            .collect();
        if within {
            assert_eq!(interactions.len(), 1);
            let tx = &interactions[0];
            assert_eq!(tx.action, Some(ActorUseAction::Interact));
            assert_eq!(tx.runtime_id, 99);
            assert_eq!(tx.slot, 0);
            assert_eq!(tx.from_position, [4.5, 2.620_01, 8.5]);
            assert_eq!(tx.hit_position, point);
        } else {
            assert!(interactions.is_empty(), "{interactions:?}");
        }
    }
}

/// Retaining actor geometry must preserve the classifier's strict radius-adjusted use boundary.
#[test]
fn a_retained_actor_hit_keeps_the_strict_radius_adjusted_reach_cap() {
    for (z, accepted) in [(5.15, false), (5.65, true)] {
        let (mut world, mut captured) = fixture();
        super::frame_picks::update(&mut world, [4, 2, 6], "minecraft:air");
        spawn(&mut world, z);
        world.run_system_cached(produce_block_use).unwrap();
        let actors = captured
            .drain()
            .iter()
            .filter_map(observe_transaction)
            .filter(|tx| tx.actor_use().is_some())
            .count();
        assert_eq!(actors, usize::from(accepted), "actor z={z}");
    }
}

/// Commits the removal of the fixture actor.
pub(super) fn remove(world: &mut World) {
    let mut client = world.resource_mut::<session_world::ClientWorld>();
    let stream = client.stream_mut().unwrap();
    let sequence = stream.committed_sequence() + 1;
    stream
        .submit(
            sequence,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Remove(protocol::ActorRemoveEvent {
                dimension: 0,
                unique_id: 99,
            })),
        )
        .unwrap();
    test_time::eventually("old picked actor removed", || {
        stream.poll([4.5, 2.620_01, 8.5], 0);
        stream.committed_sequence() >= sequence
    });
}

/// A runtime ID reused after removal cannot inherit an earlier actor's saved point.
#[test]
fn a_retained_actor_pick_cannot_target_a_replacement_lifetime() {
    let (mut world, mut captured) = fixture();
    spawn(&mut world, 7.5);
    remove(&mut world);
    spawn_without_pick(
        &mut world,
        1.5,
        protocol::ActorKind::Entity {
            identifier: "minecraft:villager_v2".into(),
        },
    );
    world.run_system_cached(produce_block_use).unwrap();
    assert!(captured.drain().iter().all(|packet| {
        observe_transaction(packet).is_none_or(|transaction| transaction.actor_use().is_none())
    }));
}

/// Terrain beyond a nearby actor is unnecessary to establish its unobstructed pick.
#[test]
fn a_foreground_actor_remains_usable_before_an_unloaded_column() {
    let (mut world, mut captured) = super::frame_picks::bridge_fixture(
        [4.5, 2.620_01, 13.0],
        Quat::from_rotation_y(std::f32::consts::PI),
    );
    spawn(&mut world, 14.0);
    world.run_system_cached(produce_block_use).unwrap();
    let packets = captured.drain();
    let actors: Vec<_> = packets
        .iter()
        .filter_map(|packet| {
            observe_transaction(packet)
                .and_then(|transaction| transaction.actor_use().map(|actor| actor.runtime_id))
        })
        .collect();
    assert_eq!(actors, [99]);
}
