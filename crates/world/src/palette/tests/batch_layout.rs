//! Batch rebuilds must match a per-cell keyed reference down to physical slots and retained counts.

use super::*;
use std::collections::HashMap;

/// Rebuilds a layer through maps keyed by cell and by runtime value.
fn keyed_reference(storage: &mut PalettedStorage, updates: &[(usize, u32)]) -> bool {
    let final_updates: HashMap<usize, u32> = updates.iter().copied().collect();
    let current: Vec<u32> = (0..BLOCKS_PER_SUB_CHUNK)
        .map(|linear| {
            storage
                .palette
                .get(storage.palette_index(linear).unwrap())
                .unwrap()
        })
        .collect();
    let finals: Vec<u32> = current
        .iter()
        .enumerate()
        .map(|(linear, &value)| final_updates.get(&linear).copied().unwrap_or(value))
        .collect();
    if finals == current {
        return false;
    }
    let used: HashSet<u32> = finals.iter().copied().collect();
    let mut values = Vec::new();
    let mut indices = HashMap::new();
    let survivors = storage
        .palette
        .values
        .iter()
        .copied()
        .filter(|value| used.contains(value));
    let inserted = updates
        .iter()
        .filter(|(linear, value)| final_updates[linear] == *value)
        .map(|&(_, value)| value);
    for value in survivors.chain(inserted) {
        indices.entry(value).or_insert_with(|| {
            values.push(value);
            values.len() - 1
        });
    }
    let bits = bits_for_palette_len(values.len());
    let mut words = vec![0; word_count(bits)];
    let mut counts = vec![0_u16; values.len()];
    for (linear, value) in finals.iter().enumerate() {
        counts[indices[value]] += 1;
        write_palette_index(&mut words, bits, linear, indices[value]);
    }
    *storage = PalettedStorage::new(bits, words, values);
    storage.edits = counts
        .iter()
        .all(|&count| count != 0)
        .then(|| PaletteEdits::new(counts));
    true
}

/// Applies one batch to a copy and compares its result, physical layout and source isolation.
fn check_batch(source: &PalettedStorage, updates: &[(usize, u32)]) -> PalettedStorage {
    let untouched = source.clone();
    let mut expected = source.clone();
    let mut actual = source.clone();
    let changed = keyed_reference(&mut expected, updates);
    assert_eq!(actual.apply_runtime_updates(updates), changed);
    let slots = |storage: &PalettedStorage| {
        storage.edits.as_ref().map(|edits| {
            let slots: Vec<_> = edits
                .slots
                .iter()
                .map(|slot| (slot.palette_index, slot.count))
                .collect();
            (edits.direct, slots)
        })
    };
    assert_eq!(actual.bits_per_index, expected.bits_per_index);
    assert_eq!(actual.words, expected.words);
    assert_eq!(slots(&actual), slots(&expected));
    assert_storage_matches(&actual, &expected);
    let mut indices = [0; BLOCKS_PER_SUB_CHUNK];
    actual.palette_indices(&mut indices);
    for (linear, &index) in indices.iter().enumerate() {
        assert_eq!(Some(index as usize), actual.palette_index(linear));
    }
    assert_eq!(slots(source), slots(&untouched));
    assert_eq!(source, &untouched);
    actual
}

fn xorshift(mut state: u64) -> impl FnMut() -> u64 {
    move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    }
}

