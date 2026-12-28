//! Dropped-item scene data: extruded sprite meshes drawn as world-space instances.

use std::sync::Arc;

mod atlas;
mod block;
mod bounds;
mod budget;
mod carried;
mod cost;
mod culling;
mod mesh;
mod minecart;
pub(crate) mod native;
mod rope;
pub use atlas::atlas_layer_limit;
pub use block::block_mesh;
pub(crate) use bounds::ROUNDING_ALLOWANCE;
pub use bounds::{DroppedItemBounds, DroppedItemCullView, DroppedItemFrustum};
pub use budget::ItemModelBudget;
pub use carried::{enderman_carried_block_transform, snow_golem_pumpkin_transform};
pub use cost::{ItemModelCost, block_quad_vertex_count};
pub use minecart::{MINECART_DEFAULT_DISPLAY_OFFSET, minecart_display_block_transform};

pub use mesh::{
    ITEM_MESH_VERTEX_BYTES, ItemMeshVertex, cube_mesh, extruded_sprite_mesh,
    native_dropped_sprite_mesh,
};
pub use native::{
    DroppedItemPose, DroppedItemShape, DroppedItemSpawnPose, mod_dropped_item_transform,
    native_dropped_item_transform,
};
pub use rope::{rope_color, rope_point, rope_ribbon};

/// Maximum source extent shared by item preparation and texture upload.
pub const MAX_ITEM_SPRITE_SIDE: u32 = assets::texture::policy::MAX_TEXTURE_SIDE;
/// Minimum physical layer size for the dropped-item array.
pub const MIN_ITEM_ATLAS_SIDE: u32 = 32;
/// Cap on GPU layers, including the reserved white layer.
pub const MAX_ITEM_LAYERS: usize = 512;
pub const MAX_DROPPED_ITEM_INSTANCES: usize = 1_024;
pub const MAX_DYNAMIC_ITEM_VERTICES: usize = 65_536;
/// Distinct block and sky light pairs that dynamic geometry can be drawn with.
pub const DYNAMIC_LIGHT_LEVELS: usize = 16 * 16;

/// Light levels for the dynamic vertices from the previous run's end up to `end`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DynamicLightRun {
    pub end: u32,
    pub block: u8,
    pub sky: u8,
}
/// Layer 0 is always opaque white so untextured dynamic geometry (lines) can use it.
pub const WHITE_LAYER: u32 = 0;

/// Geometry an instance can reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DroppedItemModel {
    /// Reclaimed atlas slot; live model indices on either side remain unchanged.
    Vacant,
    /// Legacy centered slab used by static placements, not native item actors.
    Sprite(DroppedItemSprite),
    /// Vanilla tessellated sprite frame after the ordinary dropped-item default transform.
    NativeSprite(DroppedItemSprite),
    Cube(DroppedItemCube),
    Block(DroppedItemBlock),
}

/// One drawn copy of a model: `world_from_item` maps the unit model into the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DroppedItemInstance {
    pub model: u32,
    pub world_from_item: [[f32; 4]; 3],
    /// World-space part of the position that rounding `world_from_item` to 32 bits took away,
    /// for drawing only.
    pub position_remainder: [f32; 3],
    pub block_level: u32,
    pub sky_level: u32,
    /// Packed RGBA8 colour blended over the lit result (see `pack_overlay_rgba8`); 0 disables it.
    pub overlay_rgba8: u32,
    /// Draws vanilla's item glint across the model's sprite.
    pub glint: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerrainItemTransition {
    pub key: world::SubChunkKey,
    pub generation: u64,
    pub visible: bool,
}

/// A candidate whose visibility follows its ordered terrain publications.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainItemInstance {
    pub instance: DroppedItemInstance,
    pub visible: bool,
    pub transitions: Arc<[TerrainItemTransition]>,
}

/// Builds `world_from_item` from a centre, yaw about +Y (radians), and uniform scale.
#[must_use]
pub fn dropped_item_transform(center: [f32; 3], yaw_radians: f32, scale: f32) -> [[f32; 4]; 3] {
    dropped_item_transform_oriented(center, 0.0, yaw_radians, 0.0, scale)
}

/// Builds `world_from_item` from a centre, `Ry(yaw) · Rx(pitch) · Rz(roll)` in radians — roll
/// about Z, then pitch about X, then yaw about Y, all in world axes — and uniform scale.
#[must_use]
pub fn dropped_item_transform_oriented(
    center: [f32; 3],
    pitch_radians: f32,
    yaw_radians: f32,
    roll_radians: f32,
    scale: f32,
) -> [[f32; 4]; 3] {
    let (pitch_sin, pitch_cos) = pitch_radians.sin_cos();
    let (yaw_sin, yaw_cos) = yaw_radians.sin_cos();
    let (roll_sin, roll_cos) = roll_radians.sin_cos();
    [
        [
            (yaw_cos * roll_cos + yaw_sin * pitch_sin * roll_sin) * scale,
            (-yaw_cos * roll_sin + yaw_sin * pitch_sin * roll_cos) * scale,
            (yaw_sin * pitch_cos) * scale,
            center[0],
        ],
        [
            (pitch_cos * roll_sin) * scale,
            (pitch_cos * roll_cos) * scale,
            (-pitch_sin) * scale,
            center[1],
        ],
        [
            (-yaw_sin * roll_cos + yaw_cos * pitch_sin * roll_sin) * scale,
            (yaw_sin * roll_sin + yaw_cos * pitch_sin * roll_cos) * scale,
            (yaw_cos * pitch_cos) * scale,
            center[2],
        ],
    ]
}

