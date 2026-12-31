use std::sync::Arc;

use inventory::inventory_ledger::{PLAYER_INVENTORY_SLOT_COUNT, StackResponseOverlay};
use protocol::{
    ActorEffectAction, ActorEffectEvent, ContainerIdentity, InventoryContentEvent, InventoryEvent,
    InventorySlotEvent, NetworkItemStack, SlotIdentity, WorldBootstrap,
};
use sha2::{Digest, Sha256};

use super::*;

const SESSION: u64 = 7;

/// Creates an isolated world for inventory observations.
fn authority() -> WorldAuthority {
    WorldAuthority::new(
        WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        },
        Arc::new(assets::RuntimeAssets::diagnostic()),
        None,
        [0.0; 3],
        None,
    )
}

/// Builds a stack using the negotiated vanilla item identity.
fn stack(identifier: &str, count: u16) -> NetworkItemStack {
    NetworkItemStack {
        network_id: protocol::vanilla_item_registry()
            .iter()
            .find(|entry| entry.identifier.as_ref() == identifier)
            .unwrap()
            .network_id,
        count,
        ..Default::default()
    }
}

/// Wraps fixture slots in a server inventory-content event.
fn content(window: i32, slots: Vec<NetworkItemStack>) -> InventoryEvent {
    InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(window),
        slots: slots.into(),
        storage_item: NetworkItemStack::empty(),
    })
}

/// Attaches a valid retained NBT damage value to the fixture stack.
fn damage(stack: &mut NetworkItemStack, value: u32) {
    // Valid retained little-endian root NBT Damage tag in item user data.
    let mut extra = vec![0xff, 0xff, 1, 10, 0, 0, 3, 6, 0];
    extra.extend_from_slice(b"Damage");
    extra.extend_from_slice(&value.to_le_bytes());
    extra.push(0);
    stack.nbt_digest = Sha256::digest(&extra).into();
    stack.extra_data = extra.into();
}

#[test]
fn snapshots_preserve_unknown_empty_and_present_inventory_and_gear() {
    let authority = authority();
    let mut player = player_state::PlayerState::new(SESSION);
    let ui = UiRuntime::new(SESSION);
    let empty = snapshot(&authority, SESSION, &player, &ui, 0).unwrap();
    assert!(empty.inventory.iter().all(|slot| !slot.known));
    assert!(empty.armor.iter().all(|slot| !slot.known));
    assert!(!empty.offhand.known);
    let mut slots = vec![NetworkItemStack::empty(); PLAYER_INVENTORY_SLOT_COUNT];
    slots[0] = stack("minecraft:arrow", 16);
    slots[9] = stack("minecraft:arrow", 23);
    player.inventory.ledger_mut().apply(&content(0, slots));
    player.inventory.set_local_selected_slot(0);
    player.inventory.ledger_mut().apply(&content(
        protocol::ARMOR_WINDOW_ID,
        vec![
            stack("minecraft:diamond_helmet", 1),
            NetworkItemStack::empty(),
        ],
    ));
    player.inventory.ledger_mut().apply(&content(
        protocol::OFFHAND_WINDOW_ID,
        vec![stack("minecraft:arrow", 8)],
    ));
    let actual = snapshot(&authority, SESSION, &player, &ui, 0).unwrap();
    assert_eq!(actual.selected_slot, Some(0));
    assert!(actual.inventory.iter().all(|slot| slot.known));
    let arrows: u32 = actual
        .inventory
        .iter()
        .filter_map(|slot| slot.item.as_ref())
        .map(|item| u32::from(item.count))
        .sum();
    assert_eq!(arrows, 39);
    assert!(actual.armor[0].item.is_some());
    assert!(actual.armor[1].known && actual.armor[1].item.is_none());
    assert!(!actual.armor[2].known);
    assert_eq!(actual.offhand.item.unwrap().count, 8);
    player.begin_session(SESSION + 1);
    assert!(snapshot(&authority, SESSION, &player, &ui, 0).is_none());
}

