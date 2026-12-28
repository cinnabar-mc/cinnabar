//! First-fit face ranges in the expanded vertex arena.

use std::collections::BTreeMap;
use std::ops::Range;

/// Free ranges of a fixed-size face arena, coalesced on release.
#[derive(Debug, Default)]
pub(crate) struct FaceAllocator {
    /// Free ranges by start, never adjacent to each other.
    free: BTreeMap<u32, u32>,
    capacity: u32,
    /// Faces in `free`.
    free_faces: u32,
    /// No free range is longer than this, so a request that cannot fit is refused unscanned.
    longest: u32,
}

impl FaceAllocator {
    /// An arena of `capacity` faces, all free.
    pub(crate) fn new(capacity: u32) -> Self {
        let mut faces = Self {
            free: BTreeMap::new(),
            capacity,
            free_faces: 0,
            longest: 0,
        };
        faces.release(0..capacity);
        faces
    }

    pub(crate) fn capacity(&self) -> u32 {
        self.capacity
    }

    /// Faces allocated.
    pub(crate) fn used(&self) -> u32 {
        self.capacity - self.free_faces
    }

    /// The lowest free range of `len` faces, or `None` when none fits.
    pub(crate) fn allocate(&mut self, len: u32) -> Option<Range<u32>> {
        if len == 0 {
            return Some(0..0);
        }
        if len > self.longest {
            return None;
        }
        let Some((&start, &end)) = self.free.iter().find(|(start, end)| *end - *start >= len)
        else {
            self.longest = len - 1;
            return None;
        };
        self.free.remove(&start);
        if end - start > len {
            self.free.insert(start + len, end);
        }
        self.free_faces -= len;
        Some(start..start + len)
    }

    /// Takes exactly `range` when all of it is free; returns whether it did.
    pub(crate) fn allocate_at(&mut self, range: Range<u32>) -> bool {
        if range.is_empty() {
            return true;
        }
        let Some((&start, &end)) = self.free.range(..=range.start).next_back() else {
            return false;
        };
        if end < range.end {
            return false;
        }
        self.free.remove(&start);
        if start < range.start {
            self.free.insert(start, range.start);
        }
        if range.end < end {
            self.free.insert(range.end, end);
        }
        self.free_faces -= range.end - range.start;
        true
    }

    /// Frees `range` and returns the length of the coalesced span.
    pub(crate) fn release(&mut self, range: Range<u32>) -> u32 {
        if range.is_empty() {
            return 0;
        }
        self.free_faces += range.end - range.start;
        let mut start = range.start;
        let mut end = range.end;
        if let Some((&before, &before_end)) = self.free.range(..start).next_back()
            && before_end == start
        {
            self.free.remove(&before);
            start = before;
        }
        if let Some(after_end) = self.free.remove(&end) {
            end = after_end;
        }
        self.free.insert(start, end);
        self.longest = self.longest.max(end - start);
        end - start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocations_never_overlap_and_released_neighbours_coalesce() {
        let mut faces = FaceAllocator::new(10);
        assert_eq!(faces.allocate(0), Some(0..0));
        let a = faces.allocate(4).unwrap();
        let b = faces.allocate(3).unwrap();
        let c = faces.allocate(3).unwrap();
        assert_eq!((a.clone(), b.clone(), c.clone()), (0..4, 4..7, 7..10));
        assert_eq!(faces.allocate(1), None);
        assert_eq!(faces.used(), 10);
        faces.release(a);
        faces.release(c);
        assert_eq!(faces.used(), 3);
        assert_eq!(faces.allocate(5), None, "free space is split around b");
        faces.release(b);
        assert_eq!(faces.used(), 0);
        assert_eq!(
            faces.allocate(10),
            Some(0..10),
            "released ranges coalesce whole"
        );
    }

    #[test]
    fn exact_ranges_are_taken_only_when_wholly_free() {
        let mut faces = FaceAllocator::new(10);
        assert!(faces.allocate_at(3..6));
        assert!(!faces.allocate_at(5..8), "overlaps the taken range");
        assert_eq!(faces.allocate(3), Some(0..3));
        assert_eq!(faces.allocate(4), Some(6..10));
        assert_eq!(faces.used(), 10);
    }

    /// The bound on the longest free range must never refuse a request that some range holds.
    #[test]
    fn requests_are_refused_exactly_when_no_free_range_holds_them() {
        let mut faces = FaceAllocator::new(200);
        let mut taken: Vec<Range<u32>> = Vec::new();
        let mut seed = 7_u32;
        let mut next = |below: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % below
        };
        let mut refused = 0;
        for _ in 0..4_000 {
            if taken.is_empty() || next(5) < 3 {
                let len = next(60) + 1;
                let fits = faces.free.iter().any(|(start, end)| end - start >= len);
                let range = faces.allocate(len);
                assert_eq!(range.is_some(), fits, "a request for {len} faces");
                refused += u32::from(!fits);
                taken.extend(range);
            } else {
                let freed = taken.swap_remove(next(taken.len() as u32) as usize);
                faces.release(freed);
            }
        }
        assert!(refused > 100, "the pattern fragments the arena");
    }

    /// Eviction asks again after every victim, so a repeated misfit must not scan the holes.
    #[test]
    fn a_misfit_lowers_the_bound_until_a_release_opens_a_longer_range() {
        let mut faces = FaceAllocator::new(10);
        let ranges: Vec<_> = (0..5).map(|_| faces.allocate(2).unwrap()).collect();
        faces.release(ranges[0].clone());
        faces.release(ranges[2].clone());
        assert_eq!(faces.allocate(4), None);
        assert_eq!(faces.longest, 3, "larger requests are refused unscanned");
        faces.release(ranges[1].clone());
        assert_eq!(faces.longest, 6);
        assert_eq!(faces.allocate(4), Some(0..4));
    }
}
