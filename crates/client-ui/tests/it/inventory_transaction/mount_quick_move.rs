use std::sync::Arc;

use assets::entity::mount::{MountBody, MountEquipment, MountSlots};
use inventory::inventory_ledger::InventoryTarget;
use protocol::{
    ContainerIdentity, ContainerOpenEvent, HorseEquipment, InventoryAuthority,
    InventoryContentEvent, InventoryEvent, ItemRegistryEntry, ItemRegistryEvent,
    ItemRegistryVersion, NetworkItemStack, WINDOW_TYPE_HORSE,
};

use client_ui::ui_runtime::UiRuntime;
use client_ui::ui_runtime::inventory_drag::PointerAction;
use ui_screens::container_actions::InventoryCellHit;

/// Opens a mount window with one known player stack and empty storage cells.
fn fixture(identifier: &str) -> (player_state::PlayerState, UiRuntime) {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    let ledger = runtime.inventory_ledger_mut(&mut player);
    ledger.apply(&InventoryEvent::Authority(InventoryAuthority::Server));
    ledger.apply_registry(&ItemRegistryEvent {
        entries: Arc::from([ItemRegistryEntry {
            components: None,
            identifier: Arc::from(identifier),
            network_id: 1,
            component_based: false,
            version: ItemRegistryVersion::None,
            component_digest: [0; 32],
            negotiated_max_stack_size: Some(64),
            canonical_empty_component_data: true,
            item_tags: Arc::from([]),
        }]),
    });
    let mut slots = vec![NetworkItemStack::empty(); usize::from(protocol::PLAYER_INVENTORY_SLOTS)];
    slots[0] = NetworkItemStack {
        network_id: 1,
        stack_network_id: 10,
        count: 1,
        ..NetworkItemStack::empty()
    };
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: slots.into(),
        storage_item: NetworkItemStack::empty(),
    }));
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(4),
        window_type: WINDOW_TYPE_HORSE,
        position: [0, 64, 0],
        runtime_entity_id: 42,
    }));
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(4),
        slots: vec![NetworkItemStack::empty(); 5].into(),
        storage_item: NetworkItemStack::empty(),
    }));
    (player, runtime)
}

#[test]
fn mount_quick_move_uses_admitted_equipment_slots() {
    let saddle_only = MountSlots {
        saddle: true,
        body: MountBody::None,
    };
    let body_only = MountSlots {
        saddle: false,
        body: MountBody::Carpet,
    };
    for equipment in [
        MountEquipment::Unresolved,
        MountEquipment::NotEquippable,
        MountEquipment::Equippable(saddle_only),
        MountEquipment::Provisional(body_only),
    ] {
        for (identifier, destination) in [
            ("minecraft:saddle", 0),
            ("minecraft:red_carpet", 1),
            ("minecraft:iron_horse_armor", 1),
            ("minecraft:apple", 2),
        ] {
            let (mut player, mut runtime) = fixture(identifier);
            runtime.screen_state_mut().mount_equipment = equipment;
            runtime.perform_pointer_action(
                &mut player,
                PointerAction::QuickMove(InventoryCellHit::Player(0)),
            );
            let ledger = runtime.inventory_ledger(&player);
            assert!(ledger.target_stack(InventoryTarget::Player(0)).is_none());
            let allowed = equipment.permits_inventory_slot(destination);
            assert_eq!(
                ledger
                    .target_stack(InventoryTarget::Storage(destination))
                    .is_some(),
                allowed,
                "{equipment:?}: {identifier}",
            );
            assert_eq!(ledger.displayed_stack(9).is_some(), !allowed);
            assert_eq!(ledger.pending_request_count(), 1);
        }
    }
}

#[test]
fn mount_quick_move_returns_storage_items_to_the_player() {
    let (mut player, mut runtime) = fixture("minecraft:apple");
    let mut held = runtime
        .inventory_ledger(&player)
        .displayed_stack(0)
        .unwrap()
        .clone();
    held.stack_network_id = 20;
    let mut cells = vec![NetworkItemStack::empty(); 5];
    cells[2] = held;
    runtime
        .inventory_ledger_mut(&mut player)
        .apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(4),
            slots: cells.into(),
            storage_item: NetworkItemStack::empty(),
        }));
    assert!(
        runtime
            .inventory_ledger(&player)
            .target_stack(InventoryTarget::Storage(2))
            .is_some()
    );
    runtime.perform_pointer_action(
        &mut player,
        PointerAction::QuickMove(InventoryCellHit::Storage(2)),
    );
    let ledger = runtime.inventory_ledger(&player);
    assert!(ledger.target_stack(InventoryTarget::Storage(2)).is_none());
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 2);
    assert!(ledger.displayed_stack(9).is_none());
    assert_eq!(ledger.pending_request_count(), 1);
}

