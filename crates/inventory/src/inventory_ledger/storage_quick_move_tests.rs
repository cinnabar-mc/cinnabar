//! Shift-click routing between chest slots, the hotbar and the main inventory.

use super::*;

#[test]
fn chest_return_names_the_remainder_after_each_partial_merge() {
    let mut ledger = chest(
        &[(5, stack(6, 10, 62)), (11, stack(6, 11, 61))],
        stack(6, 100, 10),
    );
    let request = ledger
        .begin_quick_move(InventoryTarget::Storage(2))
        .unwrap();
    let actions = &ledger.newest_request().unwrap().actions;
    let mut source_count = 10;
    for (source_id, (index, action)) in (100..).zip(actions.iter().enumerate()) {
        let StackRequestAction::Place { amount, source, .. } = action else {
            panic!("expected a transfer");
        };
        // A server assigns a new stack ID when the first transfer changes its count.
        let resolved = if index != 0 && source.stack_network_id == request {
            source_id
        } else {
            source.stack_network_id
        };
        assert_eq!(resolved, source_id, "transfer {index} names a stale source");
        assert!(u16::from(*amount) <= source_count);
        source_count -= u16::from(*amount);
    }
    assert_eq!(source_count, 0);
    let (_, requests) = ledger.pending_batch().unwrap().unwrap();
    assert_eq!(requests, 1);
    assert!(ledger.mark_transport_enqueued(10));
    ledger.begin_world_drop(0, Some(1)).unwrap();
    let (drop, _) = ledger.pending_batch().unwrap().unwrap();
    let drop = protocol::test_support::transactions::observe_transaction(&drop).unwrap();
    assert_eq!(drop.actions[0].from_item.count, 5);
    assert_eq!(drop.actions[0].to_item.count, 4);
    assert_eq!(drop.actions[1].to_item.count, 1);
}

/// Opens a chest with an identified source stack and known player slots.
fn chest(slots: &[(usize, NetworkItemStack)], source: NetworkItemStack) -> PlayerInventoryLedger {
    let mut storage = vec![NetworkItemStack::default(); SMALL_STORAGE_SLOT_COUNT];
    storage[2] = source;
    chest_with_contents(slots, storage)
}

/// Opens a chest-style menu with confirmed player and storage contents.
fn chest_with_contents(
    slots: &[(usize, NetworkItemStack)],
    storage: Vec<NetworkItemStack>,
) -> PlayerInventoryLedger {
    let mut ledger = known_ledger(slots);
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(7),
        window_type: GENERIC_STORAGE_WINDOW_TYPE,
        position: [1, 64, 1],
        runtime_entity_id: -1,
    }));
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity {
            window_id: Some(7),
            slot_type: Some(CONTAINER_NAME_LEVEL_ENTITY),
            dynamic_id: None,
        },
        slots: storage.into(),
        storage_item: NetworkItemStack::default(),
    }));
    ledger
}

#[test]
fn full_shop_quick_move_stays_between_hotbar_and_main_inventory() {
    check_full_shop_quick_move(chest_with_contents);
}

#[test]
fn full_virtual_shop_quick_move_stays_between_hotbar_and_main_inventory() {
    check_full_shop_quick_move(|slots, shop| {
        let mut ledger = known_ledger(slots);
        ledger.apply(&InventoryEvent::VirtualOpen(
            protocol::VirtualContainerOpenEvent {
                container: ContainerIdentity::window(7),
                session_id: 1,
                title: "Shop".into(),
                slots: shop.into(),
            },
        ));
        ledger
    });
}

/// Checks both transfer directions and the request sent while the shop is full.
fn check_full_shop_quick_move(
    open_shop: impl Fn(&[(usize, NetworkItemStack)], Vec<NetworkItemStack>) -> PlayerInventoryLedger,
) {
    let main = protocol::HOTBAR_SLOT_COUNT;
    for (from, to) in [(0, main), (main, 0)] {
        let mut shop: Vec<_> = (0..SMALL_STORAGE_SLOT_COUNT)
            .map(|slot| stack(8, 100 + slot as i32, 1))
            .collect();
        shop[0] = stack(6, 100, 64);
        let mut ledger = open_shop(&[(usize::from(from), stack(6, 10, 3))], shop.clone());

        ledger
            .begin_quick_move(InventoryTarget::Player(from))
            .unwrap();

        let request = ledger.newest_request().unwrap();
        let [
            StackRequestAction::Place {
                source,
                destination,
                amount: 3,
            },
        ] = request.actions.as_slice()
        else {
            panic!("expected a single player transfer");
        };
        assert_eq!(source.container, StackRequestContainer::PlayerInventory);
        assert_eq!(
            destination.container,
            StackRequestContainer::PlayerInventory
        );
        assert_eq!((source.slot, destination.slot), (from.into(), to.into()));
        assert!(ledger.displayed_stack(from).is_none());
        assert_eq!(ledger.displayed_stack(to).unwrap().count, 3);
        for (slot, item) in shop.iter().enumerate() {
            assert_eq!(ledger.storage_stack(slot as u16), Some(item));
        }
    }
}

