use std::cell::Cell;

use crate::raw_packet::{RawPacket, decode_packet_raw};
use bedrock_protocol_1_26_70::packets::PacketId;
use bytes::{BufMut, BytesMut};

use super::decode_world_raw_with;
use crate::{InventoryPacketError, ProtocolError, WorldPacketError};

/// Appends `value` as an unsigned LEB128 varint.
fn write_var_u32(out: &mut BytesMut, mut value: u32) {
    while value >= 0x80 {
        out.put_u8(value as u8 | 0x80);
        value >>= 7;
    }
    out.put_u8(value as u8);
}

/// Builds one raw packet frame around a test-owned inventory body.
fn raw_packet(id: PacketId, body: &[u8]) -> RawPacket {
    let mut payload = BytesMut::new();
    write_var_u32(&mut payload, id as u32);
    payload.put_slice(body);
    let mut frame = BytesMut::new();
    write_var_u32(&mut frame, payload.len() as u32);
    frame.put_slice(&payload);
    decode_packet_raw(&mut frame.freeze()).expect("raw inventory packet")
}

/// Appends one complete minimal item descriptor without allocating retained data.
fn append_minimal_item(body: &mut BytesMut) {
    body.put_i16_le(0);
    body.put_u16_le(0);
    write_var_u32(body, 0);
    body.put_u8(0);
    write_var_u32(body, 0);
    write_var_u32(body, 0);
}

/// Appends one complete empty stack-response slot.
fn append_minimal_response_slot(body: &mut BytesMut) {
    body.extend_from_slice(&[0, 0, 0]);
    body.put_u8(0);
    write_var_u32(body, 0);
    write_var_u32(body, 0);
    write_var_u32(body, 0);
}

/// Builds one accepted-response prefix with a present container list.
fn response_container_prefix(container_count: usize) -> BytesMut {
    let mut body = BytesMut::new();
    write_var_u32(&mut body, 1);
    body.put_u8(0);
    write_var_u32(&mut body, 0);
    body.put_u8(1);
    write_var_u32(&mut body, container_count as u32);
    body
}

#[test]
fn empty_success_response_reaches_play_with_or_without_a_container_list() {
    // One success for request -5, with an absent list or a present empty list.
    for body in [&[1, 0, 9, 0][..], &[1, 0, 9, 1, 0][..]] {
        let event = decode_world_raw_with(
            raw_packet(PacketId::ItemStackResponse, body),
            0,
            super::decode_test_raw,
        )
        .expect("a success response may omit container corrections");
        let Some(crate::WorldEvent::Inventory(crate::InventoryEvent::Response(event))) = event
        else {
            panic!("the acknowledgement must reach the inventory ledger");
        };
        assert_eq!(event.responses.len(), 1);
        assert_eq!(event.responses[0].request_id, -5);
        assert_eq!(
            event.responses[0].status,
            crate::StackResponseStatus::Accepted
        );
        assert!(event.responses[0].containers.is_empty());
    }
}

#[test]
fn empty_success_response_still_requires_its_presence_marker() {
    let error = decode_world_raw_with(
        raw_packet(PacketId::ItemStackResponse, &[1, 0, 9]),
        0,
        super::decode_test_raw,
    )
    .expect_err("the optional field's presence marker is part of the framing");
    assert!(matches!(
        error,
        ProtocolError::World(WorldPacketError::Wire(_))
    ));
}

#[test]
fn complete_oversized_inventory_content_remains_semantic_without_owned_decode() {
    let count = crate::MAX_CONTAINER_SLOTS + 1;
    let mut body = BytesMut::new();
    write_var_u32(&mut body, 0);
    write_var_u32(&mut body, count as u32);
    for _ in 0..count {
        append_minimal_item(&mut body);
    }
    body.extend_from_slice(&[0, 0]);
    append_minimal_item(&mut body);
    let decoder_called = Cell::new(false);

    let error = decode_world_raw_with(raw_packet(PacketId::InventoryContent, &body), 0, |_| {
        decoder_called.set(true);
        unreachable!("semantic count rejection precedes owned decode")
    })
    .expect_err("complete oversized InventoryContent");

    assert!(!decoder_called.get());
    assert!(matches!(
        error,
        ProtocolError::World(WorldPacketError::Inventory(
            InventoryPacketError::TooManySlots { count: actual, .. }
        )) if actual == count
    ));
}

