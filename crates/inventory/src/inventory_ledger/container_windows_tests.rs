use std::sync::Arc;

use protocol::{
    ContainerCloseEvent, ContainerIdentity, ContainerOpenEvent, InventoryContentEvent,
    InventoryEvent, InventorySlotEvent, ItemStackResponseEvent, NetworkItemStack, SlotIdentity,
    StackResponse, StackResponseStatus, VirtualContainerOpenEvent,
};

use super::*;

#[test]
fn high_bit_windows_and_generic_containers_open_and_reject_oob_slots() {
    // 1. Mismatched high-bit wire IDs (-126 from u8=130 vs +130 from VarUInt=130).
    let mut ledger = ledger_with_slot_zero();
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(-126),
        window_type: GENERIC_STORAGE_WINDOW_TYPE,
        position: [0, 64, 0],
        runtime_entity_id: -1,
    }));
    let mut slots = vec![NetworkItemStack::empty(); SMALL_STORAGE_SLOT_COUNT];
    slots[0] = stack(55, 4);
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(130),
        slots: Arc::from(slots),
        storage_item: NetworkItemStack::empty(),
    }));
    assert_eq!(ledger.storage_slot_count(), Some(SMALL_STORAGE_SLOT_COUNT));
    assert_eq!(ledger.storage_stack(0), Some(&stack(55, 4)));

    // An out-of-range InventorySlot after InventoryContent must be skipped, never resize 27 -> 54.
    let skips_before = ledger.skipped_unknown_containers();
    ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(130),
            slot: 30,
        },
        stack: stack(56, 1),
        storage_item: None,
    }));
    assert_eq!(ledger.storage_slot_count(), Some(SMALL_STORAGE_SLOT_COUNT));
    assert_eq!(ledger.skipped_unknown_containers(), skips_before + 1);

    // 2. Fixed-size OpenCells::Generic (Hopper) pre-allocates 5 cells but waits for content/slot.
    let mut hopper = ledger_with_slot_zero();
    hopper.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(4),
        window_type: protocol::WINDOW_TYPE_HOPPER,
        position: [1, 64, 1],
        runtime_entity_id: -1,
    }));
    assert_eq!(hopper.storage_slot_count(), None);
    assert!(!hopper.screen_accepts_gestures());
    hopper.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(4),
            slot: 2,
        },
        stack: stack(66, 1),
        storage_item: None,
    }));
    assert_eq!(hopper.storage_slot_count(), Some(5));
    assert!(hopper.screen_accepts_gestures());
    assert_eq!(hopper.storage_stack(2), Some(&stack(66, 1)));

    // 3. Chest populated only via InventorySlot without prior InventoryContent opens cleanly,
    // while slots past MAX_GENERIC_STORAGE_SLOTS are skipped.
    let mut slot_chest = ledger_with_slot_zero();
    slot_chest.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(5),
        window_type: GENERIC_STORAGE_WINDOW_TYPE,
        position: [2, 64, 2],
        runtime_entity_id: -1,
    }));
    slot_chest.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(5),
            slot: u16::try_from(protocol::MAX_GENERIC_STORAGE_SLOTS).unwrap(),
        },
        stack: stack(76, 1),
        storage_item: None,
    }));
    assert_eq!(slot_chest.storage_slot_count(), None);
    slot_chest.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(5),
            slot: 3,
        },
        stack: stack(77, 2),
        storage_item: None,
    }));
    assert_eq!(
        slot_chest.storage_slot_count(),
        Some(SMALL_STORAGE_SLOT_COUNT)
    );
    assert_eq!(slot_chest.storage_stack(3), Some(&stack(77, 2)));

    // 4. Closing storage still takes slot corrections for its outstanding request.
    let closing_skips = ledger.skipped_unknown_containers();
    ledger.begin_storage_click(0).unwrap();
    assert!(ledger.mark_transport_enqueued(10));
    ledger.request_storage_close();
    ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(130),
            slot: 1,
        },
        stack: stack(88, 1),
        storage_item: None,
    }));
    assert_eq!(ledger.skipped_unknown_containers(), closing_skips);
    assert_eq!(ledger.storage_stack(1), Some(&stack(88, 1)));

    // 5. High-bit virtual containers admit signed window IDs (-126 from wire 130).
    let mut virtual_ledger = ledger_with_slot_zero();
    virtual_ledger.apply(&InventoryEvent::VirtualOpen(VirtualContainerOpenEvent {
        container: ContainerIdentity::window(-126),
        session_id: 7,
        title: Arc::from("Menu"),
        slots: Arc::from(vec![stack(91, 1)]),
    }));
    assert_eq!(virtual_ledger.virtual_container_title(), Some("Menu"));
    assert_eq!(virtual_ledger.storage_stack(0), Some(&stack(91, 1)));
}

