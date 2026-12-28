//! Terrain observation limits shared by native and guest code.

/// Terrain import attempts per callback, including rejected calls.
pub const MAX_TERRAIN_CALLS: usize = 8;
/// Largest block-change subscription extent along each axis, in blocks.
pub const MAX_TERRAIN_CHANGE_EXTENT: u8 = 128;
/// Positions retained per change subscription between successful reads.
pub const MAX_TERRAIN_CHANGES: usize = 256;
/// Largest terrain query extent along each axis, in blocks.
pub const MAX_TERRAIN_EXTENT: u8 = 16;
/// Maximum cells in one terrain query.
pub const MAX_TERRAIN_CELLS: usize = (MAX_TERRAIN_EXTENT as usize).pow(3);
/// Maximum distinct terrain queries serviced for one mod per frame.
pub const MAX_TERRAIN_QUERIES: usize = 4;
/// Maximum region, block-change and block-search distance from the current player, along each axis. Column
/// reads have none.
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
/// Guest-memory bytes of one lowered column, and of every column one callback receives. Strings
/// count twice their UTF-8 length, the most any component string encoding needs.
pub const MAX_TERRAIN_COLUMN_BYTES: usize = 4 * 1024 * 1024;
/// Lowered bytes of the column answers held for every mod together. Equal requests share one.
pub const MAX_TERRAIN_RETAINED_COLUMN_BYTES: usize = 4 * MAX_TERRAIN_COLUMN_BYTES;
/// Page threshold for one column answer's block-entity NBT bytes; the first block entity left
/// may exceed it.
pub const MAX_TERRAIN_BLOCK_ENTITY_BYTES: usize = 1024 * 1024;
/// Page threshold for one column answer's lowered state records; the first state left may
/// exceed it.
pub const MAX_TERRAIN_STATE_BYTES: usize = 256 * 1024;
/// Most positions one `terrain.find-blocks` call returns, nearest first; it matches the
/// highlight capacity so one search can fill a scene.
pub const MAX_FOUND_BLOCKS: usize = crate::MAX_BLOCK_HIGHLIGHTS;
/// Most block identifiers one `terrain.find-blocks` search matches.
pub const MAX_FOUND_BLOCK_IDENTIFIERS: usize = 8;
/// Longest namespaced block identifier a block search accepts.
pub const MAX_BLOCK_IDENTIFIER_BYTES: usize = 128;
