use crate::chunk::*;
use bevy::platform::collections::{HashMap as FastHashMap, hash_map::Entry};
use std::ops::Deref;
use world::ChunkKey;

/// The arena's resident allocations, read as a map by entity. Every change goes through this
/// type, which keeps the count of allocations per section and the entities per column in step.
#[derive(Default)]
pub(in crate::chunk) struct ResidentAllocations {
    by_entity: HashMap<Entity, ArenaAllocation>,
    /// Counts, since an entity and its replacement can hold the same section together.
    per_section: FastHashMap<SubChunkKey, u32>,
    /// Finds a changed column's entities without walking every allocation.
    per_column: FastHashMap<ChunkKey, Vec<Entity>>,
}

impl ResidentAllocations {
    /// Makes `allocation` the resident of `entity`, replacing any earlier one.
    pub(in crate::chunk) fn insert(&mut self, entity: Entity, allocation: ArenaAllocation) {
        let key = allocation.gpu.key;
        let replaced = self
            .by_entity
            .insert(entity, allocation)
            .map(|previous| previous.gpu.key);
        if replaced == Some(key) {
            return;
        }
        if let Some(replaced) = replaced {
            self.release(entity, replaced);
        }
        *self.per_section.entry(key).or_default() += 1;
        self.per_column.entry(key.chunk()).or_default().push(entity);
    }

    /// Removes and returns the resident of `entity`.
    pub(in crate::chunk) fn remove(&mut self, entity: &Entity) -> Option<ArenaAllocation> {
        let removed = self.by_entity.remove(entity)?;
        self.release(*entity, removed.gpu.key);
        Some(removed)
    }

    /// Removes every resident, keeping the storage.
    pub(in crate::chunk) fn clear(&mut self) {
        self.by_entity.clear();
        self.per_section.clear();
        self.per_column.clear();
    }

    /// Removes and yields every resident with its entity.
    pub(in crate::chunk) fn drain(&mut self) -> impl Iterator<Item = (Entity, ArenaAllocation)> {
        self.per_section.clear();
        self.per_column.clear();
        self.by_entity.drain()
    }

    /// Whether any entity's resident allocation covers `key`.
    pub(in crate::chunk) fn covers(&self, key: SubChunkKey) -> bool {
        self.per_section.contains_key(&key)
    }

    /// Every column holding a resident allocation, once each.
    pub(in crate::chunk) fn columns(&self) -> impl Iterator<Item = ChunkKey> + '_ {
        self.per_column.keys().copied()
    }

    /// The entities resident in `column`.
    pub(in crate::chunk) fn in_column(&self, column: ChunkKey) -> &[Entity] {
        self.per_column.get(&column).map_or(&[], Vec::as_slice)
    }

    /// Forgets that `entity` holds an allocation of `key`.
    fn release(&mut self, entity: Entity, key: SubChunkKey) {
        let Entry::Occupied(mut count) = self.per_section.entry(key) else {
            unreachable!("every resident allocation is counted");
        };
        *count.get_mut() -= 1;
        if *count.get() == 0 {
            count.remove();
        }
        let Entry::Occupied(mut column) = self.per_column.entry(key.chunk()) else {
            unreachable!("every resident allocation is listed in its column");
        };
        column.get_mut().retain(|resident| *resident != entity);
        if column.get().is_empty() {
            column.remove();
        }
    }
}

impl Deref for ResidentAllocations {
    type Target = HashMap<Entity, ArenaAllocation>;

    fn deref(&self) -> &Self::Target {
        &self.by_entity
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Section `index`; two sections share each column.
    fn section(index: i32) -> SubChunkKey {
        SubChunkKey::new(0, index / 2, index % 2, 0)
    }

    /// Builds an allocation covering section `index`.
    fn covering(index: i32) -> ArenaAllocation {
        let mut allocation = crate::chunk::tests::retirement_test_allocation();
        allocation.gpu.key = section(index);
        allocation
    }

    /// Compares every section's answer with a scan of the resident allocations.
    fn assert_matches_scan(residents: &ResidentAllocations) {
        for x in 0..6 {
            let key = section(x);
            let scanned = residents
                .values()
                .any(|allocation| allocation.gpu.key == key);
            assert_eq!(residents.covers(key), scanned, "section {x}");
            let mut listed = residents.in_column(key.chunk()).to_vec();
            let mut entities: Vec<_> = residents
                .iter()
                .filter(|(_, allocation)| allocation.gpu.key.chunk() == key.chunk())
                .map(|(entity, _)| *entity)
                .collect();
            listed.sort_unstable();
            entities.sort_unstable();
            assert_eq!(listed, entities, "column {x}");
        }
        assert!(residents.per_section.len() <= residents.len());
        let columns: HashSet<_> = residents
            .values()
            .map(|held| held.gpu.key.chunk())
            .collect();
        assert_eq!(residents.columns().count(), columns.len());
        assert!(residents.columns().all(|column| columns.contains(&column)));
    }

    /// An old entity and its replacement hold their section until both are gone.
    #[test]
    fn a_shared_section_stays_covered_until_its_last_resident_leaves() {
        let mut residents = ResidentAllocations::default();
        let [old, new] = [1, 2].map(|index| Entity::from_raw_u32(index).unwrap());
        let key = section(3);
        residents.insert(old, covering(3));
        residents.insert(new, covering(3));
        assert!(residents.remove(&old).is_some());
        assert!(residents.remove(&old).is_none());
        assert!(residents.covers(key));
        residents.insert(new, covering(3));
        assert!(residents.remove(&new).is_some());
        assert!(!residents.covers(key));
    }

    /// Uploads, remeshes, reused entities, removals and invalidations answer like a full scan.
    #[test]
    fn every_change_keeps_the_answers_of_a_full_scan() {
        let mut residents = ResidentAllocations::default();
        let mut state = 0x9e37_79b9_u32;
        for _ in 0..4_000 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let entity = Entity::from_raw_u32((state >> 8) % 8).unwrap();
            match state % 100 {
                0 => residents.clear(),
                1 => {
                    let moved = residents.drain().collect::<Vec<_>>();
                    assert_matches_scan(&residents);
                    for (entity, allocation) in moved.into_iter().skip(1) {
                        residents.insert(entity, allocation);
                    }
                }
                2..=40 => drop(residents.remove(&entity)),
                _ => residents.insert(entity, covering(((state >> 16) % 6) as i32)),
            }
            assert_matches_scan(&residents);
        }
    }
}
