use std::sync::Arc;

use protocol::{
    ARMOR_WINDOW_ID, ArmorEquipmentEvent, CONTAINER_NAME_ARMOR, CONTAINER_NAME_OFFHAND,
    DYNAMIC_STORAGE_WINDOW_ID, InventorySlotEvent, OFFHAND_WINDOW_ID, SlotIdentity,
};

use super::*;

#[test]
fn client_authority_unblocks_personal_armor_after_first_open_timeout_and_quick_close() {
    let mut session = InventorySession::new(1);
    *session.ledger_mut() = ledger_with_slot_zero();
    let ledger = session.ledger_mut();
    ledger.apply(&InventoryEvent::Authority(InventoryAuthority::Client));
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(ARMOR_WINDOW_ID),
        slots: Arc::from([
            stack(10, 1),
            NetworkItemStack::empty(),
            NetworkItemStack::empty(),
            NetworkItemStack::empty(),
        ]),
        storage_item: NetworkItemStack::empty(),
    }));

    assert!(ledger.request_personal_open(42));
    assert!(
        session
            .flush_inventory_send(10, |_| Ok::<_, ()>(()))
            .unwrap()
    );
    session.poll_inventory_timeout(10 + INVENTORY_REQUEST_TIMEOUT_MILLIS);
    session.ledger_mut().request_personal_close();

    let ledger = session.ledger_mut();
    assert!(ledger.request_personal_open(42));
    assert!(ledger.mark_transport_enqueued(20 + INVENTORY_REQUEST_TIMEOUT_MILLIS));
    ledger
        .begin_target_gesture(InventoryTarget::Armor(0), CellGesture::Click)
        .unwrap();
    ledger.begin_click(1).unwrap();
    ledger.request_personal_close();
    assert!(ledger.target_stack(InventoryTarget::Armor(0)).is_none());
    assert_eq!(ledger.displayed_stack(1).map(|item| item.count), Some(1));

    let mut sent = 0usize;
    assert!(
        session
            .flush_inventory_send(21 + INVENTORY_REQUEST_TIMEOUT_MILLIS, |_| {
                sent += 1;
                Ok::<_, ()>(())
            })
            .unwrap()
    );
    assert_eq!(sent, 2);
    assert_eq!(session.ledger().pending_request_count(), 0);
}

#[test]
fn client_authority_accepts_non_server_close_offhand_slot_and_cursor_cleanup() {
    let mut ledger = ledger_with_slot_zero();
    ledger.apply(&InventoryEvent::Authority(InventoryAuthority::Client));

    ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(OFFHAND_WINDOW_ID),
            slot: 0,
        },
        stack: stack(33, 1),
        storage_item: None,
    }));
    assert_eq!(
        ledger
            .target_stack(InventoryTarget::Offhand)
            .map(|item| item.stack_network_id),
        Some(33)
    );

    assert!(ledger.request_personal_open(42));
    assert!(ledger.mark_transport_enqueued(10));
    ledger.apply(&InventoryEvent::Open(personal_open(2)));
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(5),
        window_type: GENERIC_STORAGE_WINDOW_TYPE,
        position: [0, 64, 0],
        runtime_entity_id: -1,
    }));

    let slots = vec![stack(77, 1); SMALL_STORAGE_SLOT_COUNT];
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(5),
        slots: Arc::from(slots),
        storage_item: NetworkItemStack::empty(),
    }));
    // Offhand slot updates still route while a storage window is open.
    ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(OFFHAND_WINDOW_ID),
            slot: 0,
        },
        stack: stack(34, 1),
        storage_item: None,
    }));
    assert_eq!(
        ledger
            .target_stack(InventoryTarget::Offhand)
            .map(|item| item.stack_network_id),
        Some(34)
    );
    ledger.begin_storage_click(0).unwrap();
    assert!(ledger.mark_transport_enqueued(20));
    assert!(ledger.cursor_stack().is_some());

    ledger.apply(&InventoryEvent::Close(ContainerCloseEvent {
        container: ContainerIdentity::window(5),
        window_type: GENERIC_STORAGE_WINDOW_TYPE,
        server_initiated: false,
    }));
    assert!(ledger.storage_generation().is_none());
    assert!(ledger.cursor_stack().is_none());
    assert!(!ledger.resync_required());
    assert!(ledger.request_personal_open(42));
}