#[test]
fn durability_corrections_win_and_custom_or_invalid_data_is_not_invented() {
    let mut authority = authority();
    let mut player = player_state::PlayerState::new(SESSION);
    let mut helmet = stack("minecraft:diamond_helmet", 1);
    damage(&mut helmet, 7);
    let item = project_item(&authority, &helmet, None).unwrap();
    assert_eq!(item.damage, Some(7));
    assert_eq!(
        item.max_durability,
        assets::item::durability::builtin_item_durability("minecraft:diamond_helmet").maximum()
    );
    let corrected = project_item(
        &authority,
        &helmet,
        Some(&StackResponseOverlay {
            durability_correction: Some(11),
            ..Default::default()
        }),
    )
    .unwrap();
    assert_eq!(corrected.damage, Some(11));
    let mut custom = protocol::vanilla_item_registry()
        .iter()
        .find(|entry| entry.network_id == helmet.network_id)
        .unwrap()
        .clone();
    custom.component_based = true;
    assert!(authority.seed_item_registry(protocol::ItemRegistryEvent {
        entries: vec![custom.clone()].into()
    }));
    player
        .inventory
        .ledger_mut()
        .apply_registry(&protocol::ItemRegistryEvent {
            entries: vec![custom].into(),
        });
    assert_eq!(
        project_item(&authority, &helmet, None)
            .unwrap()
            .max_durability,
        None
    );
    helmet.nbt_digest = [0; 32];
    let invalid = project_slot(&authority, PlayerInventorySlot::Present(&helmet), None);
    assert!(!invalid.known);
    assert!(invalid.item.is_none());
}

/// Creates a visible timed effect for the player-state projection.
fn effect(id: i32, duration: i32) -> ActorEffectEvent {
    ActorEffectEvent {
        dimension: 0,
        actor_runtime_id: 1,
        action: ActorEffectAction::Add,
        effect_id: id,
        amplifier: 1,
        particles: true,
        ambient: false,
        duration_ticks: duration,
        tick: 40,
    }
}

#[test]
fn effects_count_down_update_remove_and_keep_infinite_durations() {
    let authority = authority();
    let player = player_state::PlayerState::new(SESSION);
    let mut ui = UiRuntime::new(SESSION);
    ui.apply_local_effect(SESSION, 1, effect(19, -1), 1_000)
        .unwrap();
    ui.apply_local_effect(SESSION, 2, effect(1, 80), 1_000)
        .unwrap();
    let first = snapshot(&authority, SESSION, &player, &ui, 2_000).unwrap();
    assert_eq!(
        first
            .effects
            .iter()
            .map(|effect| effect.effect_id)
            .collect::<Vec<_>>(),
        [1, 19]
    );
    assert_eq!(first.effects[0].remaining_ticks, Some(60));
    assert_eq!(first.effects[0].amplifier, 1);
    assert_eq!(first.effects[1].remaining_ticks, None);
    assert_eq!(
        snapshot(&authority, SESSION, &player, &ui, 5_000)
            .unwrap()
            .effects
            .len(),
        1
    );
    let mut update = effect(1, 200);
    update.action = ActorEffectAction::Update;
    update.amplifier = 2;
    update.tick = 120;
    ui.apply_local_effect(SESSION, 3, update, 5_000).unwrap();
    assert_eq!(
        snapshot(&authority, SESSION, &player, &ui, 5_000)
            .unwrap()
            .effects[0]
            .remaining_ticks,
        Some(200)
    );
    let mut remove = effect(1, 0);
    remove.action = ActorEffectAction::Remove;
    remove.tick = 120;
    ui.apply_local_effect(SESSION, 4, remove, 5_000).unwrap();
    assert_eq!(
        snapshot(&authority, SESSION, &player, &ui, 5_000)
            .unwrap()
            .effects[0]
            .effect_id,
        19
    );
    ui.begin_session(SESSION + 1);
    assert!(snapshot(&authority, SESSION, &player, &ui, 5_000).is_none());
}

