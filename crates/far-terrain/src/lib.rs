//! Far-terrain level of detail from terrain the server sent: per-column vertical summaries,
//! their caches and the bounds that govern them. Bevy-free; rendering lives in `render`.

pub mod config;

mod budget;
mod cache;
mod colours;
mod disk;
mod extract;
mod handoff;
mod identity;
mod publication;
mod quad;
mod reduce;
mod region;
mod store;
mod summary;
mod surface;
mod surface_slice;
mod tile_colours;
mod tile_coverage;
mod tile_mesh;
mod tile_set;
mod tiles;

pub use budget::SummaryBudget;
pub use cache::{FarTerrainCache, RetiringSession};
pub use disk::{DiskBounds, DiskCache, DiskEvent, ResolutionIntent};
pub use identity::{NamespaceKey, ServerKey, WorldKey};
pub use publication::{EmptyReceipts, TerrainPublication, TerrainTarget};
pub use quad::{
    FACE_DOWN, FACE_NEGATIVE_X, FACE_NEGATIVE_Z, FACE_POSITIVE_X, FACE_POSITIVE_Z, FACE_UP,
    FarQuad, PackedQuad, QUAD_CELL_BITS, QUAD_FACE_BITS, QUAD_HEIGHT_BITS, QUAD_OPACITY_BITS,
    QUAD_TRANSLUCENT_CELL_BITS, split_translucent_code,
};
pub use region::{
    REGION_SIDE, RegionDecodeError, RegionPos, decode_region, encode_region, region_index,
};

pub use colours::SurfaceColours;
pub use config::FarTerrainConfig;
pub use extract::{ColumnSnapshot, SurfaceContext, SurfaceScan, TerrainForm, summarise_column};
pub use handoff::{
    HANDOFF_DEPTH_SHIFT, HANDOFF_DIRECTION_SHIFT, HANDOFF_DURATION, HANDOFF_FAR, HANDOFF_NEAR,
    HANDOFF_OVER_NEAR, HANDOFF_RANK_BLOCKS, HANDOFF_STEPS, HANDOFF_YIELDS, Handoff,
    TerrainHandoffs,
};
pub use store::{Admission, ColumnPos, SummaryStore, Versioned};
pub use summary::{
    COLUMN_CELLS, COLUMN_SIDE, ColumnSpan, ColumnSummary, EncodedSummary, MAX_COLUMN_SPANS,
    MaterialId, SpanKind, SpanLight, SummaryDecodeError,
};
pub use surface::{SurfaceColumn, SurfacePalette, SurfaceResolver, SurfaceRun, surface_similarity};
pub use surface_slice::SurfaceSlice;
pub use tile_coverage::TileCoverage;
pub use tile_mesh::{TileGrid, TileMesh, mesh_tile};
pub use tile_set::{BuiltTile, FarTiles, TileBuild};
pub use tiles::{NearMask, TileKey, TileLimits, TileView, select_tiles};
