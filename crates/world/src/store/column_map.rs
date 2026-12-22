//! Column-keyed storage whose clones share every region that neither side has edited.

use std::sync::Arc;

// Every terrain lookup hashes a region key; seeded foldhash avoids SipHash's cost.
use hashbrown::HashMap;

use crate::ChunkKey;

const REGION_SHIFT: u32 = 3;
const REGION_SIDE: i32 = 1 << REGION_SHIFT;
const REGION_COLUMNS: usize = (REGION_SIDE * REGION_SIDE) as usize;

type Region<T> = [Option<T>; REGION_COLUMNS];

/// A map from columns to `T`, held in square regions of columns behind shared pointers.
///
/// Cloning copies one pointer per region. The first edit of a region that a clone still holds
/// copies that region alone, so a clone never sees later edits.
#[derive(Debug)]
pub(super) struct ColumnMap<T> {
    regions: HashMap<ChunkKey, Arc<Region<T>>>,
}

impl<T> Default for ColumnMap<T> {
    fn default() -> Self {
        Self {
            regions: HashMap::new(),
        }
    }
}

impl<T> Clone for ColumnMap<T> {
    fn clone(&self) -> Self {
        Self {
            regions: self.regions.clone(),
        }
    }
}

/// The region holding `column` and the column's slot inside it.
const fn locate(column: ChunkKey) -> (ChunkKey, usize) {
    let region = ChunkKey::new(
        column.dimension,
        column.x >> REGION_SHIFT,
        column.z >> REGION_SHIFT,
    );
    let slot = column.x.rem_euclid(REGION_SIDE) * REGION_SIDE + column.z.rem_euclid(REGION_SIDE);
    (region, slot as usize)
}

/// The column stored at `slot` of `region`, inverting [`locate`].
const fn column_at(region: ChunkKey, slot: usize) -> ChunkKey {
    let slot = slot as i32;
    ChunkKey::new(
        region.dimension,
        (region.x << REGION_SHIFT) + slot / REGION_SIDE,
        (region.z << REGION_SHIFT) + slot % REGION_SIDE,
    )
}

impl<T> ColumnMap<T> {
    #[inline]
    pub(super) fn get(&self, column: &ChunkKey) -> Option<&T> {
        let (region, slot) = locate(*column);
        self.regions.get(&region)?[slot].as_ref()
    }

    pub(super) fn contains_key(&self, column: &ChunkKey) -> bool {
        self.get(column).is_some()
    }

    /// Every stored column with its value, in no particular order.
    pub(super) fn iter(&self) -> impl Iterator<Item = (ChunkKey, &T)> + '_ {
        self.regions.iter().flat_map(|(&region, columns)| {
            columns
                .iter()
                .enumerate()
                .filter_map(move |(slot, value)| Some((column_at(region, slot), value.as_ref()?)))
        })
    }
}

impl<T: Clone> ColumnMap<T> {
    fn slot_mut(&mut self, column: ChunkKey) -> &mut Option<T> {
        let (region, slot) = locate(column);
        let columns = self
            .regions
            .entry(region)
            .or_insert_with(|| Arc::new(std::array::from_fn(|_| None)));
        &mut Arc::make_mut(columns)[slot]
    }

    pub(super) fn insert(&mut self, column: ChunkKey, value: T) {
        *self.slot_mut(column) = Some(value);
    }

    /// Opens an existing value for writing; an absent column copies nothing.
    pub(super) fn get_mut(&mut self, column: &ChunkKey) -> Option<&mut T> {
        let (region, slot) = locate(*column);
        let columns = self.regions.get_mut(&region)?;
        columns[slot].as_ref()?;
        Arc::make_mut(columns)[slot].as_mut()
    }

    /// Takes a value out, dropping its region once empty; an absent column copies nothing.
    pub(super) fn remove(&mut self, column: &ChunkKey) -> Option<T> {
        let (region, slot) = locate(*column);
        let columns = self.regions.get_mut(&region)?;
        columns[slot].as_ref()?;
        let columns = Arc::make_mut(columns);
        let removed = columns[slot].take();
        if columns.iter().all(Option::is_none) {
            self.regions.remove(&region);
        }
        removed
    }
}

impl<T: Clone + Default> ColumnMap<T> {
    /// Opens a value for writing, storing the default first when the column is absent.
    pub(super) fn get_or_default(&mut self, column: ChunkKey) -> &mut T {
        self.slot_mut(column).get_or_insert_with(T::default)
    }
}

#[cfg(test)]
impl<T: Clone, const N: usize> From<[(ChunkKey, T); N]> for ColumnMap<T> {
    fn from(columns: [(ChunkKey, T); N]) -> Self {
        let mut map = Self::default();
        for (column, value) in columns {
            map.insert(column, value);
        }
        map
    }
}

#[cfg(test)]
mod tests;