#[test]
fn complete_oversized_item_extra_remains_semantic_without_owned_decode() {
    let extra_len = crate::MAX_ITEM_EXTRA_BYTES + 1;
    let mut body = BytesMut::new();
    body.put_u8(0);
    write_var_u32(&mut body, 0);
    body.put_u8(0);
    body.put_u8(0);
    body.put_i16_le(1);
    body.put_u16_le(1);
    write_var_u32(&mut body, 0);
    body.put_u8(0);
    write_var_u32(&mut body, 0);
    write_var_u32(&mut body, extra_len as u32);
    body.resize(body.len() + extra_len, 0);
    let decoder_called = Cell::new(false);

    let error = decode_world_raw_with(raw_packet(PacketId::InventorySlot, &body), 0, |_| {
        decoder_called.set(true);
        unreachable!("semantic extra-size rejection precedes owned decode")
    })
    .expect_err("complete oversized item extra");

    assert!(!decoder_called.get());
    assert!(matches!(
        error,
        ProtocolError::World(WorldPacketError::Inventory(
            InventoryPacketError::ItemExtraTooLarge { bytes, .. }
        )) if bytes == extra_len
    ));
}

#[test]
fn complete_oversized_stack_response_levels_remain_semantic_without_owned_decode() {
    let response_count = crate::MAX_STACK_RESPONSES + 1;
    let mut responses = BytesMut::new();
    write_var_u32(&mut responses, response_count as u32);
    for _ in 0..response_count {
        responses.extend_from_slice(&[0, 0, 0]);
    }

    let container_count = crate::MAX_RESPONSE_CONTAINERS + 1;
    let mut containers = response_container_prefix(container_count);
    for _ in 0..container_count {
        containers.extend_from_slice(&[0, 0, 0]);
    }

    let slot_count = crate::MAX_CONTAINER_SLOTS + 1;
    let mut slots = response_container_prefix(1);
    slots.extend_from_slice(&[0, 0]);
    write_var_u32(&mut slots, slot_count as u32);
    for _ in 0..slot_count {
        append_minimal_response_slot(&mut slots);
    }

    for (body, expected) in [
        (responses, "responses"),
        (containers, "containers"),
        (slots, "slots"),
    ] {
        let decoder_called = Cell::new(false);
        let error =
            decode_world_raw_with(raw_packet(PacketId::ItemStackResponse, &body), 0, |_| {
                decoder_called.set(true);
                unreachable!("semantic nested count rejection precedes owned decode")
            })
            .expect_err(expected);
        assert!(!decoder_called.get());
        assert!(
            matches!(
                (expected, error),
                (
                    "responses",
                    ProtocolError::World(WorldPacketError::Inventory(
                        InventoryPacketError::TooManyResponses { .. }
                    ))
                ) | (
                    "containers",
                    ProtocolError::World(WorldPacketError::Inventory(
                        InventoryPacketError::TooManyResponseContainers { .. }
                    ))
                ) | (
                    "slots",
                    ProtocolError::World(WorldPacketError::Inventory(
                        InventoryPacketError::TooManyResponseSlots { .. }
                    ))
                )
            ),
            "unexpected complete {expected} classification"
        );
    }
}

#[test]
fn complete_oversized_response_names_remain_semantic_without_owned_decode() {
    for redacted in [false, true] {
        let name_len = crate::MAX_RESPONSE_NAME_BYTES + 1;
        let mut body = response_container_prefix(1);
        body.extend_from_slice(&[0, 0]);
        write_var_u32(&mut body, 1);
        body.extend_from_slice(&[0, 0, 0, 0]);
        if redacted {
            write_var_u32(&mut body, 0);
            body.put_u8(1);
        }
        write_var_u32(&mut body, name_len as u32);
        body.resize(body.len() + name_len, b'x');
        if !redacted {
            write_var_u32(&mut body, 0);
        }
        write_var_u32(&mut body, 0);
        let decoder_called = Cell::new(false);

        let error =
            decode_world_raw_with(raw_packet(PacketId::ItemStackResponse, &body), 0, |_| {
                decoder_called.set(true);
                unreachable!("semantic response-name rejection precedes owned decode")
            })
            .expect_err("complete oversized response name");

        assert!(!decoder_called.get());
        assert!(matches!(
            error,
            ProtocolError::World(WorldPacketError::Inventory(
                InventoryPacketError::ResponseNameTooLong { bytes, .. }
            )) if bytes == name_len
        ));
    }
}

#[test]
fn live_truncated_virtual_container_close_is_malformed_framing() {
    // Session ID zero breaks the codec's schema limit, but the missing kind and cause bytes
    // make the body malformed framing, which must not be skipped as a semantic rejection.
    let raw = raw_packet(PacketId::VirtualContainerClose, &[0x00]);

    let error = decode_world_raw_with(raw, 0, super::decode_test_raw)
        .expect_err("truncated virtual container close");

    assert!(
        matches!(
            error,
            ProtocolError::World(WorldPacketError::Wire(crate::WorldWireError::Inventory(
                InventoryPacketError::MalformedWire
            )))
        ),
        "unexpected error: {error:?}"
    );
}