#[test]
fn quick_move_prefers_chest_space_over_a_partial_player_stack() {
    let main = protocol::HOTBAR_SLOT_COUNT;
    let mut ledger = chest(
        &[(0, stack(6, 10, 3)), (main.into(), stack(6, 11, 60))],
        stack(6, 100, 63),
    );
    ledger.begin_quick_move(InventoryTarget::Player(0)).unwrap();
    assert!(ledger.displayed_stack(0).is_none());
    assert_eq!(ledger.storage_stack(2).unwrap().count, 64);
    assert_eq!(ledger.storage_stack(0).unwrap().count, 2);
    assert_eq!(ledger.displayed_stack(main).unwrap().count, 60);
}

#[test]
fn full_shop_quick_move_needs_room_in_the_other_player_section() {
    let slots: Vec<_> = (0..PLAYER_INVENTORY_SLOT_COUNT)
        .map(|slot| (slot, stack(6, 10 + slot as i32, 64)))
        .collect();
    let mut ledger = chest_with_contents(&slots, vec![stack(8, 100, 1); SMALL_STORAGE_SLOT_COUNT]);
    assert_eq!(
        ledger.begin_quick_move(InventoryTarget::Player(0)),
        Err(InventoryGestureError::InvalidRequest)
    );
    assert!(ledger.newest_request().is_none());
    assert_eq!(ledger.displayed_stack(0), Some(&slots[0].1));
}

/// Reads the actual ordered request amounts and destination slots.
fn placements(ledger: &PlayerInventoryLedger) -> Vec<(u8, u8)> {
    ledger
        .newest_request()
        .unwrap()
        .actions
        .iter()
        .enumerate()
        .map(|(index, action)| {
            let StackRequestAction::Place {
                amount,
                source,
                destination,
            } = action
            else {
                panic!("quick moves place directly without using the cursor");
            };
            assert_eq!(
                source.container,
                StackRequestContainer::LevelEntity { dynamic_id: None }
            );
            assert_eq!(source.slot, 2);
            assert_eq!(
                source.stack_network_id,
                if index == 0 {
                    100
                } else {
                    ledger.newest_request().unwrap().request_id
                }
            );
            assert_eq!(
                destination.container,
                StackRequestContainer::PlayerInventory
            );
            (*amount, u8::try_from(destination.slot).unwrap())
        })
        .collect()
}

#[test]
fn double_click_gather_fills_chest_without_consuming_cursor() {
    let mut ledger = known_ledger(&[(1, stack(6, 11, 20)), (2, stack(6, 12, 64))]);
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(7),
        window_type: GENERIC_STORAGE_WINDOW_TYPE,
        position: [1, 64, 1],
        runtime_entity_id: -1,
    }));
    let mut storage = vec![NetworkItemStack::default(); SMALL_STORAGE_SLOT_COUNT];
    storage[0] = stack(6, 100, 60);
    let mut incompatible = stack(6, 101, 64);
    incompatible.metadata = 1;
    storage[1] = incompatible.clone();
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity {
            window_id: Some(7),
            slot_type: Some(CONTAINER_NAME_LEVEL_ENTITY),
            dynamic_id: None,
        },
        slots: storage.into(),
        storage_item: NetworkItemStack::default(),
    }));
    ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
        identity: protocol::SlotIdentity {
            container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
            slot: 0,
        },
        stack: stack(6, 50, 20),
        storage_item: None,
    }));

    ledger
        .begin_gather_to_storage(InventoryTarget::Player(0))
        .unwrap();

    assert_eq!(ledger.cursor_stack().unwrap().count, 20);
    assert_eq!(ledger.displayed_stack(1), None);
    assert_eq!(ledger.displayed_stack(2), None);
    assert_eq!(ledger.storage_stack(0).unwrap().count, 64);
    assert_eq!(ledger.storage_stack(1), Some(&incompatible));
    assert_eq!(ledger.storage_stack(2).unwrap().count, 16);
    assert_eq!(ledger.storage_stack(3).unwrap().count, 64);
    assert_eq!(ledger.storage_stack(4), None);
}

