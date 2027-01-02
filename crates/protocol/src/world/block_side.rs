//! Normalizers for block-side packets: map pixel updates, sign editor requests and block events.

use std::sync::Arc;

use bedrock_protocol_1_26_70::packets::{
    BlockEvent, ClientboundMapItemData, ContainerOpen, OpenSign,
};

use super::events::{
    BlockEventEvent, MAP_IMAGE_SIDE, MapDataEvent, MapDecoration, OpenCommandBlockEvent,
    OpenSignEvent,
};

/// The `ContainerOpen` actor value of a window opened over a block.
const NO_TARGET_ACTOR: i64 = -1;

/// Preserves pixel updates, decoration updates and empty rectangles that announce a newly saved
/// map. Unrelated partial packets and invalid pixel rectangles are semantic skips.
pub(super) fn normalize_map_data(packet: &ClientboundMapItemData) -> Option<MapDataEvent> {
    let initialized_ids: Arc<[i64]> = match packet.creation_map_ids.as_deref() {
        Some(ids) if ids.is_empty() || ids.len() > 5 => return None,
        Some(ids) => ids.iter().map(|id| id.0).collect(),
        None => Default::default(),
    };
    let map_id = initialized_ids.first().copied().unwrap_or(packet.map_id.0);
    let decorations: Option<Arc<[MapDecoration]>> = packet.decorations.as_deref().map(|list| {
        list.iter()
            .map(|decoration| MapDecoration {
                image_type: decoration.image_type.to_raw(),
                rotation: decoration.rotation.0,
                x: decoration.x.0 as i8,
                y: decoration.y.0 as i8,
                color: decoration.color.0,
            })
            .collect()
    });
    let (Some(width), Some(height), Some(start_x), Some(start_y), Some(pixels)) = (
        packet.width.map(|value| value.0),
        packet.height.map(|value| value.0),
        packet.start_x.map(|value| value.0),
        packet.start_y.map(|value| value.0),
        packet.pixels.as_deref(),
    ) else {
        return (!initialized_ids.is_empty() || decorations.is_some()).then(|| MapDataEvent {
            map_id,
            initialized_ids,
            start_x: 0,
            start_y: 0,
            width: 0,
            height: 0,
            pixels: Default::default(),
            decorations,
        });
    };
    let (Ok(width), Ok(height), Ok(start_x), Ok(start_y)) = (
        u32::try_from(width),
        u32::try_from(height),
        u32::try_from(start_x),
        u32::try_from(start_y),
    ) else {
        return None;
    };
    let fits = width != 0
        && height != 0
        && width.saturating_add(start_x) <= MAP_IMAGE_SIDE
        && height.saturating_add(start_y) <= MAP_IMAGE_SIDE
        && pixels.len() as u64 == u64::from(width) * u64::from(height);
    fits.then(|| MapDataEvent {
        map_id,
        initialized_ids,
        start_x,
        start_y,
        width,
        height,
        pixels: pixels.iter().map(|pixel| pixel.0).collect(),
        decorations,
    })
}

pub(super) fn normalize_open_sign(packet: &OpenSign, dimension: i32) -> OpenSignEvent {
    OpenSignEvent {
        dimension,
        position: [packet.pos.x.0, packet.pos.y.0, packet.pos.z.0],
        front: packet.is_front_side,
    }
}

/// The block command block editor a `ContainerOpen` asks for: the command block window with the
/// no-actor target. A minecart's editor names its actor instead and stays with the inventory path.
pub(super) fn normalize_open_command_block(
    packet: &ContainerOpen,
    dimension: i32,
) -> Option<OpenCommandBlockEvent> {
    (i8::from_ne_bytes([packet.container_type.0]) == crate::WINDOW_TYPE_COMMAND_BLOCK
        && packet.target_actor_id.0 == NO_TARGET_ACTOR)
        .then_some(OpenCommandBlockEvent {
            dimension,
            position: [
                packet.position.x.0,
                packet.position.y.0,
                packet.position.z.0,
            ],
        })
}

pub(super) fn normalize_block_event(packet: &BlockEvent, dimension: i32) -> BlockEventEvent {
    BlockEventEvent {
        dimension,
        position: [
            packet.block_position.x.0,
            packet.block_position.y.0,
            packet.block_position.z.0,
        ],
        event_type: packet.event_type.0,
        event_value: packet.event_value.0,
    }
}
