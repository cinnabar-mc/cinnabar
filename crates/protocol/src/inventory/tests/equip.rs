use bedrock_protocol_1_26_70::{packets::UpdateEquip, wire};

use crate::{HorseEquipment, InventoryEvent, Packet, WorldEvent, into_world_event};

/// Decodes an equip packet whose rules name `slots`; `None` leaves the number out.
fn equipment(slots: &[Option<i32>]) -> HorseEquipment {
    let mut root = vec![10, 0, 9, 5];
    root.extend(b"slots");
    root.extend([10, slots.len() as u8 * 2]);
    for slot in slots {
        if let Some(slot) = slot {
            root.extend([3, 10]);
            root.extend(b"slotNumber");
            root.push(*slot as u8 * 2);
        }
        root.push(0);
    }
    root.push(0);
    let packet = Packet::new(UpdateEquip {
        container_id: wire::U8(7),
        type_: wire::U8(crate::WINDOW_TYPE_HORSE as u8),
        // The native handler never reads the size.
        size: wire::ZigZag32(99),
        data: wire::NetworkNbt(root.into()),
        ..Default::default()
    });
    match into_world_event(packet, 0).unwrap() {
        Some(WorldEvent::Inventory(InventoryEvent::Equip {
            container,
            equipment,
            ..
        })) => {
            assert_eq!(container.window_id, Some(7));
            equipment
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn rule_count_places_the_mount_storage() {
    assert_eq!(equipment(&[]), HorseEquipment::None);
    assert_eq!(equipment(&[Some(0)]), HorseEquipment::One { role: 0 });
    assert_eq!(equipment(&[None]), HorseEquipment::One { role: 0 });
    // A llama's only rule names slot 1.
    assert_eq!(equipment(&[Some(1)]), HorseEquipment::One { role: 1 });
    assert_eq!(equipment(&[Some(0), Some(1)]), HorseEquipment::Two);
}
