use super::*;

impl ChunkStore {
    /// Shares one snapshot until authority, palettes or geometry-bearing actors change. A new
    /// snapshot shares every region of columns that has not been edited since the last one.
    /// Biome edits do not renew it, so its biomes may be out of date.
    pub fn collision_snapshot(&self) -> Arc<Self> {
        let mut cached = self
            .collision_snapshot
            .lock()
            .expect("collision snapshot lock");
        if let Some(snapshot) = cached.upgrade() {
            return snapshot;
        }
        let snapshot = Arc::new(Self {
            chunks: self.chunks.clone(),
            loaded_chunks: self.loaded_chunks.clone(),
            authoritative_sub_chunks: self.authoritative_sub_chunks.clone(),
            collision_revisions: self.collision_revisions.clone(),
            collision_generation: next_content_revision(),
            collision_revision_allocator: Arc::clone(&self.collision_revision_allocator),
            collision_snapshot: Mutex::default(),
            content: ContentRevisions::default(),
            simulation_tick: self.simulation_tick,
            moving_pistons: self.moving_pistons.clone(),
            open_lids: self.open_lids.clone(),
            skipped_block_entities: self.skipped_block_entities,
        });
        *cached = Arc::downgrade(&snapshot);
        snapshot
    }

    /// Leaves historical snapshots owned only by their prediction frames.
    pub(super) fn invalidate_collision_snapshot(&mut self) {
        *self
            .collision_snapshot
            .get_mut()
            .expect("collision snapshot lock") = Weak::new();
    }
}

#[cfg(test)]
mod tests;