/// Packed RGBA8 multiplier that leaves a texel unchanged.
pub const OPAQUE_WHITE: u32 = 0xffff_ffff;

/// Returns the pixels and tint that draw a material tile without its `flags`.
///
/// An overlay mask's alpha weights the tint instead of covering the face, as on terrain, so the
/// tint is baked in and every texel is opaque, except those an alpha-tested material discards.
#[must_use]
pub fn material_tile(rgba8: &[u8], tint: u32, flags: u32) -> (Arc<[u8]>, u32) {
    if flags & assets::MATERIAL_FLAG_OVERLAY_MASK == 0 {
        return (Arc::from(rgba8), tint);
    }
    let alpha_tested = flags & assets::MATERIAL_FLAG_ALPHA_CUTOUT != 0;
    let mut pixels = rgba8.to_vec();
    for [red, green, blue, alpha] in pixels.as_chunks_mut::<4>().0 {
        let weight = u32::from(*alpha);
        for (channel, tint) in [red, green, blue].into_iter().zip(tint.to_le_bytes()) {
            let scale = 255 * 255 - weight * u32::from(255 - tint);
            *channel = ((u32::from(*channel) * scale + 255 * 255 / 2) / (255 * 255)) as u8;
        }
        let discarded = alpha_tested && *alpha < assets::texture::ALPHA_TEST_THRESHOLD;
        *alpha = if discarded { 0 } else { 255 };
    }
    (pixels.into(), OPAQUE_WHITE)
}

/// One item texture; identical sprites share a layer through their index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DroppedItemSprite {
    pub width: u32,
    pub height: u32,
    pub rgba8: Arc<[u8]>,
}

/// A block as a unit cube: six square RGBA8 tiles in `West, East, Down, Up, North, South` order,
/// each multiplied by a packed RGBA8 tint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DroppedItemCube {
    pub tile: u32,
    pub faces: [Arc<[u8]>; 6],
    pub tints: [u32; 6],
}

/// A centered block mesh retaining its world templates and material tiles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DroppedItemBlock {
    pub materials: Arc<[(DroppedItemSprite, u32)]>,
    pub quads: Arc<[assets::ModelQuad]>,
    pub rotation: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    const TINT: [u8; 3] = [121, 192, 90];

    fn tile(texels: &[[u8; 4]], flags: u32) -> (Vec<u8>, u32) {
        let [red, green, blue] = TINT;
        let (pixels, tint) =
            material_tile(texels.as_flattened(), rope_color(red, green, blue), flags);
        (pixels.to_vec(), tint)
    }

    #[test]
    fn overlay_mask_alpha_weights_the_tint_and_leaves_no_holes() {
        let texels = [
            [100, 150, 200, 0],
            [100, 150, 200, 255],
            [255, 255, 255, 51],
        ];
        let (pixels, tint) = tile(&texels, assets::MATERIAL_FLAG_OVERLAY_MASK);
        assert_eq!(tint, OPAQUE_WHITE, "the tint is already in the pixels");
        assert_eq!(
            pixels,
            [
                [100, 150, 200, 255],
                [47, 113, 71, 255],
                [228, 242, 222, 255]
            ]
            .concat()
        );
    }

    #[test]
    fn alpha_tested_overlay_masks_keep_the_holes_terrain_draws() {
        let threshold = assets::texture::ALPHA_TEST_THRESHOLD;
        let flags = assets::MATERIAL_FLAG_OVERLAY_MASK | assets::MATERIAL_FLAG_ALPHA_CUTOUT;
        let texels = [[0, 0, 0, threshold - 1], [0, 0, 0, threshold]];
        assert_eq!(tile(&texels, flags).0, [0, 0, 0, 0, 0, 0, 0, 255]);
    }

    #[test]
    fn unmasked_tiles_keep_their_coverage_and_tint() {
        let [red, green, blue] = TINT;
        let texels = [[100, 150, 200, 0], [100, 150, 200, 255]];
        for flags in [0, assets::MATERIAL_FLAG_ALPHA_CUTOUT] {
            assert_eq!(
                tile(&texels, flags),
                (texels.concat(), rope_color(red, green, blue))
            );
        }
    }
}
