//! Exact local vanilla BDS pickup body, captured 2026-10-02. No assets or tokens.

use bedrock_protocol_1_26_70::packets::PacketId;
use bytes::{Buf, BufMut, Bytes, BytesMut};

use crate::{InventoryEvent, WorldEvent};

/// Appends `value` as an unsigned LEB128 varint.
fn write_var_u32(out: &mut BytesMut, mut value: u32) {
    while value >= 0x80 {
        out.put_u8(value as u8 | 0x80);
        value >>= 7;
    }
    out.put_u8(value as u8);
}

fn pickup_body() -> Vec<u8> {
    let batch: Vec<u8> = include_str!("../../fixtures/inventory_transaction_pickup.hex")
        .split_whitespace()
        .map(|byte| u8::from_str_radix(byte, 16).unwrap())
        .collect();
    let mut frame = Bytes::from(batch);
    frame.advance(1); // Strip the uncompressed fixture's batch marker.
    crate::raw_packet::decode_packet_raw(&mut frame)
        .unwrap()
        .body()
        .to_vec()
}

fn raw(body: &[u8]) -> crate::raw_packet::RawPacket {
    let mut payload = BytesMut::new();
    write_var_u32(&mut payload, PacketId::InventoryTransaction as u32);
    payload.extend_from_slice(body);
    let mut frame = BytesMut::new();
    write_var_u32(&mut frame, payload.len() as u32);
    frame.extend_from_slice(&payload);
    crate::raw_packet::decode_packet_raw(&mut frame.freeze()).unwrap()
}

#[test]
fn vanilla_bds_pickup_enters_raw_ingress_with_absolute_count_id_and_extra() {
    let event = super::decode_world_raw_with(raw(&pickup_body()), 0, super::decode_test_raw)
        .unwrap()
        .expect("normal transaction is admitted");
    let WorldEvent::Inventory(InventoryEvent::Transaction(transaction)) = event else {
        panic!("pickup must be one atomic inventory event");
    };
    assert_eq!(
        transaction.skipped_actions, 0,
        "known world balancing leg is not odd data"
    );
    let [slot] = transaction.slots.as_ref() else {
        panic!("one real inventory write");
    };
    assert_eq!(
        slot.identity.container.window_id,
        Some(crate::PLAYER_INVENTORY_WINDOW_ID)
    );
    assert_eq!(slot.identity.slot, 6);
    assert_eq!(slot.stack.network_id, 3);
    assert_eq!(slot.stack.count, 64);
    assert_eq!(slot.stack.stack_network_id, 81);
    assert_eq!(slot.stack.extra_data.as_ref(), &[0; 10]);
    assert_ne!(slot.stack.nbt_digest, [0; 32]);
}

#[test]
fn truncated_pickup_is_a_fatal_wire_fault() {
    let body = pickup_body();
    for length in 0..body.len() {
        let error = super::decode_world_raw_with(raw(&body[..length]), 0, super::decode_test_raw)
            .expect_err("truncation cannot become semantic skip");
        let mut skipped = 0;
        assert!(
            super::skip_semantic_world_error(error, &mut skipped).is_err(),
            "length {length}"
        );
        assert_eq!(skipped, 0);
    }
}

#[test]
fn trailing_pickup_bytes_are_a_fatal_wire_fault() {
    let mut body = pickup_body();
    body.push(0);
    let error = super::decode_world_raw_with(raw(&body), 0, super::decode_test_raw).unwrap_err();
    assert!(super::skip_semantic_world_error(error, &mut 0).is_err());
}

