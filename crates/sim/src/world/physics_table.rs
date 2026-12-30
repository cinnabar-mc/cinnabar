//! Runtime-ID keyed block physics with indexed lookups for sequential ID spaces.

use super::{Aabb, BlockPhysics, CollisionIdSpace, CollisionRegistry};
use std::{collections::HashMap, sync::Arc};

/// Sequential runtime IDs below this bound are stored in a directly indexed slot.
/// Bedrock's sequential palettes stay far below it; larger IDs still fall back to the map.
const DENSE_RUNTIME_ID_LIMIT: u32 = 1 << 16;

/// Carrier rows are shared by both ID spaces. Session entries stay in each view's sparse map.
#[derive(Debug, Clone)]
pub(super) struct PhysicsTable {
    dense: Arc<Vec<Option<BlockPhysics>>>,
    hashes: Option<assets::NetworkHashIndex>,
    sparse: HashMap<u32, BlockPhysics>,
    dense_limit: u32,
    shape_sets: Vec<Arc<[Aabb]>>,
}

impl CollisionRegistry {
    /// Shares a complete sequential carrier with its hashed view. Session rows stay independent.
    pub fn hashed_view(&mut self, carrier: &assets::PhysicsRegistry) -> Option<Self> {
        if self.identity.id_space != CollisionIdSpace::Sequential
            || self.identity.preg_sha256 != carrier.sha256()
            || self.identity.protocol != carrier.protocol()
            || self.blocks.dense.len() != carrier.len()
            || !self.blocks.sparse.is_empty()
            || self.blocks.dense.iter().any(Option::is_none)
        {
            return None;
        }
        for ids in Arc::make_mut(&mut self.shape_state_ids).values_mut() {
            ids[1] = carrier.by_sequential_id(ids[0])?.network_hash;
        }
        Arc::make_mut(&mut self.blocks).dense_limit = carrier.len() as u32;
        let mut view = self.clone();
        view.identity.id_space = CollisionIdSpace::Hashed;
        view.full_height = self
            .full_height
            .translated(|id| Some(carrier.by_sequential_id(id)?.network_hash))?;
        view.air_runtime_id = carrier
            .by_sequential_id(self.air_runtime_id)
            .filter(|row| {
                row.shapes.as_ref().is_some_and(|shapes| {
                    shapes.flags.contains(assets::block_shapes::ShapeFlags::AIR)
                })
            })
            .map_or(0, |row| row.network_hash);
        view.unloaded_section_runtime_id = self
            .unloaded_section_runtime_id
            .and_then(|id| carrier.by_sequential_id(id))
            .map(|row| row.network_hash);
        let blocks = Arc::make_mut(&mut view.blocks);
        blocks.hashes = Some(carrier.network_hashes().clone());
        blocks.dense_limit = 0;
        Some(view)
    }

    /// Resolves carried geometry in the same ID space as the surrounding palette.
    pub(super) fn shape_physics(&self, state: &[u8; 32]) -> Option<&BlockPhysics> {
        let ids = self.shape_state_ids.get(state)?;
        self.physics(match self.identity.id_space {
            CollisionIdSpace::Sequential => ids[0],
            CollisionIdSpace::Hashed => ids[1],
        })
    }
}

/// All coordinates participate, including the sign bit of zero.
fn shape_bits(shapes: &[Aabb]) -> impl Iterator<Item = u64> + '_ {
    shapes.iter().flat_map(|shape| {
        [
            shape.min.x,
            shape.min.y,
            shape.min.z,
            shape.max.x,
            shape.max.y,
            shape.max.z,
        ]
        .map(f64::to_bits)
    })
}

impl PhysicsTable {
    /// An empty table laid out for `id_space`.
    pub(super) fn new(id_space: CollisionIdSpace) -> Self {
        Self {
            dense: Arc::default(),
            hashes: None,
            sparse: HashMap::new(),
            dense_limit: match id_space {
                CollisionIdSpace::Sequential => DENSE_RUNTIME_ID_LIMIT,
                CollisionIdSpace::Hashed => 0,
            },
            shape_sets: Vec::new(),
        }
    }

