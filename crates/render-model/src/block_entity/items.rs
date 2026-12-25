//! Items that block entities hold in the world (frames, campfires), handed to the dropped-item
//! renderer instead of a second item mesher.

use std::sync::Arc;

use glam::Mat4;

/// Model units from its origin that a placed item's model is assumed to stay within when its
/// holder is culled. A model reaching further is drawn anyway.
pub const PLACED_ITEM_REACH: f32 = 1.0;

/// Blocks past its own block that an item frame, flower pot or campfire draws its items into
/// while their models stay within [`PLACED_ITEM_REACH`].
pub const ITEM_HOLDER_REACH_BLOCKS: i32 = 1;

/// One item to draw at a fixed pose.
#[derive(Clone, Debug, PartialEq)]
pub struct StaticItemPlacement {
    pub identifier: Arc<str>,
    pub metadata: u32,
    /// Cloth colors and masks retained from the contained shield stack.
    pub shield_pattern: Option<Arc<render_api::ShieldPattern>>,
    /// The contained armor's trim, drawn over its icon as every item drawer shows it.
    pub trim: Option<render_api::ItemTrim>,
    /// A retained sequential block identity whose dedicated pot-content model is drawn.
    /// `None` selects the ordinary carried model or item sprite.
    pub potted_block: Option<u32>,
    /// A frame's canonical block visual, before selecting its compatible carried geometry.
    pub carried_block: Option<assets::BlockVisualId>,
    /// Allows block geometry for frames; campfire items keep their flat sprites.
    pub allow_block_models: bool,
    /// Maps the unit item model into the world.
    pub world_from_item: [[f32; 4]; 3],
    /// Maps a cube or block model into the world when the holder poses blocks apart from
    /// sprites, as item frames do; `None` uses `world_from_item`.
    pub world_from_block: Option<[[f32; 4]; 3]>,
    /// Fixed light levels; `None` samples the world at the item.
    pub light: Option<(u8, u8)>,
}

/// The frame's placements, replaced every update by the block-entity presentation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StaticItemPlacements(pub Vec<StaticItemPlacement>);

/// The top three rows of `matrix`, the layout the dropped-item renderer reads.
#[must_use]
pub fn matrix_rows(matrix: Mat4) -> [[f32; 4]; 3] {
    let columns = matrix.to_cols_array_2d();
    std::array::from_fn(|row| std::array::from_fn(|column| columns[column][row]))
}

#[cfg(test)]
mod tests {
    use glam::Vec3;

    use super::*;

    #[test]
    fn rows_reproduce_the_affine_transform() {
        let matrix = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0))
            * Mat4::from_scale(Vec3::new(2.0, 3.0, 4.0));
        let rows = matrix_rows(matrix);
        assert_eq!(rows[0], [2.0, 0.0, 0.0, 1.0]);
        assert_eq!(rows[1], [0.0, 3.0, 0.0, 2.0]);
        assert_eq!(rows[2], [0.0, 0.0, 4.0, 3.0]);
    }
}
