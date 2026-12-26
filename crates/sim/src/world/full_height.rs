//! Blocks that collide over the whole height of the world, as the border block does.

use std::sync::Arc;

use world::{ChunkKey, SUB_CHUNK_SIDE};

use super::{
    Aabb, CollisionInstance, CollisionRegistry, PaletteWorld, Vec3, block_floor,
    collision::COLUMN_VERTICAL_LIMIT,
};

/// Runtime IDs of the full-height blocks, sorted.
#[derive(Debug, Clone, Default)]
pub(super) struct FullHeightBlocks(Arc<[u32]>);

impl FullHeightBlocks {
    fn contains(&self, runtime_id: u32) -> bool {
        let (Some(first), Some(last)) = (self.0.first(), self.0.last()) else {
            return false;
        };
        (*first..=*last).contains(&runtime_id) && self.0.binary_search(&runtime_id).is_ok()
    }

    /// The same blocks under other runtime IDs, or `None` if `translate` misses one.
    pub(super) fn translated(&self, translate: impl Fn(u32) -> Option<u32>) -> Option<Self> {
        let mut ids = self
            .0
            .iter()
            .copied()
            .map(translate)
            .collect::<Option<Vec<_>>>()?;
        ids.sort_unstable();
        Some(Self(ids.into()))
    }

    pub(super) fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl CollisionRegistry {
    /// Marks a block that also collides above and below itself, over its whole column. Returns
    /// whether the id is registered.
    pub fn set_full_height(&mut self, runtime_id: u32) -> bool {
        if self.physics(runtime_id).is_none() {
            return false;
        }
        if let Err(index) = self.full_height.0.binary_search(&runtime_id) {
            let mut ids = self.full_height.0.to_vec();
            ids.insert(index, runtime_id);
            self.full_height = FullHeightBlocks(ids.into());
        }
        true
    }
}

impl PaletteWorld<'_> {
    /// The columns of `chunk` that a full-height block fills and `query` meets.
    pub(super) fn full_height_instances(
        &self,
        query: Aabb,
        chunk: ChunkKey,
    ) -> Vec<CollisionInstance> {
        let blocks = &self.registry.full_height;
        let mut instances = Vec::new();
        if blocks.0.is_empty() {
            return instances;
        }
        let (Some(column), Ok(min), Ok(max)) = (
            self.store.chunk(chunk),
            block_floor(query.min),
            block_floor(query.max),
        ) else {
            return instances;
        };
        let side = SUB_CHUNK_SIDE as i32;
        let cells = |chunk: i32, axis: usize| {
            min[axis].max(chunk * side)..=max[axis].min(chunk * side + side - 1)
        };
        for section in column.shared_sub_chunks().values() {
            let Some(storage) = section.storages().first() else {
                continue;
            };
            if !storage
                .palette()
                .values()
                .iter()
                .any(|id| blocks.contains(*id))
            {
                continue;
            }
            for x in cells(chunk.x, 0) {
                for z in cells(chunk.z, 2) {
                    let filling = (0..SUB_CHUNK_SIDE as u8).find_map(|y| {
                        storage
                            .runtime_id((x & 15) as u8, y, (z & 15) as u8)
                            .filter(|id| blocks.contains(*id))
                    });
                    let Some(runtime_id) = filling else {
                        continue;
                    };
                    let [west, north] = [x, z].map(f64::from);
                    let shape = Aabb::new(
                        Vec3::new(west, -COLUMN_VERTICAL_LIMIT, north),
                        Vec3::new(west + 1.0, COLUMN_VERTICAL_LIMIT, north + 1.0),
                    );
                    let block = Some([x, 0, z]);
                    if shape.intersects(query)
                        && instances
                            .iter()
                            .all(|known: &CollisionInstance| known.block != block)
                    {
                        instances.push(CollisionInstance {
                            shape,
                            block,
                            runtime_id: Some(runtime_id),
                            cell_has_scaffolding: Some(false),
                            powder_snow: false,
                        });
                    }
                }
            }
        }
        instances
    }
}

#[cfg(test)]
mod tests {
    use world::{BlockUpdate, ChunkStore, SubChunkKey};

    use super::*;
    use crate::CollisionWorld;

    const BORDER: u32 = 7;

    /// A border block at `(3, 70, 15)` in an otherwise empty column.
    fn bordered(full_height: bool) -> (ChunkStore, CollisionRegistry) {
        let mut registry = CollisionRegistry::new();
        registry.register(0, []).unwrap();
        let tall = Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.5, 1.0));
        registry.register(BORDER, [tall]).unwrap();
        assert!(!registry.set_full_height(8));
        if full_height {
            assert!(registry.set_full_height(BORDER));
        }
        let mut store = ChunkStore::new();
        store.mark_chunk_loaded(ChunkKey::new(0, 0, 0)).unwrap();
        store.mark_chunk_loaded(ChunkKey::new(0, 0, 1)).unwrap();
        let update = BlockUpdate::new(3, 6, 15, 0, BORDER);
        store
            .update_block(SubChunkKey::new(0, 0, 4, 0), update, 0)
            .unwrap();
        (store, registry)
    }

    fn boxes_at(world: &impl CollisionWorld, y: f64, z: f64) -> Vec<Aabb> {
        let query = Aabb::new(Vec3::new(3.2, y, z), Vec3::new(3.8, y + 1.8, z + 0.6));
        let found = world.collision_boxes(query).unwrap().value;
        let mut visited = Vec::new();
        world
            .visit_colliders(query, &mut |shape| {
                visited.push(shape);
                std::ops::ControlFlow::Continue(())
            })
            .unwrap();
        assert_eq!(visited, found);
        found
    }

    #[test]
    fn a_full_height_block_collides_over_its_whole_column() {
        let (store, registry) = bordered(true);
        let world = PaletteWorld::for_movement(&store, &registry, 0);
        for y in [-200.0, 0.2, 68.0, 71.6, 300.0] {
            for z in [14.8, 15.2, 15.8] {
                let found = boxes_at(&world, y, z);
                assert_eq!(found.len(), 1, "{y} {z}");
                assert_eq!([found[0].min.x, found[0].min.z], [3.0, 15.0]);
                assert_eq!([found[0].max.x, found[0].max.z], [4.0, 16.0]);
                assert!(found[0].min.y < -1.0e6 && found[0].max.y > 1.0e6);
                assert_eq!(boxes_at(&world.snapshot().unwrap(), y, z), found);
            }
            assert!(boxes_at(&world, y, 14.3).is_empty(), "{y}");
            assert!(boxes_at(&world, y, 16.1).is_empty(), "{y}");
        }
        assert_eq!(boxes_at(&world, 70.0, 15.2).len(), 2, "its own shape stays");
    }

    #[test]
    fn other_blocks_collide_only_in_their_cell() {
        let (store, registry) = bordered(false);
        let world = PaletteWorld::for_movement(&store, &registry, 0);
        assert!(boxes_at(&world, 300.0, 15.2).is_empty());
        assert_eq!(boxes_at(&world, 70.0, 15.2).len(), 1);
    }
}