    /// Shares one allocation among every registration of a bit-identical shape list.
    pub(super) fn intern_shapes(&mut self, shapes: Vec<Aabb>) -> Arc<[Aabb]> {
        match self
            .shape_sets
            .binary_search_by(|old| shape_bits(old).cmp(shape_bits(&shapes)))
        {
            Ok(index) => Arc::clone(&self.shape_sets[index]),
            Err(index) => {
                let shapes: Arc<[Aabb]> = shapes.into();
                self.shape_sets.insert(index, Arc::clone(&shapes));
                shapes
            }
        }
    }

    /// Session hashes do not alias sequential rows, even when numerically small.
    fn row(&self, runtime_id: u32) -> Option<usize> {
        if runtime_id < self.dense_limit {
            Some(runtime_id as usize)
        } else {
            self.hashes.as_ref()?.get(runtime_id).map(|id| id as usize)
        }
    }

    pub(super) fn get(&self, runtime_id: u32) -> Option<&BlockPhysics> {
        if let Some(index) = self.row(runtime_id) {
            self.dense.get(index)?.as_ref()
        } else {
            self.sparse.get(&runtime_id)
        }
    }

    pub(super) fn get_mut(&mut self, runtime_id: u32) -> Option<&mut BlockPhysics> {
        if let Some(index) = self.row(runtime_id) {
            Arc::make_mut(&mut self.dense).get_mut(index)?.as_mut()
        } else {
            self.sparse.get_mut(&runtime_id)
        }
    }

    pub(super) fn contains(&self, runtime_id: u32) -> bool {
        self.get(runtime_id).is_some()
    }

    /// Stores `physics`, replacing any earlier registration of the same ID.
    pub(super) fn insert(&mut self, runtime_id: u32, physics: BlockPhysics) {
        if let Some(index) = self.row(runtime_id) {
            let dense = Arc::make_mut(&mut self.dense);
            if index >= dense.len() {
                dense.resize_with(index + 1, || None);
            }
            dense[index] = Some(physics);
        } else {
            self.sparse.insert(runtime_id, physics);
        }
    }

    /// Drops one registration; returns whether it existed.
    pub(super) fn remove(&mut self, runtime_id: u32) -> bool {
        if let Some(index) = self.row(runtime_id) {
            Arc::make_mut(&mut self.dense)
                .get_mut(index)
                .and_then(Option::take)
                .is_some()
        } else {
            self.sparse.remove(&runtime_id).is_some()
        }
    }

