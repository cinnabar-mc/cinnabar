use sha2::{Digest, Sha256};

use super::*;

/// Builds a valid descriptor of the requested size using an unrelated NBT byte array.
fn padded_stack(extra_bytes: usize) -> NetworkItemStack {
    let mut extra = vec![0xff, 0xff, 1, 10, 0, 0, 7];
    let name = b"padding";
    extra.extend_from_slice(&(name.len() as u16).to_le_bytes());
    extra.extend_from_slice(name);
    let padding_bytes = extra_bytes - extra.len() - 4 - 1 - 8;
    extra.extend_from_slice(&(padding_bytes as i32).to_le_bytes());
    extra.resize(extra.len() + padding_bytes, 0);
    extra.extend_from_slice(&[0; 9]);
    let mut item = stack(6, 10, 4);
    item.nbt_digest = Sha256::digest(&extra).into();
    item.extra_data = extra.into();
    protocol::VerifiedNetworkItemStack::try_new(item.clone(), item.nbt_digest).unwrap();
    item
}

/// An edit the item data cannot hold, for its total size or one name's length, still settles the
/// count and stack ID the server stated, and the name and damage still show.
#[test]
fn an_edit_the_item_data_cannot_hold_still_settles_the_stack() {
    let long_name = "N".repeat(70_000);
    for (bytes, name, filtered, damage) in [
        (protocol::MAX_ITEM_NBT_BYTES, "", "", 3),
        (protocol::MAX_ITEM_NBT_BYTES, "New", "", 0),
        (protocol::MAX_ITEM_NBT_BYTES, "New", "Filtered", 3),
        (64, long_name.as_str(), "", 3),
    ] {
        let original = padded_stack(bytes);
        let mut ledger = open_ledger(&[(0, original.clone())]);
        let request = ledger
            .begin_drop(DropSource::Target(InventoryTarget::Player(0)), Some(1))
            .unwrap();
        send_all(&mut ledger);
        let mut reply = correction(CONTAINER_NAME_COMBINED_HOTBAR_AND_INVENTORY, 0, 2, 12);
        let slot = &mut Arc::make_mut(&mut reply.slots)[0];
        slot.custom_name = Arc::from(name);
        slot.filtered_custom_name = Arc::from(filtered);
        slot.durability_correction = damage;
        respond(
            &mut ledger,
            request,
            StackResponseStatus::Accepted,
            vec![reply],
        );

        let retained = ledger.displayed_stack(0).unwrap();
        assert_eq!((retained.count, retained.stack_network_id), (2, 12));
        assert_eq!(retained.extra_data, original.extra_data);
        protocol::VerifiedNetworkItemStack::try_new(retained.clone(), retained.nbt_digest).unwrap();
        let overlay = ledger.presented_slot_overlay(0).unwrap();
        assert_eq!(overlay.custom_name.as_deref().unwrap_or_default(), name);
        assert_eq!(
            overlay.filtered_custom_name.as_deref().unwrap_or_default(),
            filtered
        );
        assert_eq!(overlay.durability_correction, Some(damage as i32));
        assert_eq!(ledger.pending_request_count(), 0);

        ledger.begin_world_drop(0, Some(1)).unwrap();
        let (packet, _) = ledger.pending_batch().unwrap().unwrap();
        let drop = protocol::test_support::transactions::observe_transaction(&packet).unwrap();
        assert_eq!(drop.actions[0].from_item.count, 2);
    }
}

/// Corrections may fill the edit limit exactly and still serialize in a later normal drop.
#[test]
fn response_item_data_at_the_edit_limit_remains_usable() {
    let edit = protocol::ItemNbtEdit {
        damage: Some(3),
        custom_name: Some(Some("New".into())),
        filtered_custom_name: Some(Some("Filtered".into())),
        ..Default::default()
    };
    let probe = padded_stack(64);
    let growth = protocol::edit_item_extra(&probe.extra_data, &edit)
        .unwrap()
        .len()
        - probe.extra_data.len();
    let original = padded_stack(protocol::MAX_ITEM_NBT_BYTES - growth);
    let mut ledger = open_ledger(&[(0, original)]);
    let request = ledger
        .begin_drop(DropSource::Target(InventoryTarget::Player(0)), Some(1))
        .unwrap();
    send_all(&mut ledger);
    let revision = ledger.authoritative_slot_revision(0).unwrap();
    let mut reply = correction(CONTAINER_NAME_COMBINED_HOTBAR_AND_INVENTORY, 0, 2, 12);
    let slot = &mut Arc::make_mut(&mut reply.slots)[0];
    slot.custom_name = Arc::from("New");
    slot.filtered_custom_name = Arc::from("Filtered");
    slot.durability_correction = 3;
    respond(
        &mut ledger,
        request,
        StackResponseStatus::Accepted,
        vec![reply],
    );

    assert_eq!(ledger.authoritative_slot_revision(0), Some(revision + 1));
    let retained = ledger.displayed_stack(0).unwrap();
    assert_eq!(retained.extra_data.len(), protocol::MAX_ITEM_NBT_BYTES);
    assert_eq!((retained.count, retained.stack_network_id), (2, 12));
    assert_eq!(
        protocol::item_custom_name(&retained.extra_data).as_deref(),
        Some("New")
    );
    assert_eq!(
        protocol::item_filtered_custom_name(&retained.extra_data).as_deref(),
        Some("Filtered")
    );
    assert_eq!(
        protocol::item_extra_damage_value(&retained.extra_data),
        Some(3)
    );
    protocol::VerifiedNetworkItemStack::try_new(retained.clone(), retained.nbt_digest).unwrap();
    assert_eq!(ledger.skipped_unknown_containers(), 0);
    ledger.begin_world_drop(0, Some(1)).unwrap();
    assert!(ledger.pending_batch().unwrap().is_some());
}