#[test]
fn double_click_gather_returns_to_player_without_consuming_cursor() {
    let mut incompatible = stack(6, 101, 64);
    incompatible.metadata = 1;
    let mut ledger = known_ledger(&[(0, stack(6, 11, 60)), (1, incompatible.clone())]);
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(7),
        window_type: GENERIC_STORAGE_WINDOW_TYPE,
        position: [1, 64, 1],
        runtime_entity_id: -1,
    }));
    let mut storage = vec![NetworkItemStack::default(); SMALL_STORAGE_SLOT_COUNT];
    storage[0] = stack(6, 100, 20);
    storage[1] = stack(6, 102, 64);
    storage[2] = incompatible.clone();
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity {
            window_id: Some(7),
            slot_type: Some(CONTAINER_NAME_LEVEL_ENTITY),
            dynamic_id: None,
        },
        slots: storage.into(),
        storage_item: NetworkItemStack::default(),
    }));
    ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
        identity: protocol::SlotIdentity {
            container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
            slot: 0,
        },
        stack: stack(8, 50, 1),
        storage_item: None,
    }));

    ledger
        .begin_gather_to_player(InventoryTarget::Storage(0))
        .unwrap();

    assert_eq!(ledger.cursor_stack().unwrap().network_id, 8);
    assert_eq!(ledger.storage_stack(0), None);
    assert_eq!(ledger.storage_stack(1), None);
    assert_eq!(ledger.storage_stack(2), Some(&incompatible));
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 64);
    assert_eq!(ledger.displayed_stack(1), Some(&incompatible));
    assert_eq!(ledger.displayed_stack(2).unwrap().count, 16);
    assert_eq!(ledger.displayed_stack(3).unwrap().count, 64);
}

#[test]
fn double_click_return_stacks_after_initial_shift_move() {
    let mut ledger = known_ledger(&[(0, stack(6, 11, 60))]);
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(7),
        window_type: GENERIC_STORAGE_WINDOW_TYPE,
        position: [1, 64, 1],
        runtime_entity_id: -1,
    }));
    let mut storage = vec![NetworkItemStack::default(); SMALL_STORAGE_SLOT_COUNT];
    storage[0] = stack(6, 100, 20);
    storage[1] = stack(6, 102, 64);
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity {
            window_id: Some(7),
            slot_type: Some(CONTAINER_NAME_LEVEL_ENTITY),
            dynamic_id: None,
        },
        slots: storage.into(),
        storage_item: NetworkItemStack::default(),
    }));
    ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
        identity: protocol::SlotIdentity {
            container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
            slot: 0,
        },
        stack: stack(8, 50, 1),
        storage_item: None,
    }));

    ledger
        .begin_quick_move(InventoryTarget::Storage(0))
        .unwrap();
    ledger
        .begin_gather_to_player_with_focus(InventoryTarget::Storage(0), Some(stack(6, 100, 20)))
        .unwrap();

    assert_eq!(ledger.cursor_stack().unwrap().network_id, 8);
    assert_eq!(ledger.storage_stack(0), None);
    assert_eq!(ledger.storage_stack(1), None);
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 64);
    assert_eq!(ledger.displayed_stack(1).unwrap().count, 64);
    assert_eq!(ledger.displayed_stack(2).unwrap().count, 16);
}

#[test]
fn double_click_return_fills_an_empty_slot_before_using_another() {
    let mut ledger = known_ledger(&[]);
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(7),
        window_type: GENERIC_STORAGE_WINDOW_TYPE,
        position: [1, 64, 1],
        runtime_entity_id: -1,
    }));
    let mut storage = vec![NetworkItemStack::default(); SMALL_STORAGE_SLOT_COUNT];
    storage[0] = stack(6, 100, 20);
    storage[1] = stack(6, 102, 64);
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity {
            window_id: Some(7),
            slot_type: Some(CONTAINER_NAME_LEVEL_ENTITY),
            dynamic_id: None,
        },
        slots: storage.into(),
        storage_item: NetworkItemStack::default(),
    }));
    ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
        identity: protocol::SlotIdentity {
            container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
            slot: 0,
        },
        stack: stack(8, 50, 1),
        storage_item: None,
    }));

    ledger
        .begin_quick_move(InventoryTarget::Storage(0))
        .unwrap();
    ledger
        .begin_gather_to_player_with_focus(InventoryTarget::Storage(0), Some(stack(6, 100, 20)))
        .unwrap();

    assert_eq!(ledger.displayed_stack(0).unwrap().count, 64);
    assert_eq!(ledger.displayed_stack(1).unwrap().count, 20);
    assert_eq!(ledger.displayed_stack(2), None);
}