#[test]
fn block_classification_uses_retained_identity_and_unknown_names_preserve_counts() {
    let authority = authority();
    let mut block = stack("minecraft:stone", 64);
    block.block_runtime_id = 7;
    assert!(project_item(&authority, &block, None).unwrap().block);
    block.network_id = i32::MAX;
    let unknown = project_item(&authority, &block, None).unwrap();
    assert_eq!(unknown.identifier, None);
    assert_eq!(unknown.count, 64);
    assert_eq!(unknown.max_durability, None);
}

#[test]
fn current_authoritative_empty_replaces_old_gear_and_session_zero_is_absent() {
    let authority = authority();
    let mut player = player_state::PlayerState::new(SESSION);
    let ui = UiRuntime::new(SESSION);
    player.inventory.ledger_mut().apply(&content(
        protocol::ARMOR_WINDOW_ID,
        vec![stack("minecraft:diamond_helmet", 1)],
    ));
    assert!(
        snapshot(&authority, SESSION, &player, &ui, 0)
            .unwrap()
            .armor[0]
            .item
            .is_some()
    );
    player
        .inventory
        .ledger_mut()
        .apply(&InventoryEvent::Slot(InventorySlotEvent {
            identity: SlotIdentity {
                container: ContainerIdentity::window(protocol::ARMOR_WINDOW_ID),
                slot: 0,
            },
            stack: NetworkItemStack::empty(),
            storage_item: None,
        }));
    let actual = snapshot(&authority, SESSION, &player, &ui, 0).unwrap();
    assert!(actual.armor[0].known && actual.armor[0].item.is_none());
    assert!(snapshot(&authority, 0, &player, &ui, 0).is_none());
}

/// Gives a stack a custom name and enchantments the way an anvil edit writes them.
fn detailed(identifier: &str, name: Option<&str>, enchantments: &[(i16, i16)]) -> NetworkItemStack {
    let mut stack = stack(identifier, 1);
    stack.extra_data = protocol::edit_item_extra(
        // A root compound with a Damage tag, then no placeable or breakable block lists.
        &[
            0xff, 0xff, 1, 10, 0, 0, 3, 6, 0, b'D', b'a', b'm', b'a', b'g', b'e', 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0,
        ],
        &protocol::ItemNbtEdit {
            custom_name: name.map(|name| Some(name.to_owned())),
            enchantments: Some(enchantments.to_vec()),
            ..Default::default()
        },
    )
    .unwrap();
    stack.nbt_digest = Sha256::digest(&stack.extra_data).into();
    stack
}