/// Received, single-edited and batch-edited layers at every width, canonical or not.
fn sources() -> Vec<PalettedStorage> {
    let mut next = xorshift(0x2545_f491_4f6c_dd1d);
    let mut sources = vec![
        PalettedStorage::uniform(7),
        PalettedStorage::new(0, vec![u32::MAX], vec![7, 8]),
    ];
    for bits in PACKED_BITS {
        for (palette_len, distinct) in [
            (2_usize, 100),
            (9, 6),
            (40, 1000),
            (BLOCKS_PER_SUB_CHUNK, u64::MAX),
        ] {
            let palette_len = palette_len.min(1 << bits);
            let palette = (0..palette_len)
                .map(|_| (next() % distinct) as u32)
                .collect();
            let words = (0..word_count(bits)).map(|_| next() as u32).collect();
            let mut received = PalettedStorage::new(bits, words, palette);
            received.zero_indices_at_or_above(palette_len);
            let canonical = packed(bits, (0..palette_len as u32).collect(), |i| i % palette_len);
            for source in [received, canonical] {
                let mut edited = source.clone();
                for value in [3, 5000, 5001] {
                    edited.apply_runtime_update((next() % 40) as usize, value);
                }
                sources.extend([source, edited]);
            }
        }
    }
    let mut dead_slot = packed(2, vec![10, 11, 12], |i| if i < 2 { i + 1 } else { 0 });
    assert!(dead_slot.apply_runtime_update(0, 10));
    let edits = dead_slot.edits.as_ref().unwrap();
    assert!(!edits.direct && edits.slots.iter().any(|slot| slot.count == 0));
    sources.push(dead_slot);
    sources
}

#[test]
fn batches_match_the_keyed_reference_from_every_source_layout() {
    let mut next = xorshift(0x9e37_79b9_7f4a_7c15);
    for source in sources() {
        let value = |linear: usize| {
            source
                .palette
                .get(source.palette_index(linear).unwrap())
                .unwrap()
        };
        let (first, last) = (value(0), value(BLOCKS_PER_SUB_CHUNK - 1));
        let batches = [
            vec![],
            (0..64).map(|linear| (linear, value(linear))).collect(),
            vec![(0, 9001), (0, first)],
            vec![
                (BLOCKS_PER_SUB_CHUNK, 9001),
                (0, 9002),
                (1, 9002),
                (BLOCKS_PER_SUB_CHUNK, 9003),
            ],
            vec![(0, last), (BLOCKS_PER_SUB_CHUNK - 1, first)],
            vec![(0, 9001), (1, 9002), (0, 9003), (2, 9001)],
            (0..BLOCKS_PER_SUB_CHUNK).map(|i| (i, 9001)).collect(),
            (0..BLOCKS_PER_SUB_CHUNK)
                .map(|i| (i, 9001 + i as u32))
                .collect(),
            (0..BLOCKS_PER_SUB_CHUNK)
                .filter(|&linear| value(linear) == first)
                .map(|linear| (linear, last))
                .collect(),
        ];
        for updates in batches {
            check_batch(&source, &updates);
        }
        for len in [2, 16, 128] {
            let updates: Vec<_> = (0..len)
                .map(|_| {
                    let value = match next() % 3 {
                        0 => source.palette.values[next() as usize % source.palette.len()],
                        _ => (next() % 14) as u32,
                    };
                    (next() as usize % 200, value)
                })
                .collect();
            check_batch(&source, &updates);
        }
    }
}

/// A position overwritten later in its batch does not place its first value in the palette.
#[test]
fn inserted_values_follow_the_updates_that_survive() {
    let source = PalettedStorage::uniform(7);
    let result = check_batch(&source, &[(0, 8), (1, 9), (0, 99), (2, 8)]);
    assert_eq!(result.palette.values.as_ref(), &[7, 9, 99, 8]);
}

/// Batches and single edits on one layer never reuse an earlier edit's words, counts or slots.
#[test]
fn interleaved_batches_discard_observed_words_and_dead_slots() {
    let mut next = xorshift(0x853c_49e6_748f_ea9b);
    let mut storage = packed(4, (0..9).collect(), |i| i % 9);
    for round in 0..200 {
        for _ in 0..next() % 4 {
            storage.apply_runtime_update((next() % 24) as usize, (next() % 30) as u32);
        }
        if round % 2 == 0 {
            let _ = storage.words();
        }
        let updates: Vec<_> = (0..2 + next() % 30)
            .map(|_| ((next() % 24) as usize, (next() % 30) as u32))
            .collect();
        storage = check_batch(&storage, &updates);
    }
}
