use bedrock_protocol_1_26_70::packets;
use bedrock_protocol_1_26_70::types::NetworkItemStackDescriptorSerializedData;

use super::*;

#[test]
fn high_bit_container_window_ids_normalize_consistently_across_packets() {
    for (byte, window_id) in [(128, -128), (130, -126), (255, -1)] {
        assert_packets_share_window(byte, window_id);
    }
}

/// Asserts that every container packet carrying `byte` names `window_id`, and that closing that
/// window sends `byte` back.
fn assert_packets_share_window(byte: u8, window_id: i32) {
    let open = normalize_container_open(ContainerOpen {
        container_id: wire::U8(byte),
        container_type: wire::U8(0),
        position: bedrock_protocol_1_26_70::types::BlockPos {
            x: wire::ZigZag32(0),
            y: wire::ZigZag32(64),
            z: wire::ZigZag32(0),
        },
        target_actor_id: bedrock_protocol_1_26_70::types::ActorUniqueID(-1),
    })
    .unwrap();
    let InventoryEvent::Open(open) = open else {
        panic!("expected open");
    };
    let expected_window_id = Some(window_id);
    assert_eq!(open.container.window_id, expected_window_id);

    let content = normalize_content(InventoryContent {
        container_id: wire::VarUInt(u32::from(byte)),
        slots: vec![ItemStackDescriptor {
            id: wire::I16LE(1),
            stack_size: wire::U16LE(2),
            aux_value: wire::VarUInt(0),
            net_id_variant: Some(wire::ZigZag32(7)),
            block_runtime_id: wire::VarUInt(0),
            user_data_buffer: bytes::Bytes::new(),
        }],
        full_container_name: FullContainerName {
            container_name: ContainerEnumName::LevelEntityContainer,
            dynamic_id: None,
        },
        storage_item: ItemStackDescriptor::default(),
    })
    .unwrap();
    let InventoryEvent::Content(content) = content else {
        panic!("expected content");
    };
    assert_eq!(content.container.window_id, expected_window_id);

    let slot = normalize_slot(InventorySlot {
        container_id: wire::U8(byte),
        slot: wire::VarUInt(1),
        full_container_name: Some(FullContainerName {
            container_name: ContainerEnumName::LevelEntityContainer,
            dynamic_id: None,
        }),
        storage_item: None,
        item: ItemStackDescriptor::default(),
    })
    .unwrap();
    let InventoryEvent::Slot(slot) = slot else {
        panic!("expected slot");
    };
    assert_eq!(slot.identity.container.window_id, expected_window_id);

    let data = normalize_container_data(ContainerSetData {
        container_id: wire::U8(byte),
        id: wire::ZigZag32(1),
        value: wire::ZigZag32(99),
    })
    .unwrap();
    let InventoryEvent::Data(data) = data else {
        panic!("expected data");
    };
    assert_eq!(data.container.window_id, expected_window_id);

    let close = normalize_container_close(ContainerClose {
        container_id: wire::U8(byte),
        container_type: wire::U8(0),
        server_initiated_close: true,
    })
    .unwrap();
    let InventoryEvent::Close(close) = close else {
        panic!("expected close");
    };
    assert_eq!(close.container.window_id, expected_window_id);

    let hotbar = normalize_hotbar(PlayerHotbar {
        selected_slot: wire::VarUInt(3),
        container_id: wire::U8(byte),
        should_select_slot: true,
    })
    .unwrap();
    let InventoryEvent::SelectedSlot(hotbar) = hotbar else {
        panic!("expected hotbar selection");
    };
    assert_eq!(hotbar.container.window_id, expected_window_id);

    let vopen = crate::inventory::virtual_container::normalize_virtual_container_open(
        packets::VirtualContainerOpen {
            container_id: wire::U8(byte),
            session_id: wire::VarULong(42),
            title: wire::Str::from("Menu"),
            slots: vec![NetworkItemStackDescriptorSerializedData::default()],
        },
    )
    .unwrap();
    let InventoryEvent::VirtualOpen(vopen) = vopen else {
        panic!("expected virtual open");
    };
    assert_eq!(vopen.container.window_id, expected_window_id);

    let close_packet = container_close_packet(window_id).unwrap();
    let packets::Packet::ContainerClose(wire_close) = *close_packet.data else {
        panic!("expected ContainerClose");
    };
    assert_eq!(wire_close.container_id.0, byte);
}
