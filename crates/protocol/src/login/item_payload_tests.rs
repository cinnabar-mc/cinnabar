use bedrock_protocol_1_26_70::packets::{
    AddItemActor, AddPlayer, CreativeContent, InventoryContent, InventorySlot, MobArmorEquipment,
    MobEquipment, Packet, PacketId, VirtualContainerOpen,
};
use bedrock_protocol_1_26_70::types::{
    ActorRuntimeID, CreativeItemEntry, CreativeItemNetID,
    NetworkItemInstanceDescriptorSerializedData,
    NetworkItemStackDescriptorSerializedData as ItemStackDescriptor,
};
use bedrock_protocol_1_26_70::wire;
use bytes::{Buf, BufMut, Bytes};

use super::{decode_world_raw_with, skip_semantic_world_error};
use crate::raw_packet::{RawPacket, decode_packet_raw};
use crate::{ActorEvent, InventoryEvent, NetworkItemStack, ProtocolError, WorldEvent};

/// Payloads that sit inside intact framing but hold no readable user data.
const UNREADABLE: [&[u8]; 7] = [
    &[0xff],
    &[5, 0, 1, 2],
    &[0xff, 0xff],
    &[0xff, 0xff, 2, 10, 0, 0, 0],
    &[0xff, 0xff, 1, 10],
    &[0xff, 0xff, 1, 0xff],
    &[0xff, 0xff, 1, 10, 0, 0, 99, 0, 0],
];

fn item(id: i16, user_data: &[u8]) -> ItemStackDescriptor {
    ItemStackDescriptor {
        id: wire::I16LE(id),
        stack_size: wire::U16LE(3),
        aux_value: wire::VarUInt(7),
        net_id_variant: Some(wire::ZigZag32(11)),
        block_runtime_id: wire::VarUInt(13),
        user_data_buffer: Bytes::copy_from_slice(user_data),
    }
}

fn raw(packet: crate::Packet) -> RawPacket {
    let mut batch = crate::encode(&packet).expect("encode packet");
    batch.advance(1);
    decode_packet_raw(&mut batch).expect("raw packet")
}

fn raw_body(id: PacketId, body: &[u8]) -> RawPacket {
    let mut payload = Vec::new();
    wire::Writer::new(&mut payload)
        .write_var_u32(id as u32)
        .unwrap();
    payload.put_slice(body);
    let mut frame = Vec::new();
    wire::Writer::new(&mut frame)
        .write_var_u32(payload.len() as u32)
        .unwrap();
    frame.put_slice(&payload);
    decode_packet_raw(&mut Bytes::from(frame)).expect("raw packet")
}

fn receive(raw: RawPacket) -> Result<Option<WorldEvent>, ProtocolError> {
    decode_world_raw_with(raw, 0, super::decode_test_raw)
}

fn applied(packet: crate::Packet) -> WorldEvent {
    receive(raw(packet))
        .expect("an unreadable item payload must not reject its packet")
        .expect("world event")
}

fn assert_kept_without_user_data(stack: &NetworkItemStack, id: i32, stack_network_id: i32) {
    assert_eq!(stack.network_id, id);
    assert_eq!(stack.count, 3);
    assert_eq!(stack.metadata, 7);
    assert_eq!(stack.block_runtime_id, 13);
    assert_eq!(stack.stack_network_id, stack_network_id);
    assert!(stack.extra_data.is_empty());
    crate::VerifiedNetworkItemStack::try_new(stack.clone(), stack.nbt_digest)
        .expect("the retained digest covers the replaced user data");
}

