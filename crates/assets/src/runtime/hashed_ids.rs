//! Network-hash to sequential-id lookup for hashed-id sessions, which resolve every block through it.

/// Marks an empty slot; sequential ids are bounded far below it.
const EMPTY: u32 = u32::MAX;

/// Canonical (strictly ascending) hash entries plus an open-addressed copy at most half full,
/// so a lookup is one probe on average instead of a binary search over every state.
#[derive(Clone)]
pub(super) struct HashedIds {
    sorted: std::sync::Arc<[(u32, u32)]>,
    index: NetworkHashIndex,
    len: usize,
}

/// Immutable mapping from network hashes to dense block rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkHashIndex {
    slots: std::sync::Arc<[(u32, u32)]>,
    shift: u32,
}

impl NetworkHashIndex {
    /// Builds a half-full table, rejecting duplicate hashes and the empty row sentinel.
    pub(crate) fn build(rows: impl ExactSizeIterator<Item = (u32, u32)>) -> Result<Self, u32> {
        let capacity = (rows.len() * 2).next_power_of_two().max(2);
        let shift = 32 - capacity.trailing_zeros();
        let mut slots = vec![(0, EMPTY); capacity];
        for (hash, id) in rows {
            let mut index = home(hash, shift);
            while slots[index].1 != EMPTY {
                if slots[index].0 == hash {
                    return Err(hash);
                }
                index = (index + 1) & (capacity - 1);
            }
            if id == EMPTY {
                return Err(hash);
            }
            slots[index] = (hash, id);
        }
        Ok(Self {
            slots: slots.into(),
            shift,
        })
    }

    /// Resolves one network hash, including zero and the largest unsigned hash.
    pub fn get(&self, hash: u32) -> Option<u32> {
        let mask = self.slots.len() - 1;
        let mut index = home(hash, self.shift);
        loop {
            let (candidate, id) = self.slots[index];
            if id == EMPTY {
                return None;
            }
            if candidate == hash {
                return Some(id);
            }
            index = (index + 1) & mask;
        }
    }

    /// Visits every populated slot in unspecified order.
    pub fn entries(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.slots.iter().copied().filter(|&(_, id)| id != EMPTY)
    }
}

impl HashedIds {
    pub(super) fn new(sorted: Box<[(u32, u32)]>) -> Self {
        let index =
            NetworkHashIndex::build(sorted.iter().copied()).expect("validated network hashes");
        Self {
            len: sorted.len(),
            sorted: sorted.into(),
            index,
        }
    }

    pub(super) fn get(&self, hash: u32) -> Option<u32> {
        self.index.get(hash)
    }

    /// The first overlay state wins each hash that the base does not already own.
    pub(super) fn with_overlay(&self, hashes: &[Option<u32>], first: u32) -> Self {
        let mut added: Vec<_> = hashes
            .iter()
            .enumerate()
            .filter_map(|(offset, hash)| {
                let hash = (*hash)?;
                self.get(hash)
                    .is_none()
                    .then_some((hash, first + offset as u32))
            })
            .collect();
        if added.is_empty() {
            return self.clone();
        }
        added.sort_unstable();
        added.dedup_by_key(|entry| entry.0);
        let mut merged = Vec::with_capacity(self.sorted.len() + added.len());
        let mut base = self.sorted.iter().copied().peekable();
        for entry in added {
            while let Some(old) = base.next_if(|old| old.0 < entry.0) {
                merged.push(old);
            }
            merged.push(entry);
        }
        merged.extend(base);
        Self::new(merged.into_boxed_slice())
    }

    pub(super) fn entries(&self) -> &[(u32, u32)] {
        &self.sorted
    }

    pub(super) const fn len(&self) -> usize {
        self.len
    }
}

impl PartialEq for HashedIds {
    fn eq(&self, other: &Self) -> bool {
        self.sorted == other.sorted
    }
}

/// Fibonacci hashing: the product's high bits spread clustered hashes across the table.
const fn home(hash: u32, shift: u32) -> usize {
    (hash.wrapping_mul(0x9e37_79b9) >> shift) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_merge_preserves_base_and_first_new_binding() {
        let ids = HashedIds::new(Box::new([(3, 0), (9, 1)]));
        let same = ids.with_overlay(&[None, Some(9)], 2);
        assert!(std::sync::Arc::ptr_eq(&same.index.slots, &ids.index.slots));
        let merged = ids.with_overlay(
            &[Some(9), Some(8), None, Some(8), Some(0), Some(u32::MAX)],
            2,
        );
        assert_eq!(
            merged.entries(),
            &[(0, 6), (3, 0), (8, 3), (9, 1), (u32::MAX, 7)]
        );
        assert_eq!(merged.get(8), Some(3));
        assert_eq!(merged.get(u32::MAX), Some(7));
        assert_eq!(
            NetworkHashIndex::build([(3, 1), (3, 2)].into_iter()).unwrap_err(),
            3
        );
    }

    /// Every entry resolves and every absent hash misses, matching a binary search, including
    /// hashes that collide in the table's high bits.
    #[test]
    fn lookups_match_the_canonical_entries() {
        for len in [0_u32, 1, 2, 3, 100, 15_000] {
            let mut state = 0x1234_5678_u32 ^ len;
            let mut entries = (0..len)
                .map(|id| {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    (state, id)
                })
                .chain((0..len.min(8)).map(|id| (id << 28, len + id)))
                .collect::<Vec<_>>();
            entries.sort_unstable();
            entries.dedup_by_key(|entry| entry.0);
            let ids = HashedIds::new(entries.clone().into_boxed_slice());
            for &(hash, id) in &entries {
                assert_eq!(ids.get(hash), Some(id));
            }
            for probe in (0..20_000_u32).map(|value| value.wrapping_mul(0x0101_0101)) {
                let expected = entries
                    .binary_search_by_key(&probe, |entry| entry.0)
                    .ok()
                    .map(|index| entries[index].1);
                assert_eq!(ids.get(probe), expected);
            }
        }
    }
}
