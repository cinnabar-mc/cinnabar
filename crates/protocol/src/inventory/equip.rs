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
#[path = "tests/equip.rs"]
mod tests;
