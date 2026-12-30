use super::ChunkStore;
use crate::ShapeActor;
use crate::{BlockEntityKey, BlockEntityNbt, ChunkKey, CollisionRevisionError, SubChunkKey};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

#[derive(PartialEq)]
enum ActorGeometry<'a> {
    Shape(&'a ShapeActor),
    Overlays(&'a BlockEntityNbt),
}

/// Overlay picks depend on the saved states and faces, independent of their resolution cache.
fn geometry(nbt: &BlockEntityNbt) -> Option<ActorGeometry<'_>> {
    if nbt.cell_overlays().is_some() {
        Some(ActorGeometry::Overlays(nbt))
    } else {
        (nbt.shape_actor() != &ShapeActor::None).then_some(ActorGeometry::Shape(nbt.shape_actor()))
    }
}

impl ChunkStore {
    /// A single actor edit follows the same geometry rules as a column replacement.
    pub(super) fn reserve_actor_update(
        &self,
        chunk: ChunkKey,
        previous: Option<&BlockEntityNbt>,
        replacement: Option<&BlockEntityNbt>,
    ) -> Result<Option<u64>, CollisionRevisionError> {
        self.reserve_actor_change(
            chunk,
            previous.and_then(geometry) != replacement.and_then(geometry),
        )
    }

    /// Reserves a revision when replacing a scope changes geometry-bearing actor facts.
    pub(super) fn reserve_actor_replacement<'a>(
        &self,
        chunk: ChunkKey,
        scope: Option<SubChunkKey>,
        replacement: impl Iterator<Item = (BlockEntityKey, &'a BlockEntityNbt)>,
    ) -> Result<Option<u64>, CollisionRevisionError> {
        let replacement: BTreeMap<_, _> = replacement
            .filter_map(|(key, nbt)| Some((key, geometry(nbt)?)))
            .collect();
        let previous: BTreeMap<_, _> = match (self.chunks.get(&chunk), scope) {
            (Some(column), Some(key)) => column
                .sub_chunk_block_entities(key)
                .filter_map(|(key, nbt)| Some((key, geometry(nbt)?)))
                .collect(),
            (Some(column), None) => column
                .block_entities
                .iter()
                .filter_map(|(&key, nbt)| Some((key, geometry(nbt)?)))
                .collect(),
            (None, _) => BTreeMap::new(),
        };
        self.reserve_actor_change(chunk, previous != replacement)
    }

    /// Allocates before mutation so exhausted revision space cannot publish stale geometry.
    pub(super) fn reserve_actor_change(
        &self,
        chunk: ChunkKey,
        changed: bool,
    ) -> Result<Option<u64>, CollisionRevisionError> {
        if !changed {
            return Ok(None);
        }
        if self.collision_revisions.contains_key(&chunk) {
            return self.collision_revision_allocator.allocate().map(Some);
        }
        // Before column authority arrives, no revision will retire the cached snapshot.
        *self
            .collision_snapshot
            .lock()
            .expect("collision snapshot lock") = Default::default();
        Ok(None)
    }
}
