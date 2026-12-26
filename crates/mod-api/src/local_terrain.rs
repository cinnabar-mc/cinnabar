//! Block observations of the open local world, independent of what the client has loaded.
use std::sync::Arc;

/// Longest side of one region, in blocks.
pub const MAX_EXTENT: u8 = 16;
/// Queries one world answers at a time, shared by every mod.
pub const MAX_QUERIES: usize = 4;
/// Cells in the largest region.
pub const MAX_CELLS: usize = (MAX_EXTENT as usize).pow(3);
/// Total bytes of block names and states in one region.
pub const MAX_METADATA_BYTES: usize = 128 * 1024;
/// Bytes in one block name.
pub const MAX_NAME_BYTES: usize = 256;
/// Bytes in one block's state JSON.
pub const MAX_STATE_BYTES: usize = 4096;
/// Largest distance of a region's minimum from the origin on each axis, in blocks.
pub const MAX_COORDINATE: u32 = 30_000_000;
/// Overworld, Nether and End, numbered from 0 as the protocol does.
pub const DIMENSIONS: usize = 3;
/// A cell the server could not observe, which is never air.
pub const UNKNOWN: u16 = u16::MAX;

/// The blocks to observe in one dimension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub dimension: i32,
    pub min: [i32; 3],
    pub size: [u8; 3],
    /// Loads and ticks the region's chunks while it is read.
    pub load: bool,
}

impl Query {
    /// Whether the dimension, position and size are within the limits.
    pub fn valid(&self) -> bool {
        usize::try_from(self.dimension).is_ok_and(|dimension| dimension < DIMENSIONS)
            && self
                .min
                .iter()
                .all(|min| min.unsigned_abs() <= MAX_COORDINATE)
            && self.size.iter().all(|side| (1..=MAX_EXTENT).contains(side))
    }

    /// Cells in the region.
    pub fn cells(&self) -> usize {
        self.size.iter().map(|side| usize::from(*side)).product()
    }
}

/// A block name with its states as canonical JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockState {
    pub name: String,
    pub states: String,
}

/// One complete scan, which can span server ticks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    /// Numbers the world opening that was scanned.
    pub session: u64,
    /// Changes with the contents, across every query of the session.
    pub revision: u64,
    pub palette: Vec<BlockState>,
    /// Palette indices or [`UNKNOWN`], ordered by x, then z, then y.
    pub cells: Vec<u16>,
}

/// Why a region cannot be read now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unavailable,
    BudgetExhausted,
}

/// The open local world, as mods observe it.
pub trait Source: Send + Sync {
    /// The latest scan of a valid `query`, or none until its first one completes. Never waits on
    /// the server. The query is scanned for as long as it keeps being read.
    fn read(&self, query: &Query) -> Result<Option<Arc<Region>>, Error>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_must_stay_within_the_limits() {
        let far = MAX_COORDINATE as i32;
        for (dimension, min, size, valid) in [
            (0, [-far, 0, far], [1, MAX_EXTENT, 1], true),
            (DIMENSIONS as i32 - 1, [0; 3], [1; 3], true),
            (-1, [0; 3], [1; 3], false),
            (DIMENSIONS as i32, [0; 3], [1; 3], false),
            (0, [0, 0, far + 1], [1; 3], false),
            (0, [i32::MIN, 0, 0], [1; 3], false),
            (0, [0; 3], [1, 0, 1], false),
            (0, [0; 3], [1, 1, MAX_EXTENT + 1], false),
        ] {
            let query = Query {
                dimension,
                min,
                size,
                load: false,
            };
            assert_eq!(query.valid(), valid, "{query:?}");
        }
    }
}
