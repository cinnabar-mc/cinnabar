use super::*;

pub(super) fn pending_packet_columns(packet: &PendingPacket) -> Vec<ColumnKey> {
    match packet {
        PendingPacket::LevelChunk(packet) => vec![ColumnKey {
            dimension: dimension_id(&packet.dimension_id),
            x: packet.chunk_position.x.0,
            z: packet.chunk_position.z.0,
        }],
        PendingPacket::SubChunk(packet) => {
            if !packet.cache_enabled {
                return Vec::new();
            }
            stable_unique_columns(
                packet
                    .sub_chunk_data
                    .iter()
                    .map(|entry| sub_chunk_column(packet, entry)),
            )
        }
    }
}

/// The absolute X/Y/Z sub-chunk slot one reply entry names.
pub(super) fn sub_chunk_position(packet: &SubChunk, entry: &SubChunkData) -> [i32; 3] {
    let center = &packet.center_pos;
    let offset = &entry.sub_chunk_pos_offset;
    [
        center
            .subchunk_position_x
            .0
            .saturating_add(i32::from(offset.subchunk_offset_x.0)),
        center
            .subchunk_position_y
            .0
            .saturating_add(i32::from(offset.subchunk_offset_y.0)),
        center
            .subchunk_position_z
            .0
            .saturating_add(i32::from(offset.subchunk_offset_z.0)),
    ]
}

pub(super) fn sub_chunk_column(packet: &SubChunk, entry: &SubChunkData) -> ColumnKey {
    let [x, _, z] = sub_chunk_position(packet, entry);
    ColumnKey {
        dimension: dimension_id(&packet.dimension_type),
        x,
        z,
    }
}

pub(super) fn ready_value_columns(value: &ResolverReady) -> Vec<ColumnKey> {
    if let ResolverReady::LevelChunkBytes(event, _) = value {
        return vec![ColumnKey {
            dimension: event.dimension,
            x: event.x,
            z: event.z,
        }];
    }
    let ResolverReady::WorldEvent(event) = value else {
        return Vec::new();
    };
    match event {
        WorldEvent::LevelChunk(event) => vec![ColumnKey {
            dimension: event.dimension,
            x: event.x,
            z: event.z,
        }],
        WorldEvent::SubChunks(event) => {
            stable_unique_columns(event.entries.iter().map(|entry| ColumnKey {
                dimension: event.dimension,
                x: entry.position[0],
                z: entry.position[2],
            }))
        }
        WorldEvent::BlockUpdates(events) => {
            stable_unique_columns(events.iter().map(block_update_column))
        }
        WorldEvent::SyncedBlockUpdates(events) => stable_unique_columns(
            events
                .iter()
                .map(|event| block_update_column(&event.update)),
        ),
        WorldEvent::BlockEntityUpdate(event) => vec![ColumnKey {
            dimension: event.dimension,
            x: event.position[0].div_euclid(16),
            z: event.position[2].div_euclid(16),
        }],
        _ => Vec::new(),
    }
}

fn block_update_column(event: &crate::BlockUpdateEvent) -> ColumnKey {
    ColumnKey {
        dimension: event.dimension,
        x: event.position[0].div_euclid(16),
        z: event.position[2].div_euclid(16),
    }
}

fn stable_unique_columns(columns: impl IntoIterator<Item = ColumnKey>) -> Vec<ColumnKey> {
    let mut seen = HashSet::new();
    columns
        .into_iter()
        .filter(|column| seen.insert(*column))
        .collect()
}