fn open_window(window_type: i8) -> InventoryEvent {
    InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(5),
        window_type,
        position: [2, 64, 2],
        runtime_entity_id: -1,
    })
}

fn window_slot(slot: u16) -> InventoryEvent {
    InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(5),
            slot,
        },
        stack: stack(i32::from(slot) + 100, 1),
        storage_item: None,
    })
}

fn window_content(count: usize) -> InventoryEvent {
    InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(5),
        slots: Arc::from(vec![stack(9, 1); count]),
        storage_item: NetworkItemStack::empty(),
    })
}

#[test]
fn a_chest_sent_slot_by_slot_grows_until_its_content_settles_the_size() {
    let mut ledger = ledger_with_slot_zero();
    ledger.apply(&open_window(GENERIC_STORAGE_WINDOW_TYPE));
    ledger.apply(&window_slot(3));
    assert_eq!(ledger.storage_slot_count(), Some(SMALL_STORAGE_SLOT_COUNT));
    ledger.apply(&window_slot(40));
    assert_eq!(ledger.storage_slot_count(), Some(54));
    assert_eq!(ledger.storage_stack(3), Some(&stack(103, 1)));
    assert_eq!(ledger.storage_stack(40), Some(&stack(140, 1)));
    // A lower slot never shrinks it.
    ledger.apply(&window_slot(4));
    assert_eq!(ledger.storage_slot_count(), Some(54));

    for count in [SMALL_STORAGE_SLOT_COUNT, 54] {
        ledger.apply(&window_content(count));
        assert_eq!(ledger.storage_slot_count(), Some(count));
        ledger.apply(&window_slot(60));
        assert_eq!(ledger.storage_slot_count(), Some(count));
    }
}

#[test]
fn a_repeated_open_keeps_item_blocks_and_restarts_other_windows() {
    for (window_type, count) in [
        (GENERIC_STORAGE_WINDOW_TYPE, 54),
        (protocol::WINDOW_TYPE_HOPPER, 5),
        (protocol::WINDOW_TYPE_DISPENSER, 9),
        (protocol::WINDOW_TYPE_DROPPER, 9),
    ] {
        let mut ledger = ledger_with_slot_zero();
        ledger.apply(&open_window(window_type));
        ledger.apply(&window_content(count));
        let generation = ledger.storage_generation();
        ledger.apply(&open_window(window_type));
        assert_eq!(ledger.storage_generation(), generation, "{window_type}");
        assert_eq!(ledger.storage_stack(0), Some(&stack(9, 1)), "{window_type}");
    }
    for window_type in [protocol::WINDOW_TYPE_FURNACE, protocol::WINDOW_TYPE_ANVIL] {
        let mut ledger = ledger_with_slot_zero();
        ledger.apply(&open_window(window_type));
        let generation = ledger.storage_generation();
        assert!(generation.is_some(), "{window_type}");
        ledger.apply(&open_window(window_type));
        assert_ne!(ledger.storage_generation(), generation, "{window_type}");
    }
}

