//! Range placement for the mesh buffer and layered item texture.

use std::ops::Range;

/// Each slot either keeps its range or asks for a hole of the given length.
pub(super) struct Slot {
    pub(super) length: u32,
    pub(super) retained: Option<Range<u32>>,
}

/// Preserves resident offsets until fragmentation would reject an admitted model.
pub(super) fn place(slots: &[Slot], first: u32, limit: u32) -> Vec<Range<u32>> {
    let mut occupied: Vec<_> = slots
        .iter()
        .filter_map(|slot| slot.retained.clone())
        .collect();
    occupied.sort_unstable_by_key(|range| range.start);
    let mut cursor = first;
    let mut holes = Vec::new();
    for range in occupied {
        if cursor < range.start {
            holes.push(cursor..range.start);
        }
        cursor = range.end;
    }
    if cursor <= limit {
        holes.push(cursor..limit);
        let mut ranges = Vec::with_capacity(slots.len());
        for slot in slots {
            if let Some(range) = &slot.retained {
                ranges.push(range.clone());
            } else if slot.length == 0 {
                ranges.push(0..0);
            } else if let Some(hole) = holes
                .iter_mut()
                .find(|hole| hole.end - hole.start >= slot.length)
            {
                let start = hole.start;
                hole.start += slot.length;
                ranges.push(start..hole.start);
            } else {
                break;
            }
        }
        if ranges.len() == slots.len() {
            return ranges;
        }
    }

    // Moving a resident costs a device copy, never another mesh build or pixel upload.
    let mut cursor = first;
    slots
        .iter()
        .map(|slot| {
            let start = cursor;
            cursor += slot.length;
            debug_assert!(cursor <= limit);
            start..cursor
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_holes_before_growing_and_compacts_only_at_the_limit() {
        let resident = || Slot {
            length: 2,
            retained: Some(3..5),
        };
        let new = |length| Slot {
            length,
            retained: None,
        };
        assert_eq!(place(&[resident(), new(2)], 1, 6), [3..5, 1..3]);
        assert_eq!(place(&[resident(), new(3)], 1, 8), [3..5, 5..8]);
        assert_eq!(place(&[resident(), new(3)], 1, 6), [1..3, 3..6]);
    }
}