/// Replaces the fixture's window with one `UpdateEquip` opened, holding `cells` empty cells.
fn equip_fixture(
    identifier: &str,
    equipment: HorseEquipment,
    cells: usize,
) -> (player_state::PlayerState, UiRuntime) {
    let (mut player, mut runtime) = fixture(identifier);
    let ledger = runtime.inventory_ledger_mut(&mut player);
    ledger.apply(&InventoryEvent::Equip {
        container: ContainerIdentity::window(5),
        actor_unique_id: 43,
        equipment,
    });
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(5),
        slots: vec![NetworkItemStack::empty(); cells].into(),
        storage_item: NetworkItemStack::empty(),
    }));
    assert!(ledger.storage_inventory_desired_open());
    assert_eq!(ledger.window_actor(), Some(43));
    assert_eq!(ledger.storage_slot_count(), Some(cells));
    (player, runtime)
}

#[test]
fn equip_window_quick_moves_follow_its_rules_and_chest() {
    let donkey = HorseEquipment::One { role: 0 };
    let llama = HorseEquipment::One { role: 1 };
    for (identifier, equipment, cells, chest, destination) in [
        // The nine-cell server menu has no equipment: storage starts at cell 0.
        ("minecraft:apple", HorseEquipment::None, 9, 9, Some(0)),
        ("minecraft:saddle", HorseEquipment::None, 9, 9, Some(0)),
        ("minecraft:saddle", donkey, 16, 15, Some(0)),
        ("minecraft:apple", donkey, 16, 15, Some(1)),
        // A tamed donkey without a chest still sends sixteen cells.
        ("minecraft:saddle", donkey, 16, 0, Some(0)),
        ("minecraft:apple", donkey, 16, 0, None),
        ("minecraft:red_carpet", llama, 16, 3, Some(0)),
        ("minecraft:apple", llama, 16, 3, Some(1)),
    ] {
        let (mut player, mut runtime) = equip_fixture(identifier, equipment, cells);
        runtime.screen_state_mut().mount_chest = Some(chest);
        runtime.perform_pointer_action(
            &mut player,
            PointerAction::QuickMove(InventoryCellHit::Player(0)),
        );
        let ledger = runtime.inventory_ledger(&player);
        let moved = (0..cells as u16).find(|cell| {
            ledger
                .target_stack(InventoryTarget::Storage(*cell))
                .is_some()
        });
        assert_eq!(moved, destination, "{identifier}: {equipment:?}, {chest}");
        assert_eq!(ledger.displayed_stack(9).is_some(), destination.is_none());
    }
}

#[test]
fn mount_quick_move_respects_the_last_visible_llama_chest_cell() {
    for (occupied, chest_has_room) in [(2, true), (3, false)] {
        let (mut player, mut runtime) =
            equip_fixture("minecraft:apple", HorseEquipment::One { role: 1 }, 16);
        runtime.screen_state_mut().mount_chest = Some(3);
        let ledger = runtime.inventory_ledger_mut(&mut player);
        let mut full = ledger.displayed_stack(0).unwrap().clone();
        full.count = 64;
        let mut slots = vec![NetworkItemStack::empty(); 16];
        for (cell, stack) in slots.iter_mut().enumerate().skip(1).take(occupied) {
            full.stack_network_id = 20 + cell as i32;
            *stack = full.clone();
        }
        ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(5),
            slots: slots.into(),
            storage_item: NetworkItemStack::empty(),
        }));

        runtime.perform_pointer_action(
            &mut player,
            PointerAction::QuickMove(InventoryCellHit::Player(0)),
        );

        let ledger = runtime.inventory_ledger(&player);
        assert_eq!(
            ledger
                .target_stack(InventoryTarget::Storage(3))
                .map(|stack| stack.count),
            if chest_has_room { Some(1) } else { Some(64) },
        );
        assert!(ledger.target_stack(InventoryTarget::Storage(4)).is_none());
        assert_eq!(ledger.displayed_stack(9).is_some(), !chest_has_room);
    }
}
