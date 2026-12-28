use super::{BLOCKS_PER_SUB_CHUNK, PACKED_BITS, PalettedStorage, SubChunk, word_count};

/// Check both directions against resolved reads, including missing cells and layers.
fn check(left: &[PalettedStorage], right: &[PalettedStorage], expected: bool) {
    let mut a = SubChunk::for_block_updates(0);
    let mut b = SubChunk::for_block_updates(1);
    a.storages = left.into();
    b.storages = right.into();
    let resolved = left.len() == right.len()
        && left.iter().zip(right).all(|(lhs, rhs)| {
            (0..16).all(|x| {
                (0..16).all(|z| (0..16).all(|y| lhs.runtime_id(x, y, z) == rhs.runtime_id(x, y, z)))
            })
        });
    assert_eq!(resolved, expected);
    assert_eq!(a.blocks_match(&b), resolved);
    assert_eq!(b.blocks_match(&a), resolved);
}

#[test]
fn packed_differences_respect_padding_and_word_boundaries() {
    for bits in PACKED_BITS {
        let width = usize::from(bits);
        let per_word = u32::BITS as usize / width;
        let layer = |words| [PalettedStorage::new(bits, words, vec![13, 27])];
        let mut words = vec![0; word_count(bits)];
        let original = layer(words.clone());
        for (i, word) in words.iter_mut().enumerate() {
            let cells = per_word.min(BLOCKS_PER_SUB_CHUNK - i * per_word);
            let used = cells * width;
            if used < u32::BITS as usize {
                *word = u32::MAX << used;
            }
        }
        check(&original, &layer(words.clone()), true);
        for cell in [0, per_word - 1, per_word, BLOCKS_PER_SUB_CHUNK - 1] {
            let mut changed = words.clone();
            changed[cell / per_word] |= 1 << ((cell % per_word) * width);
            check(&original, &layer(changed), false);
        }
        words.pop();
        check(&original, &layer(words), false);
    }
}

#[test]
fn different_words_can_resolve_to_duplicate_or_missing_entries() {
    let layer = |first, last: u32| {
        let mut words = vec![0; word_count(2)];
        words[0] = first;
        *words.last_mut().unwrap() = last << 30;
        [PalettedStorage::new(2, words, vec![13, 13, 27])]
    };
    check(&layer(0, 0), &layer(1, 1), true);
    check(&layer(0, 0), &layer(1, 2), false);
    check(&layer(0, 0), &layer(1, 3), false);

    let short = |word| [PalettedStorage::new(2, vec![word], vec![13, 27])];
    check(&short(2), &short(3), true);
    check(&short(2), &short(1), false);
    let missing = [PalettedStorage::new(2, Vec::new(), vec![13, 27])];
    check(&short(u32::MAX), &missing, true);
    check(&short(0), &missing, false);
}

#[test]
fn edited_layers_match_their_logical_indices_across_packings() {
    let mut words = vec![0; word_count(2)];
    words[0] = 1;
    *words.last_mut().unwrap() = 2 << 30;
    let mut edited = PalettedStorage::new(2, words, vec![13, 27, 42]);
    // Removing the only use of 27 leaves 42 in a remapped physical slot.
    assert!(edited.apply_runtime_update(0, 13));
    let base = PalettedStorage::uniform(7);
    let layered = [base.clone(), edited];
    check(&layered, std::slice::from_ref(&base), false);
    for bits in [1, 4] {
        let mut words = vec![0; word_count(bits)];
        *words.last_mut().unwrap() = 1 << (u32::BITS - u32::from(bits));
        let packed = |id| PalettedStorage::new(bits, words.clone(), vec![13, id]);
        check(&layered, &[base.clone(), packed(42)], true);
        check(&layered, &[base.clone(), packed(43)], false);
    }
    let mut changed = layered.clone();
    assert!(changed[1].apply_runtime_update(1, 42));
    check(&layered, &changed, false);
    check(&layered, &[base, PalettedStorage::uniform(13)], false);
}
