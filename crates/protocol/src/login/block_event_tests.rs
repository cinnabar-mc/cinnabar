//! `BlockEvent` ingress: container cues reach the world stream with their dimension.

use crate::raw_packet::decode_packet_raw;
use bytes::Buf;

use bedrock_protocol_1_26_70::enums::MapDecorationType;
use bedrock_protocol_1_26_70::packets::{
    BlockEvent, ClientboundMapItemData, ContainerOpen, OpenSign,
};
use bedrock_protocol_1_26_70::types::{
    ActorUniqueID, BlockPos, MapDecoration as WireMapDecoration, MceColor,
};

use super::*;
use crate::{
    BlockEventEvent, MapDataEvent, MapDecoration, OpenCommandBlockEvent, OpenSignEvent, WorldEvent,
};

#[test]
fn block_event_packets_normalize_with_the_current_dimension() {
    let packet: Packet = crate::Packet::new(BlockEvent {
        block_position: block_pos(4, 70, -9),
        event_type: wire::ZigZag32(1),
        event_value: wire::ZigZag32(2),
    });
    let mut batch = crate::encode(&packet).expect("encode block event");
    batch.advance(1);
    let raw = decode_packet_raw(&mut batch).expect("raw block event");

    let event = decode_world_raw_with(raw, 1, super::decode_test_raw)
        .expect("decode block event")
        .expect("world event");

    assert_eq!(
        event,
        WorldEvent::BlockEvent(BlockEventEvent {
            dimension: 1,
            position: [4, 70, -9],
            event_type: 1,
            event_value: 2,
        })
    );
}

fn block_pos(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos {
        x: wire::ZigZag32(x),
        y: wire::ZigZag32(y),
        z: wire::ZigZag32(z),
    }
}

fn map_packet(width: i32, start_x: i32, pixels: Vec<u32>) -> ClientboundMapItemData {
    ClientboundMapItemData {
        map_id: ActorUniqueID(77),
        width: Some(wire::ZigZag32(width)),
        height: Some(wire::ZigZag32(2)),
        start_x: Some(wire::ZigZag32(start_x)),
        start_y: Some(wire::ZigZag32(3)),
        pixels: Some(pixels.into_iter().map(wire::U32LE).collect()),
        ..Default::default()
    }
}

fn decode_map(packet: ClientboundMapItemData) -> Option<WorldEvent> {
    let packet: Packet = crate::Packet::new(packet);
    let mut batch = crate::encode(&packet).expect("encode map data");
    batch.advance(1);
    let raw = decode_packet_raw(&mut batch).expect("raw map data");
    decode_world_raw_with(raw, 0, super::decode_test_raw).expect("decode map data")
}

#[test]
fn map_pixel_updates_normalize_and_out_of_range_rectangles_are_skipped() {
    assert_eq!(
        decode_map(map_packet(2, 4, vec![1, 2, 3, 4])),
        Some(WorldEvent::MapData(MapDataEvent {
            map_id: 77,
            initialized_ids: Default::default(),
            start_x: 4,
            start_y: 3,
            width: 2,
            height: 2,
            pixels: vec![1, 2, 3, 4].into(),
            decorations: None,
        }))
    );
    // Past the 128-pixel edge, and a pixel count that does not match the rectangle.
    assert_eq!(decode_map(map_packet(2, 127, vec![1, 2, 3, 4])), None);
    assert_eq!(decode_map(map_packet(2, 0, vec![1, 2, 3])), None);
}

#[test]
fn open_sign_packets_normalize_with_position_side_and_dimension() {
    let packet: Packet = crate::Packet::new(OpenSign {
        pos: block_pos(-5, 64, 12),
        is_front_side: false,
    });
    let mut batch = crate::encode(&packet).expect("encode open sign");
    batch.advance(1);
    let raw = decode_packet_raw(&mut batch).expect("raw open sign");
    let event = decode_world_raw_with(raw, 2, super::decode_test_raw)
        .expect("decode open sign")
        .expect("world event");
    assert_eq!(
        event,
        WorldEvent::OpenSign(OpenSignEvent {
            dimension: 2,
            position: [-5, 64, 12],
            front: false,
        })
    );
}

#[test]
fn map_wire_colors_normalize_without_losing_channels_or_alpha() {
    let wire_pixels = [0xff00_00ff, 0x4433_2211, 0x0056_3412, 0x80ff_0000];
    let Some(WorldEvent::MapData(event)) = decode_map(map_packet(2, 0, wire_pixels.to_vec()))
    else {
        panic!("valid map pixels must reach the world");
    };
    let rgba: Vec<_> = event
        .pixels
        .iter()
        .map(|pixel| pixel.to_le_bytes())
        .collect();
    assert_eq!(
        rgba,
        [
            [0xff, 0x00, 0x00, 0xff],
            [0x11, 0x22, 0x33, 0x44],
            [0x12, 0x34, 0x56, 0x00],
            [0x00, 0x00, 0xff, 0x80]
        ],
        "wire map colors must become canonical RGBA"
    );
}