#[test]
fn an_unreadable_payload_costs_one_inventory_slot_only_its_user_data() {
    let readable = [0xff, 0xff, 1, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    for payload in UNREADABLE {
        let WorldEvent::Inventory(InventoryEvent::Content(content)) =
            applied(crate::Packet::new(InventoryContent {
                slots: vec![item(1, &readable), item(2, payload), item(3, &[])],
                storage_item: item(4, payload),
                ..Default::default()
            }))
        else {
            panic!("inventory content");
        };
        assert_eq!(content.slots.len(), 3);
        assert_eq!(content.slots[0].network_id, 1);
        assert_eq!(&content.slots[0].extra_data[..], &readable[..]);
        assert_kept_without_user_data(&content.slots[1], 2, 11);
        assert_eq!(content.slots[2].network_id, 3);
        assert!(content.slots[2].extra_data.is_empty());
        assert_kept_without_user_data(&content.storage_item, 4, 11);

        let WorldEvent::Inventory(InventoryEvent::Slot(slot)) =
            applied(crate::Packet::new(InventorySlot {
                slot: wire::VarUInt(5),
                item: item(2, payload),
                ..Default::default()
            }))
        else {
            panic!("inventory slot");
        };
        assert_eq!(slot.identity.slot, 5);
        assert_kept_without_user_data(&slot.stack, 2, 11);

        let WorldEvent::Inventory(InventoryEvent::VirtualOpen(open)) =
            applied(crate::Packet::new(VirtualContainerOpen {
                container_id: wire::U8(1),
                session_id: wire::VarULong(1),
                slots: vec![item(1, &[]), item(2, payload)],
                ..Default::default()
            }))
        else {
            panic!("virtual container open");
        };
        assert_eq!(open.slots[0].network_id, 1);
        assert_kept_without_user_data(&open.slots[1], 2, 11);
    }
}

#[test]
fn an_unreadable_payload_does_not_hide_the_actor_that_carries_the_item() {
    for payload in UNREADABLE {
        let WorldEvent::Equipment(equipment) = applied(crate::Packet::new(MobEquipment {
            target_runtime_id: ActorRuntimeID(42),
            item: item(2, payload),
            ..Default::default()
        })) else {
            panic!("equipment");
        };
        assert_eq!(equipment.actor_runtime_id, 42);
        assert_kept_without_user_data(&equipment.stack, 2, 11);

        let WorldEvent::ArmorEquipment(armor) = applied(crate::Packet::new(MobArmorEquipment {
            target_runtime_id: ActorRuntimeID(42),
            head: item(1, &[]),
            torso: item(2, payload),
            ..Default::default()
        })) else {
            panic!("armor equipment");
        };
        assert_eq!(armor.helmet.network_id, 1);
        assert_kept_without_user_data(&armor.chestplate, 2, 11);

        let WorldEvent::Actor(ActorEvent::PlayerSpawn { spawn, .. }) =
            applied(crate::Packet::new(AddPlayer {
                target_runtime_id: ActorRuntimeID(42),
                carried_item: item(2, payload),
                ..Default::default()
            }))
        else {
            panic!("player spawn");
        };
        assert_eq!(spawn.runtime_id, 42);
        assert_kept_without_user_data(&spawn.held_item, 2, 11);

        let WorldEvent::Actor(ActorEvent::Spawn(spawn)) =
            applied(crate::Packet::new(AddItemActor {
                target_runtime_id: ActorRuntimeID(42),
                item: item(2, payload),
                ..Default::default()
            }))
        else {
            panic!("item actor spawn");
        };
        assert_eq!(spawn.runtime_id, 42);
        assert_kept_without_user_data(&spawn.held_item, 2, 11);
    }
}

/// Models how gophertunnel reads user data without a compound: nothing for an empty buffer,
/// otherwise both block lists and, for a shield, a blocking tick.
fn read_strictly(mut data: &[u8], shield: bool) -> Option<()> {
    if data.is_empty() {
        return Some(());
    }
    let marker = data.try_get_i16_le().ok()?;
    let lists = [data.try_get_u32_le().ok()?, data.try_get_u32_le().ok()?];
    if shield {
        data.try_get_i64_le().ok()?;
    }
    (marker == 0 && lists == [0, 0]).then_some(())
}

#[test]
fn a_recovered_item_is_sent_back_with_data_a_strict_server_reads() {
    for payload in UNREADABLE {
        let WorldEvent::Inventory(InventoryEvent::Slot(slot)) =
            applied(crate::Packet::new(InventorySlot {
                item: item(2, payload),
                ..Default::default()
            }))
        else {
            panic!("inventory slot");
        };
        let selected = crate::select_hotbar_slot_packet(42, 0, &slot.stack).expect("selection");
        let mut batch = crate::decode_batch(crate::encode(&selected).expect("encode")).unwrap();
        let Packet::MobEquipment(sent) = *batch.remove(0).data else {
            panic!("mob equipment");
        };
        assert_eq!(sent.item.id.0, 2);
        for shield in [false, true] {
            assert_eq!(
                read_strictly(&sent.item.user_data_buffer, shield),
                Some(()),
                "shield: {shield}, received {payload:?}"
            );
        }
    }
}

#[test]
fn an_unreadable_payload_on_an_empty_hand_still_empties_the_hand() {
    for payload in UNREADABLE {
        let WorldEvent::Equipment(equipment) = applied(crate::Packet::new(MobEquipment {
            target_runtime_id: ActorRuntimeID(42),
            item: ItemStackDescriptor {
                user_data_buffer: Bytes::from_static(payload),
                ..Default::default()
            },
            ..Default::default()
        })) else {
            panic!("equipment");
        };
        assert_eq!(equipment.actor_runtime_id, 42);
        assert!(equipment.stack.is_empty());
    }
}

#[test]
fn an_unreadable_payload_keeps_its_creative_entry() {
    for payload in UNREADABLE {
        let WorldEvent::Inventory(InventoryEvent::Creative(catalog)) =
            applied(crate::Packet::new(CreativeContent {
                entries: vec![CreativeItemEntry {
                    creative_net_id: CreativeItemNetID(1),
                    item_instance: NetworkItemInstanceDescriptorSerializedData {
                        id: wire::ZigZag32(2),
                        stack_size: wire::U16LE(3),
                        aux_value: wire::VarUInt(7),
                        block_runtime_id: wire::ZigZag32(13),
                        user_data_buffer: Bytes::from_static(payload),
                    },
                    ..Default::default()
                }],
                ..Default::default()
            }))
        else {
            panic!("creative catalog");
        };
        assert_eq!(catalog.skipped, 0);
        assert_kept_without_user_data(&catalog.item(1).expect("creative entry").stack, 2, -1);
    }
}

#[test]
fn broken_framing_around_an_unreadable_payload_still_ends_the_session() {
    let content = raw(crate::Packet::new(InventoryContent {
        slots: vec![item(2, &[0xff]), item(3, &[])],
        ..Default::default()
    }));
    let equipment = raw(crate::Packet::new(MobEquipment {
        target_runtime_id: ActorRuntimeID(42),
        item: item(2, &[0xff]),
        ..Default::default()
    }));
    for packet in [content, equipment] {
        let body = packet.body().to_vec();
        for cut in 1..body.len() {
            let mut world_skips = 0;
            let error = receive(raw_body(packet.id, &body[..cut])).expect_err("truncated packet");
            skip_semantic_world_error(error, &mut world_skips)
                .expect_err("truncated framing must stay fatal");
            assert_eq!(world_skips, 0);
        }
        let trailing = [&body[..], &[0xff]].concat();
        let error = receive(raw_body(packet.id, &trailing)).expect_err("trailing bytes");
        skip_semantic_world_error(error, &mut 0).expect_err("trailing bytes must stay fatal");
    }
}