#[test]
fn double_click_gather_requires_a_cursor_item() {
    let mut ledger = known_ledger(&[(0, stack(6, 11, 20))]);
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(7),
        window_type: GENERIC_STORAGE_WINDOW_TYPE,
        position: [1, 64, 1],
        runtime_entity_id: -1,
    }));
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity {
            window_id: Some(7),
            slot_type: Some(CONTAINER_NAME_LEVEL_ENTITY),
            dynamic_id: None,
        },
        slots: vec![NetworkItemStack::default(); SMALL_STORAGE_SLOT_COUNT].into(),
        storage_item: NetworkItemStack::default(),
    }));

    assert_eq!(
        ledger.begin_gather_to_storage(InventoryTarget::Player(0)),
        Err(InventoryGestureError::EmptyGesture)
    );
    assert_eq!(
        ledger.begin_gather_to_player(InventoryTarget::Storage(0)),
        Err(InventoryGestureError::EmptyGesture)
    );
    assert!(ledger.newest_request().is_none());
}

#[test]
fn double_click_gather_uses_the_clicked_item_as_focus() {
    let mut ledger = known_ledger(&[(0, stack(6, 11, 20)), (1, stack(6, 12, 64))]);
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(7),
        window_type: GENERIC_STORAGE_WINDOW_TYPE,
        position: [1, 64, 1],
        runtime_entity_id: -1,
    }));
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity {
            window_id: Some(7),
            slot_type: Some(CONTAINER_NAME_LEVEL_ENTITY),
            dynamic_id: None,
        },
        slots: vec![NetworkItemStack::default(); SMALL_STORAGE_SLOT_COUNT].into(),
        storage_item: NetworkItemStack::default(),
    }));
    ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
        identity: protocol::SlotIdentity {
            container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
            slot: 0,
        },
        stack: stack(8, 50, 1),
        storage_item: None,
    }));

    ledger
        .begin_gather_to_storage_with_focus(InventoryTarget::Player(0), Some(stack(6, 11, 20)))
        .unwrap();

    assert_eq!(ledger.cursor_stack().unwrap().network_id, 8);
    assert_eq!(ledger.storage_stack(0).unwrap().network_id, 6);
    assert_eq!(ledger.storage_stack(0).unwrap().count, 20);
    assert_eq!(ledger.storage_stack(1).unwrap().network_id, 6);
    assert_eq!(ledger.storage_stack(1).unwrap().count, 64);
}

#[test]
fn chest_return_fills_first_available_hotbar_cell() {
    let mut ledger = chest(
        &[
            (0, stack(8, 10, 1)),
            (1, stack(8, 11, 1)),
            (2, stack(8, 12, 1)),
        ],
        stack(6, 100, 10),
    );
    ledger
        .begin_quick_move(InventoryTarget::Storage(2))
        .unwrap();
    assert_eq!(placements(&ledger), [(10, 3)]);
    assert_eq!(ledger.displayed_stack(3).unwrap().count, 10);
    assert!(
        ledger
            .displayed_stack(protocol::HOTBAR_SLOT_COUNT)
            .is_none()
    );
    assert!(ledger.storage_stack(2).is_none());
    assert!(ledger.cursor_stack().is_none());
    assert!(ledger.pending_batch().unwrap().is_some());
}

#[test]
fn chest_return_merges_across_both_sections_before_using_empty_hotbar() {
    let main = protocol::HOTBAR_SLOT_COUNT + 2;
    let mut ledger = chest(
        &[(5, stack(6, 10, 62)), (main.into(), stack(6, 11, 61))],
        stack(6, 100, 10),
    );
    ledger
        .begin_quick_move(InventoryTarget::Storage(2))
        .unwrap();
    assert_eq!(placements(&ledger), [(2, 5), (3, main), (5, 0)]);
    assert_eq!(ledger.displayed_stack(5).unwrap().count, 64);
    assert_eq!(ledger.displayed_stack(main).unwrap().count, 64);
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 5);
}