/// Only the transactions the native client answers with its own become requests.
#[test]
fn server_transactions_become_requests_only_when_vanilla_answers_them() {
    use crate::{
        ActorUseAction, BlockUseRequest, HeldItemRequest, ItemUseHand,
        TransactionRequestEvent as Request,
    };
    use bedrock_protocol_1_26_70::{
        enums::{
            ItemReleaseInventoryTransactionActionType as Release,
            ItemUseOnActorInventoryTransactionActionType as OnActor,
        },
        packets::Packet,
        types::InventoryTransactionPacketData as Data,
    };
    let empty = crate::NetworkItemStack::empty();
    let digest = empty.nbt_digest;
    let item = crate::VerifiedNetworkItemStack::try_new(empty, digest).unwrap();
    // Server-side entities often use negative IDs, which fill all 64 bits.
    let actor_runtime_id = (-77_i64) as u64;
    let hit_position = [0.25, 1.5, -0.25];
    let actor = |action| {
        crate::use_actor_packet(crate::ActorUseRequest {
            actor_runtime_id,
            action,
            selected_slot: 0,
            selected_item: item.clone(),
            player_position: [0.0; 3],
            hit_position,
        })
        .unwrap()
    };
    let held = |hand| HeldItemRequest {
        hand,
        selected_slot: 3,
        selected_item: item.clone(),
        player_position: [1.0, 2.0, 3.0],
    };
    let block = BlockUseRequest {
        hand: ItemUseHand::Mainhand,
        block_position: [1, 2, 3],
        face: 1,
        selected_slot: 3,
        selected_item: item.clone(),
        player_position: [0.0; 3],
        relative_hit: [0.5; 3],
        block_runtime_id: 7,
    };
    let release = || crate::release_item_packet(held(ItemUseHand::Mainhand)).unwrap();
    let edit = |mut packet: crate::Packet, change: fn(&mut Data)| {
        let Packet::InventoryTransaction(transaction) = &mut *packet.data else {
            unreachable!()
        };
        change(&mut transaction.transaction);
        packet
    };
    let attack = |cooldown| {
        crate::use_item_as_attack_packet(held(ItemUseHand::Mainhand), [0.5, 0.0, -1.0], cooldown)
            .unwrap()
    };
    let on_actor = |action| Request::Actor {
        actor_runtime_id,
        action,
        hit_position,
    };
    let cases = [
        (
            "interact",
            actor(ActorUseAction::Interact),
            Some(on_actor(ActorUseAction::Interact)),
        ),
        (
            "attack",
            actor(ActorUseAction::Attack),
            Some(on_actor(ActorUseAction::Attack)),
        ),
        (
            "item interact",
            edit(actor(ActorUseAction::Interact), |data| {
                let Data::ItemUseOnActorInventoryTransaction { action_type, .. } = data else {
                    unreachable!()
                };
                *action_type = OnActor::ItemInteract;
            }),
            None,
        ),
        (
            "use",
            crate::click_air_packet(held(ItemUseHand::Mainhand), None).unwrap(),
            Some(Request::UseItem { slot: 3 }),
        ),
        (
            "offhand use",
            crate::click_air_packet(held(ItemUseHand::Offhand), None).unwrap(),
            None,
        ),
        (
            "use as attack",
            attack(false),
            Some(Request::UseItemAsAttack {
                slot: 3,
                direction: [0.5, 0.0, -1.0],
            }),
        ),
        ("use as attack on cooldown", attack(true), None),
        (
            "place",
            crate::click_block_packet(block.clone()).unwrap(),
            None,
        ),
        ("destroy", crate::destroy_block_packet(block).unwrap(), None),
        ("release", release(), Some(Request::ReleaseItem)),
        (
            "use completion",
            edit(release(), |data| {
                let Data::ItemReleaseInventoryTransaction { action_type, .. } = data else {
                    unreachable!()
                };
                *action_type = Release::Use;
            }),
            None,
        ),
        (
            "mismatch",
            edit(release(), |data| {
                *data = Data::InventoryMismatchData {
                    actions: Default::default(),
                };
            }),
            None,
        ),
    ];
    for (name, packet, request) in cases {
        let mut frame = crate::encode(&packet).unwrap();
        frame.advance(1); // Strip the batch header.
        let raw = crate::raw_packet::decode_packet_raw(&mut frame).unwrap();
        let event = super::decode_world_raw_with(raw, 0, super::decode_test_raw).unwrap();
        assert_eq!(event, request.map(WorldEvent::TransactionRequest), "{name}");
    }
}
