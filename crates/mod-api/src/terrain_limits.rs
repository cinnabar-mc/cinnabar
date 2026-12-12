//! Terrain observation limits shared by native and guest code.

/// Largest terrain query extent along each axis, in blocks.
pub const MAX_TERRAIN_EXTENT: u8 = 16;
/// Maximum cells in one terrain query.
pub const MAX_TERRAIN_CELLS: usize = (MAX_TERRAIN_EXTENT as usize).pow(3);
/// Maximum distinct terrain queries serviced for one mod per frame.
pub const MAX_TERRAIN_QUERIES: usize = 4;
/// Maximum terrain distance from the current player, along each axis.
pub const MAX_TERRAIN_DISTANCE: i64 = 128;
/// Cells re-sampled per frame across all mods; further changed queries wait a frame.
pub const MAX_TERRAIN_FRAME_CELLS: usize = 2 * MAX_TERRAIN_CELLS;
/// Distinct block-local boxes in one terrain region.
pub const MAX_TERRAIN_BOXES: usize = 4096;
/// Identifier, canonical-state and tag bytes in one terrain region.
pub const MAX_TERRAIN_METADATA_BYTES: usize = 256 * 1024;
/// Guest-memory bytes of one lowered terrain region.
pub const MAX_TERRAIN_RESPONSE_BYTES: usize = 512 * 1024;
/// Largest column-list extent along each horizontal axis, in columns.
pub const MAX_TERRAIN_COLUMN_EXTENT: u8 = 64;
/// Column reads re-sampled per frame across all mods; further changed ones wait a frame.
pub const MAX_TERRAIN_FRAME_COLUMNS: usize = 2;
/// Column lists re-sampled per frame across all mods, apart from column reads.
pub const MAX_TERRAIN_FRAME_COLUMN_LISTS: usize = 1;
/// Guest-memory bytes of one lowered column.
pub const MAX_TERRAIN_COLUMN_BYTES: usize = 4 * 1024 * 1024;
/// Block-entity NBT bytes one column answer stops before, after its first block entity.
pub const MAX_TERRAIN_BLOCK_ENTITY_BYTES: usize = 1024 * 1024;
/// Bytes of state names one column answer stops before, after its first state.
pub const MAX_TERRAIN_STATE_BYTES: usize = 256 * 1024;