/// Identical stacks may share one server ID. Taking one from a chest must still fill the stack the
/// player holds, not a new slot.
#[test]
fn chest_return_merges_stacks_sharing_a_server_id() {
    let mut ledger = chest(&[(4, stack(6, 100, 2))], stack(6, 100, 1));
    ledger
        .begin_quick_move(InventoryTarget::Storage(2))
        .unwrap();
    assert_eq!(placements(&ledger), [(1, 4)]);
    assert_eq!(ledger.displayed_stack(4).unwrap().count, 3);
    assert!(ledger.displayed_stack(0).is_none());
    assert!(ledger.storage_stack(2).is_none());
}

/// Differently facing blocks of one item must fill the partial stack, not a new slot.
#[test]
fn chest_return_merges_blocks_with_different_runtime_ids() {
    let facing = |block_runtime_id, stack_network_id, count| NetworkItemStack {
        block_runtime_id,
        ..stack(6, stack_network_id, count)
    };
    let mut ledger = chest(&[(11, facing(4321, 11, 60))], facing(4322, 100, 10));
    ledger
        .begin_quick_move(InventoryTarget::Storage(2))
        .unwrap();
    assert_eq!(placements(&ledger), [(4, 11), (6, 0)]);
    let merged = ledger.displayed_stack(11).unwrap();
    assert_eq!((merged.count, merged.block_runtime_id), (64, 4321));
    let remainder = ledger.displayed_stack(0).unwrap();
    assert_eq!((remainder.count, remainder.block_runtime_id), (6, 4322));
}

/// A named but empty definition must not hide a component-based item's stack capacity.
#[test]
fn chest_return_merges_arrows_with_a_named_empty_definition() {
    const ARROW: i16 = 303;
    let arrows = |stack_network_id, count| stack(ARROW.into(), stack_network_id, count);
    let mut ledger = chest(&[(11, arrows(11, 60))], arrows(100, 10));
    let registry =
        protocol::test_support::items::named_empty_item_registry("minecraft:arrow", ARROW, true);
    assert!(registry.entries[0].component_based);
    ledger.apply_registry(&registry);
    ledger
        .begin_quick_move(InventoryTarget::Storage(2))
        .unwrap();
    assert_eq!(placements(&ledger), [(4, 11), (6, 0)]);
    assert_eq!(ledger.displayed_stack(11).unwrap().count, 64);
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 6);
}

#[test]
fn chest_return_skips_ineligible_merges_before_placing_in_hotbar() {
    let mut named = stack(6, 11, 60);
    named.metadata = 1;
    let mut ledger = chest(&[(0, stack(6, 10, 60)), (1, named)], stack(6, 100, 10));
    ledger.set_confirmed_overlay(
        Cell::Inventory(0),
        StackResponseOverlay {
            custom_name: Some(Arc::from("Named apple")),
            ..Default::default()
        },
    );
    ledger
        .begin_quick_move(InventoryTarget::Storage(2))
        .unwrap();
    assert_eq!(placements(&ledger), [(10, 2)]);
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 60);
    assert_eq!(ledger.displayed_stack(1).unwrap().count, 60);
}

#[test]
fn chest_return_traverses_hotbar_then_main_and_splits_at_capacity() {
    let last_hotbar = protocol::HOTBAR_SLOT_COUNT - 1;
    let first_main = protocol::HOTBAR_SLOT_COUNT;
    let occupied: Vec<_> = (0..last_hotbar)
        .map(|slot| (usize::from(slot), stack(8, 10 + i32::from(slot), 1)))
        .collect();
    let mut ledger = chest(&occupied, stack(6, 100, 130));
    ledger
        .begin_quick_move(InventoryTarget::Storage(2))
        .unwrap();
    assert_eq!(
        placements(&ledger),
        [(64, last_hotbar), (64, first_main), (2, first_main + 1)]
    );
    assert!(ledger.storage_stack(2).is_none());
}

