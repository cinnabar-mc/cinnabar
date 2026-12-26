//! CPU-built block models, atlas data, and overlay vertices.
//!
//! Models are authored in code against the carrier's atlas; break-crack overlays and
//! sign text share the same vertex path. Geometry the pinned pack does not define is
//! marked provisional in its module and needs native measurement.

mod artwork;
mod atlas;
mod banner;
mod beam;
mod bed;
mod bell;
mod book;
mod chalkboard;
mod chest;
mod conduit;
mod crack;
mod crystal_beam;
mod dragon_death;
pub mod draw_ranges;
mod frame;

#[cfg(test)]
mod head_item_tests;
mod heads;
mod held;
mod items;
mod loyalty_rope;
pub mod mesh;
mod overlay_item;
mod piston;
mod portal;
mod pot;
mod scene;
pub mod selection;
mod shulker;
mod sign;
mod skull;
mod statue;

pub use artwork::{BlockEntityArtworkPreparer, PreparedBlockEntityArtwork};
pub use atlas::{
    AtlasRect, BlockEntityAtlas, DynamicCanvas, MAP_CELL, MIN_DYNAMIC_ATLAS_WIDTH, TEXT_CELL,
    TEXT_SLOT_COUNT, TextureRef,
};
pub use banner::{BannerLayer, BannerModel, BannerMount};
pub use beam::BeaconModel;
pub use bed::{BedModel, DEFAULT_BED_DYE, bed_color, bed_crack_shape};
pub use bell::{BellAttachment, BellModel};
pub use book::{BookPose, EnchantingBook};
pub use chalkboard::ChalkboardModel;
pub use chest::{ChestModel, ChestPair, ChestVariant, CopperAge, lid_angle_radians};
pub use conduit::ConduitModel;
pub use crack::{
    CrackQuad, CrackShape, CrackShapeCache, crack_shape_for_block, crack_shape_from_template,
    crack_texture_name,
};
pub use crystal_beam::CrystalBeamModel;
pub use dragon_death::DragonDeathModel;
pub use frame::{
    FramedMap, ITEM_FRAME_PANEL_FRONT_PIXELS, ITEM_FRAME_ROTATION_STEP_DEGREES, ItemFrameModel,
    item_frame_block_transform, item_frame_item_transform,
};

pub use held::{
    ChestVariantKey, HeldBlockEntity, HeldBlockEntityModel, PreparedHeldBlockModels,
    held_block_entity_model,
};
pub use items::{
    ITEM_HOLDER_REACH_BLOCKS, PLACED_ITEM_REACH, StaticItemPlacement, StaticItemPlacements,
    matrix_rows,
};
pub use loyalty_rope::LoyaltyRopeModel;
pub use mesh::{
    BLOCK_ENTITY_VERTEX_WORDS, BlockEntityVertex, Facing, MAX_BLOCK_ENTITY_VERTICES,
    model_matrix as block_matrix,
};
pub use overlay_item::overlay_item_transform;
pub use piston::PistonArmModel;
pub use pot::{DecoratedPotModel, sherd_pattern};
pub use scene::{
    AnimatedRanges, BLOCK_ENTITY_REACH_BLOCKS, BlockEntityAtlasImage, BlockEntityFrame,
    BlockEntityKind, BlockEntityLight, BlockEntityScene, BlockEntitySubmission, CrackInstance,
    SceneClock, WorldBox, beacon_beam_box, block_reach_box,
};
pub use selection::{BLOCK_SELECTION_VERTICES_PER_EDGE, BlockSelectionFrame, BlockSelectionTarget};
pub use shulker::ShulkerModel;
pub use sign::{SignFace, SignModel, SignMount};
pub use skull::{SkullKind, SkullModel, SkullMount, floor_yaw_degrees, skull_geometry};
pub use statue::{Oxidation, StatueModel, StatuePose};
