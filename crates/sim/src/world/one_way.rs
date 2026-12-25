use std::sync::Arc;

use super::CollisionRegistry;

impl CollisionRegistry {
    /// Marks a block whose shape stops an arriving body but does not push out one standing in
    /// its cell, as a door or trapdoor closing on a player. Returns whether the id is registered.
    pub fn set_one_way(&mut self, runtime_id: u32) -> bool {
        let Some(block) = Arc::make_mut(&mut self.blocks).get_mut(runtime_id) else {
            return false;
        };
        block.one_way = true;
        true
    }

    pub(super) fn is_one_way(&self, runtime_id: u64) -> bool {
        u32::try_from(runtime_id)
            .ok()
            .and_then(|id| self.physics(id))
            .is_some_and(|block| block.one_way)
    }
}