#[test]
fn chest_return_with_full_hotbar_uses_first_available_main_cell() {
    let first_main = protocol::HOTBAR_SLOT_COUNT;
    let occupied: Vec<_> = (0..=first_main)
        .map(|slot| (usize::from(slot), stack(8, 10 + i32::from(slot), 1)))
        .collect();
    let mut ledger = chest(&occupied, stack(6, 100, 10));
    ledger
        .begin_quick_move(InventoryTarget::Storage(2))
        .unwrap();
    assert_eq!(placements(&ledger), [(10, first_main + 1)]);
}

#[test]
fn chest_return_keeps_unplaced_remainder_when_player_inventory_is_full() {
    let occupied: Vec<_> = (0..protocol::PLAYER_INVENTORY_SLOTS)
        .map(|slot| (usize::from(slot), stack(6, 10 + i32::from(slot), 64)))
        .collect();
    let mut ledger = chest(&occupied, stack(6, 100, 10));
    assert_eq!(
        ledger.begin_quick_move(InventoryTarget::Storage(2)),
        Err(InventoryGestureError::InvalidRequest)
    );
    assert_eq!(ledger.pending_request_count(), 0);
    assert_eq!(ledger.storage_stack(2), Some(&stack(6, 100, 10)));
    ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
        identity: protocol::SlotIdentity {
            container: ContainerIdentity::window(0),
            slot: 4,
        },
        stack: stack(6, 14, 62),
        storage_item: None,
    }));
    ledger
        .begin_quick_move(InventoryTarget::Storage(2))
        .unwrap();
    assert_eq!(placements(&ledger), [(2, 4)]);
    assert_eq!(ledger.storage_stack(2).unwrap().count, 8);
}

#[test]
fn rejected_chest_return_restores_merges_empty_cells_and_source() {
    let main = protocol::HOTBAR_SLOT_COUNT;
    let before = [(5, stack(6, 10, 62)), (usize::from(main), stack(6, 11, 61))];
    let source = stack(6, 100, 130);
    let mut ledger = chest(&before, source.clone());
    let request = ledger
        .begin_quick_move(InventoryTarget::Storage(2))
        .unwrap();
    assert_eq!(placements(&ledger), [(2, 5), (3, main), (64, 0), (61, 1)]);
    assert!(ledger.mark_transport_enqueued(10));
    ledger.apply(&InventoryEvent::Response(
        protocol::ItemStackResponseEvent {
            responses: Arc::from([protocol::StackResponse {
                status: protocol::StackResponseStatus::Rejected,
                request_id: request,
                containers: Arc::from([]),
            }]),
        },
    ));
    for (slot, expected) in before {
        assert_eq!(ledger.displayed_stack(slot as u8), Some(&expected));
    }
    assert!(ledger.displayed_stack(0).is_none());
    assert!(ledger.displayed_stack(1).is_none());
    assert_eq!(ledger.storage_stack(2), Some(&source));
    assert_eq!(ledger.pending_request_count(), 0);
    assert!(ledger.cursor_stack().is_none());
}

#[test]
fn double_click_gather_includes_high_server_menu_slots() {
    let mut ledger = chest(&[], stack(6, 100, 20));
    let mut storage = vec![NetworkItemStack::default(); 301];
    storage[300] = stack(6, 101, 20);
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity {
            window_id: Some(7),
            slot_type: Some(CONTAINER_NAME_LEVEL_ENTITY),
            dynamic_id: None,
        },
        slots: storage.into(),
        storage_item: NetworkItemStack::default(),
    }));
    ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
        identity: protocol::SlotIdentity {
            container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
            slot: 0,
        },
        stack: stack(8, 50, 1),
        storage_item: None,
    }));
    ledger
        .begin_gather_to_player(InventoryTarget::Storage(300))
        .unwrap();
    assert!(ledger.storage_stack(300).is_none());
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 20);
    assert_eq!(ledger.cursor_stack().unwrap().network_id, 8);
}

#[test]
fn double_click_gather_skips_destinations_waiting_for_stack_identity() {
    let mut ledger = chest(&[(0, stack(6, 11, 20))], stack(6, 0, 60));
    ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
        identity: protocol::SlotIdentity {
            container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
            slot: 0,
        },
        stack: stack(8, 50, 1),
        storage_item: None,
    }));
    ledger
        .begin_gather_to_storage(InventoryTarget::Player(0))
        .unwrap();
    assert_eq!(ledger.storage_stack(2).unwrap().count, 60);
    assert_eq!(ledger.storage_stack(0).unwrap().count, 20);
    assert_eq!(ledger.cursor_stack().unwrap().network_id, 8);
}
