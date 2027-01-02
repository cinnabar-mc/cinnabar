use client_state::PlayerRuntime;
use protocol::identity::FifoSequence;
use protocol::{
    ContainerIdentity, ContainerOpenEvent, EquipmentEvent, InventoryAuthority,
    InventoryContentEvent, InventoryEvent, ItemActorEvent, NetworkItemStack, WorldBootstrap,
    WorldEvent,
};
use simulation_clock::identity::SessionGeneration;

use pack_runtime::{BootstrapGenerationDisposition, classify_bootstrap_generation};
use {
    crate::runtime::network::equipment::{
        EquipmentIngress, publish_equipment_identity, route_equipment_ingress,
    },
    client_runtime::inventory::{
        publish_bootstrap_inventory, route_inventory_ingress, route_item_registry_ingress,
    },
    client_session::SequencedWorldEvent,
};
use {
    client_ui::ui_runtime::UiRuntime,
    inventory::{
        InventoryAuthorityEvent, MAX_PENDING_INVENTORY_EVENTS,
        inventory_ledger::{PERSONAL_INVENTORY_WINDOW_TYPE, PLAYER_INVENTORY_SLOT_COUNT},
    },
};

fn equipment(actor_runtime_id: u64, selected_slot: u8) -> EquipmentEvent {
    EquipmentEvent {
        actor_runtime_id,
        stack: NetworkItemStack::empty(),
        inventory_slot: i32::from(selected_slot),
        selected_slot,
        window_id: 0,
        handedness: None,
    }
}

#[test]
fn bootstrap_registry_precedes_authority_and_enables_first_occupied_merge() {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(7));

    let mut runtime = UiRuntime::new(7);
    let registry = protocol::test_support::items::component_item_registry(
        "minecraft:apple",
        878,
        protocol::ITEM_DEFAULT_MAX_STACK_SIZE,
        0,
    );
    assert!(publish_bootstrap_inventory(
        &mut player_runtime,
        &mut runtime,
        Some(registry),
        InventoryEvent::Authority(InventoryAuthority::Server),
        false,
    ));

    let stack = |stack_network_id, count| NetworkItemStack {
        network_id: 878,
        stack_network_id,
        count,
        ..NetworkItemStack::default()
    };
    let mut slots = vec![NetworkItemStack::default(); PLAYER_INVENTORY_SLOT_COUNT];
    slots[0] = stack(60, 60);
    let ledger = runtime.inventory_ledger_mut(&mut player_runtime);
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: slots.into(),
        storage_item: NetworkItemStack::default(),
    }));
    ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
        identity: protocol::SlotIdentity {
            container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
            slot: 0,
        },
        stack: stack(33, 33),
        storage_item: None,
    }));
    assert!(ledger.request_personal_open(42));
    assert!(ledger.mark_transport_enqueued(0));
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(2),
        window_type: PERSONAL_INVENTORY_WINDOW_TYPE,
        position: [0, 64, 0],
        runtime_entity_id: -1,
    }));

    assert_eq!(ledger.begin_click(0), Ok(-3));
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 64);
    assert_eq!(ledger.cursor_stack().unwrap().count, 29);
}

#[test]
fn runtime_publishes_session_identity_and_routes_fifo_equipment_once() {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(7));

    let mut runtime = UiRuntime::new(7);
    let buffered = route_equipment_ingress(
        &mut player_runtime,
        &mut runtime,
        SequencedWorldEvent {
            session_generation: SessionGeneration::new(7),
            sequence: FifoSequence::new(10),
            event: WorldEvent::Equipment(equipment(42, 1)),
        },
    )
    .unwrap();
    assert_eq!(buffered, EquipmentIngress::Buffered);

    let drained = publish_equipment_identity(&mut player_runtime, &mut runtime, 7, 42).unwrap();
    assert_eq!(
        drained,
        vec![EquipmentIngress::CommitOnly {
            fifo_sequence: 10,
            changed: true,
        }]
    );
    assert_eq!(
        runtime
            .local_selected_equipment(&player_runtime)
            .expect("local selected equipment")
            .fifo_sequence,
        10
    );

    let remote = route_equipment_ingress(
        &mut player_runtime,
        &mut runtime,
        SequencedWorldEvent {
            session_generation: SessionGeneration::new(7),
            sequence: FifoSequence::new(11),
            event: WorldEvent::Equipment(equipment(99, 2)),
        },
    )
    .unwrap();
    let EquipmentIngress::ActorPresentation(remote) = remote else {
        panic!("remote equipment must route only to actor presentation")
    };
    assert_eq!(remote.sequence.get(), 11);
    assert!(matches!(
        remote.event,
        WorldEvent::Equipment(EquipmentEvent {
            actor_runtime_id: 99,
            ..
        })
    ));
}