#[test]
fn local_armor_equipment_updates_and_clears_without_clobbering_stack_ids() {
    let mut session = InventorySession::new(1);
    *session.ledger_mut() = ledger_with_slot_zero();
    session
        .ledger_mut()
        .apply(&InventoryEvent::Authority(InventoryAuthority::Client));
    session
        .ledger_mut()
        .apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(ARMOR_WINDOW_ID),
            slots: Arc::from([
                stack(505, 1),
                NetworkItemStack::empty(),
                NetworkItemStack::empty(),
                NetworkItemStack::empty(),
            ]),
            storage_item: NetworkItemStack::empty(),
        }));

    let mut armor_echo = ArmorEquipmentEvent {
        actor_runtime_id: 42,
        helmet: NetworkItemStack {
            stack_network_id: -1,
            ..stack(0, 1)
        },
        chestplate: NetworkItemStack {
            network_id: 7,
            stack_network_id: -1,
            ..stack(0, 1)
        },
        leggings: NetworkItemStack::empty(),
        boots: NetworkItemStack::empty(),
        body: NetworkItemStack::empty(),
    };
    session
        .enqueue_local_armor_event(1, 1, Box::new(armor_echo.clone()))
        .unwrap();
    assert!(session.apply_next().is_some());
    assert_eq!(session.local_armor()[0].stack_network_id, 505);
    assert_eq!(session.local_armor()[1].network_id, 7);

    let ledger = session.ledger_mut();
    assert!(ledger.request_personal_open(42));
    assert!(ledger.mark_transport_enqueued(10));
    ledger.apply(&InventoryEvent::Open(personal_open(2)));
    ledger
        .begin_target_gesture(InventoryTarget::Armor(0), CellGesture::Click)
        .unwrap();
    assert!(ledger.target_stack(InventoryTarget::Armor(0)).is_none());

    armor_echo.helmet = NetworkItemStack {
        network_id: 88,
        stack_network_id: -1,
        ..stack(0, 1)
    };
    armor_echo.chestplate = NetworkItemStack::empty();
    session
        .enqueue_local_armor_event(1, 2, Box::new(armor_echo))
        .unwrap();
    assert!(session.apply_next().is_some());
    assert!(session.local_armor()[0].is_empty());
    assert_eq!(
        session
            .ledger()
            .confirmed_stack(Cell::Armor(0))
            .unwrap()
            .stack_network_id,
        505
    );
    assert!(session.local_armor()[1].is_empty());
}

#[test]
fn server_authority_ignores_local_mob_armor_equipment() {
    let mut session = InventorySession::new(1);
    *session.ledger_mut() = ledger_with_slot_zero();
    session
        .ledger_mut()
        .apply(&InventoryEvent::Authority(InventoryAuthority::Server));
    session
        .ledger_mut()
        .apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(ARMOR_WINDOW_ID),
            slots: Arc::from([
                stack(505, 1),
                NetworkItemStack::empty(),
                NetworkItemStack::empty(),
                NetworkItemStack::empty(),
            ]),
            storage_item: NetworkItemStack::empty(),
        }));
    let echo = ArmorEquipmentEvent {
        actor_runtime_id: 42,
        helmet: NetworkItemStack::empty(),
        chestplate: NetworkItemStack {
            network_id: 7,
            stack_network_id: -1,
            ..stack(0, 1)
        },
        leggings: NetworkItemStack::empty(),
        boots: NetworkItemStack::empty(),
        body: NetworkItemStack::empty(),
    };
    session
        .enqueue_local_armor_event(1, 1, Box::new(echo))
        .unwrap();
    assert!(session.apply_next().is_some());
    assert_eq!(session.local_armor()[0].stack_network_id, 505);
    assert!(session.local_armor()[1].is_empty());
    assert!(!session.ledger().resync_required());
}

#[test]
fn reset_for_death_or_respawn_clears_windows_queues_and_cursor_without_locking() {
    let mut session = InventorySession::new(1);
    *session.ledger_mut() = ledger_with_slot_zero();
    session.queue_local_hotbar_selection(3, None);
    let ledger = session.ledger_mut();
    assert!(ledger.request_personal_open(42));
    assert!(ledger.mark_transport_enqueued(10));
    ledger.apply(&InventoryEvent::Open(personal_open(2)));
    ledger.begin_click(0).unwrap();
    assert!(ledger.cursor_stack().is_some());
    assert!(ledger.pending_request_id().is_some());

    assert!(session.reset_for_death_or_respawn(true));
    assert!(!session.reset_for_death_or_respawn(true));
    assert_eq!(session.pending_hotbar_selection(), None);
    assert!(!session.ledger().personal_inventory_desired_open());
    assert_eq!(session.ledger().pending_request_count(), 0);
    assert!(session.ledger().cursor_stack().is_none());
    assert!(!session.ledger().resync_required());
}

#[test]
fn registered_cells_admit_zero_dynamic_id_and_closed_armor_offhand() {
    let mut ledger = ledger_with_slot_zero();
    ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity {
                window_id: Some(DYNAMIC_STORAGE_WINDOW_ID),
                slot_type: Some(CONTAINER_NAME_ARMOR),
                dynamic_id: Some(0),
            },
            slot: 0,
        },
        stack: stack(91, 1),
        storage_item: None,
    }));
    ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity {
                window_id: Some(DYNAMIC_STORAGE_WINDOW_ID),
                slot_type: Some(CONTAINER_NAME_OFFHAND),
                dynamic_id: Some(0),
            },
            slot: 0,
        },
        stack: stack(92, 1),
        storage_item: None,
    }));
    ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity {
                window_id: Some(DYNAMIC_STORAGE_WINDOW_ID),
                slot_type: Some(CONTAINER_NAME_ARMOR),
                dynamic_id: Some(0),
            },
            slot: 4,
        },
        stack: stack(93, 1),
        storage_item: None,
    }));
    assert_eq!(
        ledger
            .target_stack(InventoryTarget::Armor(0))
            .map(|item| item.stack_network_id),
        Some(91)
    );
    assert_eq!(
        ledger
            .confirmed_stack(Cell::Armor(4))
            .map(|item| item.stack_network_id),
        Some(93)
    );
    assert_eq!(
        ledger
            .target_stack(InventoryTarget::Offhand)
            .map(|item| item.stack_network_id),
        Some(92)
    );
}