/// A signed and an unsigned ID name one virtual menu over the whole high half of the byte.
#[test]
fn virtual_containers_open_with_either_form_of_every_high_window_id() {
    for byte in 128..=255 {
        for (opened, updated) in [(byte, byte - 256), (byte - 256, byte)] {
            let mut ledger = ledger_with_slot_zero();
            ledger.apply(&InventoryEvent::VirtualOpen(VirtualContainerOpenEvent {
                container: ContainerIdentity::window(opened),
                session_id: 7,
                title: Arc::from("Menu"),
                slots: Arc::from(vec![stack(91, 1)]),
            }));
            assert_eq!(ledger.virtual_container_title(), Some("Menu"), "{opened}");
            ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
                identity: SlotIdentity {
                    container: ContainerIdentity::window(updated),
                    slot: 0,
                },
                stack: stack(92, 1),
                storage_item: None,
            }));
            assert_eq!(ledger.storage_stack(0), Some(&stack(92, 1)), "{opened}");
            assert!(ledger.pending_batch().unwrap().is_none(), "{opened}");
        }
    }
}

/// A slot correction reaches a closing chest but never resizes it.
#[test]
fn a_closing_chest_takes_slot_corrections_without_growing() {
    for by_content in [true, false] {
        let mut ledger = ledger_with_slot_zero();
        ledger.apply(&open_window(GENERIC_STORAGE_WINDOW_TYPE));
        if by_content {
            ledger.apply(&window_content(SMALL_STORAGE_SLOT_COUNT));
        } else {
            ledger.apply(&window_slot(0));
        }
        ledger.begin_storage_click(0).unwrap();
        assert!(ledger.mark_transport_enqueued(10));
        ledger.request_storage_close();
        assert!(ledger.storage.as_ref().unwrap().closing);

        let skips = ledger.skipped_unknown_containers();
        ledger.apply(&window_slot(3));
        assert_eq!(ledger.storage_stack(3), Some(&stack(103, 1)));
        assert_eq!(ledger.skipped_unknown_containers(), skips);

        ledger.apply(&window_slot(40));
        assert_eq!(ledger.confirmed.storage_len(), SMALL_STORAGE_SLOT_COUNT);
        assert_eq!(ledger.skipped_unknown_containers(), skips + 1);
    }
}

/// The server hands an anvil input back itself while the client's own return is in flight, so the
/// item must not stay behind in the next anvil.
#[test]
fn a_closing_anvil_takes_the_slot_update_that_empties_its_input() {
    let mut ledger = ledger_with_slot_zero();
    let input = InventoryTarget::Craft(1);
    ledger.apply(&open_window(protocol::WINDOW_TYPE_ANVIL));
    ledger.apply(&window_slot(0));
    assert_eq!(ledger.target_stack(input), Some(&stack(100, 1)));

    ledger.request_storage_close();
    let request_id = ledger.queue.back().unwrap().request_id;
    assert!(ledger.mark_transport_enqueued(10));
    assert!(ledger.storage.as_ref().unwrap().closing);
    for (window, slot, stack) in [(5, 0, NetworkItemStack::empty()), (0, 1, stack(100, 1))] {
        ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
            identity: SlotIdentity {
                container: ContainerIdentity::window(window),
                slot,
            },
            stack,
            storage_item: None,
        }));
    }
    ledger.apply(&InventoryEvent::Response(ItemStackResponseEvent {
        responses: Arc::from([StackResponse {
            status: StackResponseStatus::Rejected,
            request_id,
            containers: Arc::from([]),
        }]),
    }));
    assert_eq!(ledger.target_stack(input), None);
    ledger.apply(&InventoryEvent::Close(ContainerCloseEvent {
        container: ContainerIdentity::window(5),
        window_type: protocol::WINDOW_TYPE_ANVIL,
        server_initiated: false,
    }));
    ledger.apply(&open_window(protocol::WINDOW_TYPE_ANVIL));
    assert_eq!(ledger.target_stack(input), None);
}
