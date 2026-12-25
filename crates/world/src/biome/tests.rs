use super::*;
use crate::{
    BLOCKS_PER_SUB_CHUNK,
    palette::{SUPPORTED_BITS, word_count},
};

const IDS: crate::RawBiomeIds = crate::RawBiomeIds { default_biome: 1 };

/// Builds the repeated layer through the general block-update path.
fn updated_top_layer(top: &BiomeStorage) -> BiomeStorage {
    let biome = |linear: usize| {
        top.biome_id((linear >> 8) as u8, 15, ((linear >> 4) & 15) as u8)
            .unwrap()
    };
    let updates = (0..BLOCKS_PER_SUB_CHUNK)
        .map(|linear| (linear, biome(linear)))
        .collect::<Vec<_>>();
    let mut storage = PalettedStorage::uniform(biome(0));
    storage.apply_runtime_updates(&updates);
    BiomeStorage(storage)
}

fn packed_section(bits: u8, palette: &[u8], mut cell: impl FnMut(usize) -> u32) -> Vec<u8> {
    let per_word = 32 / usize::from(bits);
    let mut words = vec![0_u32; word_count(bits)];
    for linear in 0..BLOCKS_PER_SUB_CHUNK {
        words[linear / per_word] |= cell(linear) << (linear % per_word * usize::from(bits));
    }
    let varint = |value: usize| {
        let value = value << 1;
        [(value & 0x7f) as u8 | 0x80, (value >> 7) as u8]
    };
    let mut bytes = vec![(bits << 1) | 1];
    bytes.extend(words.into_iter().flat_map(u32::to_le_bytes));
    bytes.extend(varint(palette.len()));
    bytes.extend(palette.iter().flat_map(|&id| varint(usize::from(id))));
    bytes
}

/// Decodes the section alone, then below slots left open by a skip header, an invalid width and
/// the end of input.
fn assert_repeated_layer(section: &[u8]) -> u8 {
    let alone = DecodedBiomeColumn::decode(0, 1, section, &IDS);
    let top = &alone.storages[0];
    let expected = updated_top_layer(top);
    for trailer in [&[0xff, 0xfe][..], &[0x0f], &[]] {
        let payload = [section, trailer].concat();
        let column = DecodedBiomeColumn::decode(0, 4, &payload, &IDS);
        assert_eq!(column.bytes_consumed(), payload.len());
        assert_eq!(&column.storages[0], top);
        for above in &column.storages[1..] {
            assert_eq!(above.as_ref(), &expected);
            assert!(Arc::ptr_eq(above, &column.storages[1]));
        }
    }
    expected.bits_per_index()
}

#[test]
fn repeated_top_layer_matches_block_updates_at_every_width() {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut widths = std::collections::BTreeSet::new();
    for bits in PACKED_BITS {
        for palette_len in [1_usize, 2, 3, 4, 5, 9, 17, 33, 64, 65, 200, 256] {
            let palette_len = palette_len.min(1 << bits);
            for distinct in [3, 256] {
                let palette = (0..palette_len)
                    .map(|index| (index * 37 % distinct) as u8)
                    .rev()
                    .collect::<Vec<_>>();
                let mask = (1_u32 << bits) - 1;
                let noise = packed_section(bits, &palette, |_| next() as u32 & mask);
                widths.insert(assert_repeated_layer(&noise));
                let flat_top = packed_section(bits, &palette, |linear| {
                    if linear & 15 == 15 {
                        0
                    } else {
                        next() as u32 & mask
                    }
                });
                widths.insert(assert_repeated_layer(&flat_top));
            }
        }
    }
    let every_column = packed_section(8, &(0..=255).collect::<Vec<_>>(), |linear| {
        (linear >> 4) as u32
    });
    widths.insert(assert_repeated_layer(&every_column));
    let reachable = SUPPORTED_BITS.into_iter().filter(|&bits| bits != 16);
    assert!(widths.into_iter().eq(reachable));
}

#[test]
fn uniform_and_truncated_top_layers_match_block_updates() {
    let uniform = [1, 14];
    assert_eq!(assert_repeated_layer(&uniform), 0);
    let column = DecodedBiomeColumn::decode(0, 2, &uniform, &IDS);
    assert_eq!(column.storages[1], column.storages[0]);

    let truncated = DecodedBiomeColumn::decode(0, 2, &[(4 << 1) | 1, 3, 3], &IDS);
    assert_eq!(
        truncated.storages[1].as_ref(),
        &updated_top_layer(&truncated.storages[0])
    );
}
