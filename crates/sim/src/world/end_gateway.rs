use std::sync::Arc;

use super::{ActorMover, BlockPhysics, CollisionRegistry, PaletteWorld};

impl CollisionRegistry {
    /// Marks an End gateway, which has no shape of its own and collides by dimension and mover.
    /// Returns whether the id is registered.
    pub fn set_end_gateway(&mut self, runtime_id: u32) -> bool {
        let Some(block) = Arc::make_mut(&mut self.blocks).get_mut(runtime_id) else {
            return false;
        };
        block.end_gateway = true;
        true
    }
}

impl PaletteWorld<'_> {
    /// Whether `mover` meets `block` as an End gateway's full cube. Only in the End does one let
    /// a player through, and never a mount.
    pub(super) fn end_gateway_blocks(&self, block: &BlockPhysics, mover: ActorMover) -> bool {
        block.end_gateway
            && (self.dimension != world::END_DIMENSION_ID || mover == ActorMover::Boat)
    }
}
