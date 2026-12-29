use super::*;

impl WorldStream {
    /// Extends retained visibility; on true, swap `replacement` into `visible`. A due rebuild of
    /// a still-safe superset may finish on a later update. Keep the rebuild, scratch and both
    /// output buffers together between updates.
    pub fn update_cave_visible_sub_chunks(
        &self,
        camera: SubChunkKey,
        rebuild: &mut crate::CaveVisibilityRebuild,
        scratch: &mut crate::CaveVisibilityScratch,
        visible: &mut crate::CaveVisibleSet,
        replacement: &mut crate::CaveVisibleSet,
    ) -> bool {
        // Only a search from near terrain can prove any of it hidden: not one from a column the
        // player left behind, nor while a changed detail limit is still returning the air.
        let camera =
            if self.full_detail_limit_changing() || !self.borders_full_detail(camera.chunk()) {
                let below = self
                    .dimension_range(camera.dimension)
                    .map_or(i32::MIN, |range| range.base_sub_chunk_y.saturating_sub(1));
                SubChunkKey::new(camera.dimension, camera.x, below, camera.z)
            } else {
                camera
            };
        let rebuilt = rebuild.update(
            camera,
            &self.residency.connectivity,
            scratch,
            visible,
            replacement,
        );
        // Far air is not in the graph, so a column leaving near terrain can be cut off from the
        // camera while the renderer still draws it.
        let revision = self.leaving_revision();
        if rebuilt || scratch.keeps_stale(revision) {
            let shown = if rebuilt { replacement } else { visible };
            scratch.keep_visible(shown, rebuilt, revision, self.leaving_sections());
        }
        rebuilt
    }

    /// Reuses the caller's visibility buffers for the current connectivity graph.
    pub fn cave_visible_sub_chunks_into(
        &self,
        camera: SubChunkKey,
        scratch: &mut crate::CaveVisibilityScratch,
        visible: &mut crate::CaveVisibleSet,
    ) {
        crate::culling::fill_visible(camera, &self.residency.connectivity, scratch, visible);
    }
}
