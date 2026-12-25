use std::collections::BTreeMap;

use super::*;

fn contents(map: &ColumnMap<u32>) -> BTreeMap<ChunkKey, u32> {
    map.iter().map(|(column, &value)| (column, value)).collect()
}

/// Every clone keeps the contents it was taken with while the original matches a plain map.
#[test]
fn clones_keep_their_contents_through_later_edits() {
    let mut map = ColumnMap::default();
    let mut model = BTreeMap::new();
    let mut clones = Vec::new();
    for step in 0..6_000_u32 {
        let random = step.wrapping_mul(0x9e37_79b9).rotate_left(11) ^ step;
        let column = ChunkKey::new(
            (random >> 30) as i32,
            (random & 31) as i32 - 16,
            ((random >> 5) & 31) as i32 - 16,
        );
        match (random >> 10) % 4 {
            0 => {
                map.insert(column, step);
                model.insert(column, step);
            }
            1 => assert_eq!(map.remove(&column), model.remove(&column)),
            2 => {
                *map.get_or_default(column) += step;
                *model.entry(column).or_default() += step;
            }
            _ => {
                let value = map.get_mut(&column).map(|value| {
                    *value ^= step;
                    *value
                });
                let expected = model.get_mut(&column).map(|value| {
                    *value ^= step;
                    *value
                });
                assert_eq!(value, expected);
            }
        }
        assert_eq!(map.get(&column), model.get(&column));
        if step % 100 == 0 {
            clones.push((map.clone(), model.clone()));
        }
    }
    assert_eq!(contents(&map), model);
    for (clone, expected) in &clones {
        assert_eq!(&contents(clone), expected);
    }
}

#[test]
fn columns_at_coordinate_limits_and_across_zero_stay_distinct() {
    let axis = [
        i32::MIN,
        i32::MIN + 7,
        -9,
        -8,
        -1,
        0,
        7,
        8,
        i32::MAX - 7,
        i32::MAX,
    ];
    let mut map = ColumnMap::default();
    let mut expected = BTreeMap::new();
    for dimension in [-1, 0, 1] {
        for x in axis {
            for z in axis {
                let column = ChunkKey::new(dimension, x, z);
                let value = expected.len() as u32;
                map.insert(column, value);
                expected.insert(column, value);
            }
        }
    }
    assert_eq!(contents(&map), expected);
    for (column, value) in &expected {
        assert_eq!(map.remove(column), Some(*value));
    }
    assert!(map.regions.is_empty());
}

/// An edit copies only the region it touches, and only while a clone still holds it.
#[test]
fn edits_copy_only_the_held_region_they_touch() {
    let mut map = ColumnMap::default();
    for x in 0..32 {
        for z in 0..32 {
            map.insert(ChunkKey::new(0, x, z), 0_u32);
        }
    }
    let clone = map.clone();
    let copied = |map: &ColumnMap<u32>| {
        map.regions
            .iter()
            .filter(|(region, columns)| !Arc::ptr_eq(columns, &clone.regions[*region]))
            .count()
    };
    let absent = ChunkKey::new(0, -1, 0);
    assert_eq!(map.remove(&absent), None);
    assert_eq!(map.get_mut(&absent), None);
    assert_eq!(copied(&map), 0);
    map.insert(ChunkKey::new(0, 9, 9), 1);
    let edited = Arc::as_ptr(&map.regions[&ChunkKey::new(0, 1, 1)]);
    map.insert(ChunkKey::new(0, 10, 9), 1);
    assert_eq!(copied(&map), 1);
    assert_eq!(
        Arc::as_ptr(&map.regions[&ChunkKey::new(0, 1, 1)]),
        edited,
        "a region no clone holds is edited in place"
    );
}
