//! Actor equipment windows, opened by `UpdateEquip` without a `ContainerOpen`.

use bedrock_protocol_1_26_70::packets::UpdateEquip;

use super::{ContainerIdentity, HorseEquipment, InventoryEvent, nbt::Compound, raw_window_id};

/// Reads the equipment rules that place the mount's storage. The packet's size field is
/// unused, as in the native handler.
pub(crate) fn normalize_equip(packet: &UpdateEquip) -> Option<InventoryEvent> {
    let rules = Compound::root(&packet.data.0)?
        .field("slots")
        .and_then(|value| value.compounds())
        .unwrap_or_default();
    let equipment = match rules.as_slice() {
        [] => HorseEquipment::None,
        // A rule without a slot number addresses slot 0.
        [rule] => HorseEquipment::One {
            role: rule
                .field("slotNumber")
                .and_then(|slot| slot.int32())
                .map_or(0, |slot| u8::try_from(slot).unwrap_or(u8::MAX)),
        },
        // shortcut: no mount has more than two rules, add a counted layout if one appears.
        _ => HorseEquipment::Two,
    };
    Some(InventoryEvent::Equip {
        container: ContainerIdentity::window(raw_window_id(packet.container_id.0).ok()?),
        actor_unique_id: packet.entity_unique_id.0,
        equipment,
    })
}

#[cfg(test)]
mod tests {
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
}