#[test]
fn equipment_details_follow_snapshot_cells_and_are_shared_until_they_change() {
    let authority = authority();
    let mut player = player_state::PlayerState::new(SESSION);
    let ui = UiRuntime::new(SESSION);
    let mut slots = vec![NetworkItemStack::empty(); PLAYER_INVENTORY_SLOT_COUNT];
    slots[0] = stack("minecraft:arrow", 16);
    slots[1] = detailed("minecraft:diamond_sword", Some("§6Excalibur"), &[(9, 5)]);
    slots[35] = detailed("minecraft:diamond_sword", None, &[(17, 3), (12, 300)]);
    let mut corrupt = detailed("minecraft:diamond_sword", Some("Unknown"), &[]);
    corrupt.nbt_digest = [0; 32];
    slots[2] = corrupt;
    // An empty `ench` list, which some servers send only for its glint.
    let mut extra = vec![0xff, 0xff, 1, 10, 0, 0, 9, 4, 0];
    extra.extend_from_slice(b"ench");
    extra.extend_from_slice(&[10, 0, 0, 0, 0, 0]);
    slots[3] = stack("minecraft:arrow", 1);
    slots[3].nbt_digest = Sha256::digest(&extra).into();
    slots[3].extra_data = extra.into();
    player.inventory.ledger_mut().apply(&content(0, slots));
    player.inventory.ledger_mut().apply(&content(
        protocol::ARMOR_WINDOW_ID,
        vec![detailed("minecraft:diamond_helmet", Some("Crown"), &[])],
    ));
    let read = |player: &player_state::PlayerState, previous: Option<&Arc<EquipmentDetails>>| {
        let snapshot = snapshot(&authority, SESSION, player, &ui, 0).unwrap();
        equipment_details(&snapshot, player, &ui, previous)
    };
    let details = read(&player, None);
    assert_eq!((details.session, details.dimension), (SESSION, 0));
    assert_eq!(details.inventory.len(), PLAYER_INVENTORY_SLOT_COUNT);
    assert_eq!(details.armor.len(), ARMOR_SLOT_COUNT);
    assert_eq!(details.inventory[0], None);
    assert_eq!(
        details.inventory[1],
        Some(ItemDetails {
            custom_name: Some("§6Excalibur".into()),
            enchantments: Some(vec![Enchantment { id: 9, level: 5 }]),
        })
    );
    assert_eq!(details.inventory[2], None, "the snapshot cell is unknown");
    assert_eq!(
        details.inventory[3],
        Some(ItemDetails {
            custom_name: None,
            enchantments: Some(Vec::new()),
        })
    );
    assert_eq!(
        details.inventory[35].as_ref().unwrap().enchantments,
        Some(vec![
            Enchantment { id: 17, level: 3 },
            Enchantment { id: 12, level: 255 },
        ])
    );
    assert_eq!(
        details.armor[0],
        Some(ItemDetails {
            custom_name: Some("Crown".into()),
            enchantments: None,
        })
    );
    assert_eq!(details.offhand, None);
    assert!(Arc::ptr_eq(&details, &read(&player, Some(&details))));
    // Same item, count and damage: only the name differs.
    player.inventory.ledger_mut().apply(&content(
        protocol::ARMOR_WINDOW_ID,
        vec![detailed("minecraft:diamond_helmet", Some("Crest"), &[])],
    ));
    let renamed = read(&player, Some(&details));
    assert_eq!(
        renamed.armor[0].as_ref().unwrap().custom_name.as_deref(),
        Some("Crest")
    );
    assert_eq!(renamed.inventory, details.inventory);
}

#[test]
fn stack_details_prefer_corrected_names_and_bound_both_fields() {
    let ui = UiRuntime::new(SESSION);
    let plain = stack("minecraft:arrow", 1);
    assert!(StackDetails::read(&ui, &plain, None).is_none());
    let named = detailed("minecraft:diamond_sword", Some("Old"), &[]);
    let correction = StackResponseOverlay {
        custom_name: Some("New".into()),
        ..Default::default()
    };
    let name = |stack, overlay| {
        let record = StackDetails::read(&ui, stack, overlay).unwrap().to_record();
        record.custom_name.unwrap()
    };
    assert_eq!(name(&named, None), "Old");
    assert_eq!(name(&named, Some(&correction)), "New");
    assert_eq!(name(&plain, Some(&correction)), "New");
    // The limit falls inside the last two-byte character.
    let long = format!("a{}", "é".repeat(mod_api::MAX_ITEM_CUSTOM_NAME_BYTES));
    let many = vec![(1, 1); mod_api::MAX_ITEM_ENCHANTMENTS + 1];
    let stack = detailed("minecraft:diamond_sword", Some(&long), &many);
    let details = StackDetails::read(&ui, &stack, None).unwrap();
    let record = details.to_record();
    let name = record.custom_name.as_deref().unwrap();
    assert_eq!(name.len(), mod_api::MAX_ITEM_CUSTOM_NAME_BYTES - 1);
    assert!(long.starts_with(name));
    assert_eq!(
        record.enchantments.as_ref().unwrap().len(),
        mod_api::MAX_ITEM_ENCHANTMENTS
    );
    assert!(details.matches(&record));
}
