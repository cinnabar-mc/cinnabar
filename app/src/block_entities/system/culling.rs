//! Skips geometry preparation outside the view or in sections the cave graph hides.

use bevy::math::Mat4;
use render_model::{
    BLOCK_ENTITY_REACH_BLOCKS, BlockEntityKind, BlockEntityScene, ITEM_HOLDER_REACH_BLOCKS,
    WorldBox, beacon_beam_box, block_reach_box,
};
use world::SubChunkKey;

use super::super::describe::Template;
use crate::runtime::visibility::CaveVisibilityCache;

/// One frame's block-entity preparation work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct BlockEntityWork {
    /// Described entities within the scan radius.
    pub(super) candidates: u32,
    /// Candidates prepared for drawing; the rest only advanced their state and canvases.
    pub(super) prepared: u32,
}

impl BlockEntityWork {
    /// Counts a candidate and returns whether it must be prepared this frame.
    pub(super) fn admit(
        &mut self,
        culling: Option<&CaveCulling<'_, impl Fn(SubChunkKey) -> bool>>,
        clip_from_world: Option<Mat4>,
        bounds: Option<DrawBounds>,
    ) -> bool {
        let prepare = bounds.is_none_or(|bounds| {
            let DrawBounds { low, high, .. } = bounds;
            clip_from_world.is_none_or(|matrix| {
                render_model::visibility_bounds::box_intersects_view(matrix, low, high)
            }) && !(bounds.occludable && culling.is_some_and(|culling| culling.hides(low, high)))
        });
        self.candidates += 1;
        self.prepared += u32::from(prepare);
        prepare
    }
}

/// A world box holding everything one block entity may draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DrawBounds {
    pub(super) low: [f32; 3],
    pub(super) high: [f32; 3],
    /// Whether terrain may hide it; beams rise past the sections terrain culling knows.
    pub(super) occludable: bool,
}

impl DrawBounds {
    /// Bounds that terrain may hide.
    fn local((low, high): WorldBox) -> Self {
        Self {
            low,
            high,
            occludable: true,
        }
    }
}

/// The bounds of `template` at `block` with the geometry `scene` has installed; `None` when it
/// may draw anywhere.
pub(super) fn bounds(
    scene: &BlockEntityScene,
    template: &Template,
    block: [i32; 3],
) -> Option<DrawBounds> {
    let reach = match template {
        // Servers choose the size and offset of overlay items.
        Template::OverlayItems(_) => return None,
        Template::Beacon { .. } => {
            let (low, high) = beacon_beam_box(block);
            return Some(DrawBounds {
                low,
                high,
                occludable: false,
            });
        }
        Template::Static(kind) => return kind_bounds(scene, kind, block),
        Template::ItemFrame { .. } | Template::FlowerPot { .. } | Template::Campfire { .. } => {
            ITEM_HOLDER_REACH_BLOCKS
        }
        Template::Bell { .. }
        | Template::Conduit { .. }
        | Template::Chest(_)
        | Template::Shulker(_)
        | Template::PistonArm { .. }
        | Template::Sign { .. }
        | Template::EnchantTable => BLOCK_ENTITY_REACH_BLOCKS,
    };
    Some(DrawBounds::local(block_reach_box(block, reach)))
}

/// [`bounds`] for a model that needs no per-frame resolution.
pub(super) fn kind_bounds(
    scene: &BlockEntityScene,
    kind: &BlockEntityKind,
    block: [i32; 3],
) -> Option<DrawBounds> {
    scene.cull_box(kind, block).map(DrawBounds::local)
}

/// The actor rule for block entities: hide only with a result for the current camera section
/// and connectivity generation, when every section within reach is known and unreached.
pub(super) struct CaveCulling<'a, K> {
    cave: &'a CaveVisibilityCache,
    camera: SubChunkKey,
    generation: u64,
    known: K,
}

impl<'a, K: Fn(SubChunkKey) -> bool> CaveCulling<'a, K> {
    pub(super) fn new(
        cave: &'a CaveVisibilityCache,
        camera: SubChunkKey,
        generation: u64,
        known: K,
    ) -> Self {
        Self {
            cave,
            camera,
            generation,
            known,
        }
    }

    /// Whether every section touched by conservative bounds is known and unreached.
    fn hides(&self, low: [f32; 3], high: [f32; 3]) -> bool {
        self.cave
            .hides_box(self.camera, self.generation, &self.known, low, high)
    }
}

#[cfg(test)]
#[path = "culling_tests.rs"]
mod tests;