#[test]
fn session_replacement_clears_published_identity_and_local_selection() {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(1));

    let mut runtime = UiRuntime::new(1);
    publish_equipment_identity(&mut player_runtime, &mut runtime, 1, 42).unwrap();
    assert_eq!(
        route_equipment_ingress(
            &mut player_runtime,
            &mut runtime,
            SequencedWorldEvent {
                session_generation: SessionGeneration::new(1),
                sequence: FifoSequence::new(1),
                event: WorldEvent::Equipment(equipment(42, 0)),
            },
        )
        .unwrap(),
        EquipmentIngress::CommitOnly {
            fifo_sequence: 1,
            changed: true,
        }
    );

    client_runtime::session::begin_session(&mut runtime, &mut player_runtime, 2);
    assert!(runtime.local_selected_equipment(&player_runtime).is_none());
    assert_eq!(
        route_equipment_ingress(
            &mut player_runtime,
            &mut runtime,
            SequencedWorldEvent {
                session_generation: SessionGeneration::new(2),
                sequence: FifoSequence::new(1),
                event: WorldEvent::Equipment(equipment(42, 0)),
            },
        )
        .unwrap(),
        EquipmentIngress::Buffered
    );
}

#[test]
fn consumed_local_equipment_commits_its_global_fifo_slot() {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(7));

    let mut runtime = UiRuntime::new(7);
    publish_equipment_identity(&mut player_runtime, &mut runtime, 7, 42).unwrap();
    let ingress = route_equipment_ingress(
        &mut player_runtime,
        &mut runtime,
        SequencedWorldEvent {
            session_generation: SessionGeneration::new(7),
            sequence: FifoSequence::new(1),
            event: WorldEvent::Equipment(equipment(42, 0)),
        },
    )
    .unwrap();
    let EquipmentIngress::CommitOnly { fifo_sequence, .. } = ingress else {
        panic!("local equipment must produce a FIFO commit marker")
    };

    let mut stream = chunk_pipeline::WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 42,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    stream.commit(fifo_sequence).unwrap();
    stream
        .submit(2, WorldEvent::ChunkRadiusUpdated(16))
        .unwrap();

    assert_eq!(stream.stats().admitted_world_events, 0);
    assert_eq!(
        runtime
            .local_selected_equipment(&player_runtime)
            .expect("local equipment retained exactly once")
            .fifo_sequence,
        1
    );
}

#[test]
fn inventory_handoff_is_bounded_session_scoped_and_fifo_ordered() {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(7));

    let mut runtime = UiRuntime::new(7);
    for sequence in 1..=MAX_PENDING_INVENTORY_EVENTS as u64 {
        runtime
            .enqueue_inventory_event(
                &mut player_runtime,
                7,
                sequence,
                InventoryEvent::Authority(InventoryAuthority::Server),
            )
            .unwrap();
    }
    assert!(
        runtime
            .enqueue_inventory_event(
                &mut player_runtime,
                7,
                MAX_PENDING_INVENTORY_EVENTS as u64 + 1,
                InventoryEvent::Authority(InventoryAuthority::Server),
            )
            .is_err()
    );
    assert!(
        runtime
            .enqueue_inventory_event(
                &mut player_runtime,
                6,
                MAX_PENDING_INVENTORY_EVENTS as u64 + 2,
                InventoryEvent::Authority(InventoryAuthority::Server),
            )
            .is_err()
    );

    let first = runtime
        .pop_inventory_event(&mut player_runtime)
        .expect("oldest inventory event");
    assert_eq!(first.session_generation, 7);
    assert_eq!(first.fifo_sequence, 1);
    assert!(
        runtime
            .enqueue_inventory_event(
                &mut player_runtime,
                7,
                1,
                InventoryEvent::Authority(InventoryAuthority::Server),
            )
            .is_err()
    );

    client_runtime::session::begin_session(&mut runtime, &mut player_runtime, 8);
    assert!(runtime.pop_inventory_event(&mut player_runtime).is_none());
}