    /// Drops every registration at or above `first_runtime_id`, leaving a shared table
    /// shared when it holds none.
    pub(super) fn remove_from(table: &mut Arc<Self>, first_runtime_id: u32) {
        let first_slot = first_runtime_id as usize;
        let remove_dense = match &table.hashes {
            Some(hashes) => hashes.entries().any(|(hash, index)| {
                hash >= first_runtime_id && table.dense[index as usize].is_some()
            }),
            None => table.dense.len() > first_slot,
        };
        if !remove_dense && table.sparse.keys().all(|&id| id < first_runtime_id) {
            return;
        }
        let table = Arc::make_mut(table);
        if remove_dense {
            let dense = Arc::make_mut(&mut table.dense);
            if let Some(hashes) = &table.hashes {
                for (hash, index) in hashes.entries() {
                    if hash >= first_runtime_id {
                        dense[index as usize] = None;
                    }
                }
            } else {
                dense.truncate(first_slot);
            }
        }
        table.sparse.retain(|&id, _| id < first_runtime_id);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{CollisionRegistryIdentity, Vec3};
    use super::*;

    fn registry(id_space: CollisionIdSpace) -> CollisionRegistry {
        CollisionRegistry::with_identity(CollisionRegistryIdentity {
            protocol: 1001,
            id_space,
            preg_sha256: [0; 32],
        })
    }

    fn cube(top: f64) -> Aabb {
        Aabb::new(Vec3::ZERO, Vec3::new(1.0, top, 1.0))
    }

    #[test]
    fn membership_matches_an_ordered_map_in_both_id_spaces() {
        for id_space in [CollisionIdSpace::Sequential, CollisionIdSpace::Hashed] {
            let mut registry = registry(id_space);
            let ids = [
                0,
                7,
                DENSE_RUNTIME_ID_LIMIT - 1,
                DENSE_RUNTIME_ID_LIMIT,
                u32::MAX,
            ];
            for id in ids {
                registry.register(id, [cube(1.0)]).unwrap();
            }
            assert!(ids.iter().all(|&id| registry.contains_runtime_id(id)));
            assert!(!registry.contains_runtime_id(3));
            assert!(registry.remove_runtime_id(7));
            assert!(!registry.remove_runtime_id(7));
            assert!(!registry.contains_runtime_id(7));
            registry.remove_runtime_ids_from(DENSE_RUNTIME_ID_LIMIT - 1);
            assert!(registry.contains_runtime_id(0));
            assert!(!registry.contains_runtime_id(DENSE_RUNTIME_ID_LIMIT - 1));
            assert!(!registry.contains_runtime_id(DENSE_RUNTIME_ID_LIMIT));
            assert!(!registry.contains_runtime_id(u32::MAX));
            registry.register(u32::MAX, [cube(1.0)]).unwrap();
            registry.remove_runtime_ids_from(u32::MAX);
            assert!(registry.contains_runtime_id(0));
            assert!(!registry.contains_runtime_id(u32::MAX));
        }
    }

    #[test]
    fn removing_from_an_id_copies_a_shared_table_only_when_it_drops_entries() {
        for id_space in [CollisionIdSpace::Sequential, CollisionIdSpace::Hashed] {
            for added in [3, DENSE_RUNTIME_ID_LIMIT, u32::MAX] {
                let mut registry = registry(id_space);
                for id in 0..3 {
                    registry.register(id, [cube(1.0)]).unwrap();
                }
                let carrier = registry.clone();
                registry.remove_runtime_ids_from(3);
                assert!(Arc::ptr_eq(&registry.blocks, &carrier.blocks));

                registry.register(added, [cube(0.5)]).unwrap();
                let previous = registry.clone();
                registry.remove_runtime_ids_from(3);
                assert!(!registry.contains_runtime_id(added));
                assert!((0..3).all(|id| registry.contains_runtime_id(id)));
                assert!(previous.contains_runtime_id(added));
                assert!(!carrier.contains_runtime_id(added));
            }
        }
    }

    #[test]
    fn duplicate_shapes_need_no_new_arc_and_signed_zero_stays_distinct() {
        let mut table = PhysicsTable::new(CollisionIdSpace::Sequential);
        let initial = table.intern_shapes(vec![cube(1.0)]);
        let duplicate = initial.to_vec();
        let (same, allocations) = test_alloc::count(|| table.intern_shapes(duplicate));
        assert_eq!(allocations, 0);
        assert!(Arc::ptr_eq(&initial, &same));
        let mut other = cube(1.0);
        other.min.x = -0.0;
        assert!(!Arc::ptr_eq(&initial, &table.intern_shapes(vec![other])));
    }

    #[test]
    fn only_bit_identical_shape_lists_share_storage() {
        let mut registry = registry(CollisionIdSpace::Sequential);
        registry.register(1, [cube(1.0)]).unwrap();
        registry.register(2, [cube(1.0)]).unwrap();
        registry.register(3, [cube(0.5)]).unwrap();
        registry.register(4, [cube(1.0), cube(0.5)]).unwrap();
        let shapes = |id| registry.collision_shapes(id).unwrap();
        assert!(std::ptr::eq(shapes(1), shapes(2)));
        assert!(!std::ptr::eq(shapes(1), shapes(3)));
        assert_eq!(shapes(3), &[cube(0.5)]);
        assert_eq!(shapes(4), &[cube(1.0), cube(0.5)]);
    }
}