#[test]
fn creation_without_pixels_announces_an_unpainted_saved_map() {
    assert_eq!(
        decode_map(ClientboundMapItemData {
            map_id: ActorUniqueID(77),
            creation_map_ids: Some(vec![ActorUniqueID(77)]),
            scale: Some(wire::I8(4)),
            ..Default::default()
        }),
        Some(WorldEvent::MapData(MapDataEvent {
            map_id: 77,
            initialized_ids: vec![77].into(),
            start_x: 0,
            start_y: 0,
            width: 0,
            height: 0,
            pixels: Default::default(),
            decorations: None,
        }))
    );
    assert_eq!(decode_map(ClientboundMapItemData::default()), None);
}

#[test]
fn map_decorations_normalize_signed_offsets_rotation_and_tint() {
    let packet = ClientboundMapItemData {
        map_id: ActorUniqueID(77),
        decorations: Some(vec![
            WireMapDecoration {
                image_type: MapDecorationType::Monument,
                rotation: wire::U8(8),
                x: wire::U8(228),
                y: wire::U8(12),
                label: wire::Str::from_static("ignored label"),
                color: MceColor(0xffff_0000u32 as i32),
            },
            WireMapDecoration {
                image_type: MapDecorationType::MarkerWhite,
                rotation: wire::U8(0),
                x: wire::U8(127),
                y: wire::U8(128),
                label: wire::Str::from_static(""),
                color: MceColor(-1),
            },
        ]),
        ..Default::default()
    };
    assert_eq!(
        decode_map(packet),
        Some(WorldEvent::MapData(MapDataEvent {
            map_id: 77,
            initialized_ids: Default::default(),
            start_x: 0,
            start_y: 0,
            width: 0,
            height: 0,
            pixels: Default::default(),
            decorations: Some(
                vec![
                    MapDecoration {
                        image_type: 15,
                        rotation: 8,
                        x: -28,
                        y: 12,
                        color: 0xffff_0000u32 as i32,
                    },
                    MapDecoration {
                        image_type: 0,
                        rotation: 0,
                        x: 127,
                        y: -128,
                        color: -1,
                    },
                ]
                .into()
            ),
        }))
    );
}

#[test]
fn decoration_only_map_packets_update_without_pixels() {
    let packet = ClientboundMapItemData {
        map_id: ActorUniqueID(77),
        decorations: Some(vec![WireMapDecoration {
            image_type: MapDecorationType::MarkerWhite,
            rotation: wire::U8(3),
            x: wire::U8(0),
            y: wire::U8(255),
            label: wire::Str::from_static(""),
            color: MceColor(-1),
        }]),
        ..Default::default()
    };
    assert_eq!(
        decode_map(packet),
        Some(WorldEvent::MapData(MapDataEvent {
            map_id: 77,
            initialized_ids: Default::default(),
            start_x: 0,
            start_y: 0,
            width: 0,
            height: 0,
            pixels: Default::default(),
            decorations: Some(
                vec![MapDecoration {
                    image_type: 0,
                    rotation: 3,
                    x: 0,
                    y: -1,
                    color: -1,
                }]
                .into()
            ),
        }))
    );
    // A partial pixel rectangle is invalid even when it carries decorations.
    assert_eq!(
        decode_map(ClientboundMapItemData {
            map_id: ActorUniqueID(77),
            width: Some(wire::ZigZag32(2)),
            height: Some(wire::ZigZag32(2)),
            start_x: Some(wire::ZigZag32(127)),
            start_y: Some(wire::ZigZag32(0)),
            pixels: Some(vec![wire::U32LE(1); 4]),
            decorations: Some(vec![]),
            ..Default::default()
        }),
        None
    );
}

/// A `ContainerOpen` for `container_type` over `target_actor`.
fn decode_container_open(container_type: u8, target_actor: i64) -> WorldEvent {
    let packet: Packet = crate::Packet::new(ContainerOpen {
        container_id: bedrock_protocol_1_26_70::wire::U8(2),
        container_type: bedrock_protocol_1_26_70::wire::U8(container_type),
        position: block_pos(2, -60, 0),
        target_actor_id: ActorUniqueID(target_actor),
    });
    let mut batch = crate::encode(&packet).expect("encode container open");
    batch.advance(1);
    let raw = decode_packet_raw(&mut batch).expect("raw container open");
    decode_world_raw_with(raw, 1, super::decode_test_raw)
        .expect("decode container open")
        .expect("world event")
}

#[test]
fn a_command_block_window_over_a_block_opens_the_command_block_editor() {
    assert_eq!(
        decode_container_open(16, -1),
        WorldEvent::OpenCommandBlock(OpenCommandBlockEvent {
            dimension: 1,
            position: [2, -60, 0],
        })
    );
}

#[test]
fn other_windows_and_a_minecart_command_block_stay_inventory_events() {
    assert!(matches!(
        decode_container_open(16, 7),
        WorldEvent::Inventory(_)
    ));
    assert!(matches!(
        decode_container_open(0, -1),
        WorldEvent::Inventory(_)
    ));
}