#[test]
fn inventory_ingress_is_retained_while_global_fifo_advances() {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(7));

    let mut runtime = UiRuntime::new(7);
    let commit_sequence = route_inventory_ingress(
        &mut player_runtime,
        &mut runtime,
        SequencedWorldEvent {
            session_generation: SessionGeneration::new(7),
            sequence: FifoSequence::new(1),
            event: WorldEvent::Inventory(InventoryEvent::Authority(InventoryAuthority::Server)),
        },
        None,
    )
    .unwrap();
    let mut stream = chunk_pipeline::WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 42,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    stream.commit(commit_sequence).unwrap();
    stream
        .submit(2, WorldEvent::ChunkRadiusUpdated(16))
        .unwrap();

    assert_eq!(stream.stats().admitted_world_events, 0);
    let retained = runtime
        .pop_inventory_event(&mut player_runtime)
        .expect("inventory handoff");
    assert_eq!(retained.session_generation, 7);
    assert_eq!(retained.fifo_sequence, 1);
}

#[test]
fn item_registry_and_inventory_authority_share_one_bounded_fifo() {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(7));

    let mut runtime = UiRuntime::new(7);
    runtime
        .enqueue_inventory_event(
            &mut player_runtime,
            7,
            1,
            InventoryEvent::Authority(InventoryAuthority::Server),
        )
        .unwrap();
    let registry = protocol::test_support::items::component_item_registry(
        "minecraft:apple",
        6,
        protocol::ITEM_DEFAULT_MAX_STACK_SIZE,
        0,
    );
    let sequenced = SequencedWorldEvent {
        session_generation: SessionGeneration::new(7),
        sequence: FifoSequence::new(2),
        event: WorldEvent::ItemActor(ItemActorEvent::Registry(registry.clone())),
    };
    route_item_registry_ingress(&mut player_runtime, &mut runtime, &sequenced).unwrap();
    runtime
        .enqueue_inventory_event(
            &mut player_runtime,
            7,
            3,
            InventoryEvent::Authority(InventoryAuthority::Client),
        )
        .unwrap();

    assert!(matches!(
        runtime
            .pop_inventory_event(&mut player_runtime)
            .unwrap()
            .event,
        InventoryAuthorityEvent::Inventory(InventoryEvent::Authority(InventoryAuthority::Server))
    ));
    assert_eq!(
        runtime
            .pop_inventory_event(&mut player_runtime)
            .unwrap()
            .event,
        InventoryAuthorityEvent::Registry(registry)
    );
    assert!(matches!(
        runtime
            .pop_inventory_event(&mut player_runtime)
            .unwrap()
            .event,
        InventoryAuthorityEvent::Inventory(InventoryEvent::Authority(InventoryAuthority::Client))
    ));
}

#[test]
fn stale_equipment_envelope_is_rejected_instead_of_relabelled() {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(8));

    let mut runtime = UiRuntime::new(8);
    publish_equipment_identity(&mut player_runtime, &mut runtime, 8, 42).unwrap();

    let error = route_equipment_ingress(
        &mut player_runtime,
        &mut runtime,
        SequencedWorldEvent {
            session_generation: SessionGeneration::new(7),
            sequence: FifoSequence::new(1),
            event: WorldEvent::Equipment(equipment(42, 0)),
        },
    )
    .expect_err("stale network session");

    assert!(matches!(
        error,
        inventory::inventory_router::InventoryRouterError::WrongSession {
            expected: 8,
            actual: 7,
        }
    ));
    assert!(runtime.local_selected_equipment(&player_runtime).is_none());
}

#[test]
fn bootstrap_generation_must_match_the_next_ui_and_world_session() {
    use BootstrapGenerationDisposition::{Expected, Stale, Unexpected};

    assert_eq!(classify_bootstrap_generation(0, 0, 1), Expected);
    assert_eq!(classify_bootstrap_generation(7, 7, 8), Expected);
    // Launcher generation is pre-bound while the world still owns its prior
    // generation. Gaps cover the first connection and later reconnects.
    assert_eq!(classify_bootstrap_generation(2, 0, 2), Expected);
    assert_eq!(classify_bootstrap_generation(8, 3, 8), Expected);
    assert_eq!(classify_bootstrap_generation(8, 7, 7), Stale);
    assert_eq!(classify_bootstrap_generation(8, 7, 6), Stale);
    assert_eq!(classify_bootstrap_generation(7, 7, 9), Unexpected);
    assert_eq!(classify_bootstrap_generation(6, 7, 8), Unexpected);
}
