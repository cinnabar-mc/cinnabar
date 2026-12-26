use super::*;

#[test]
fn covered_snow_cannot_accumulate_a_third_primary() {
    let snow = ResolvedPaletteEntry {
        network_value: 1,
        sequential_id: Some(1),
        kind: VisualKind::Model,
        variant: BLOCK_VISUAL_VARIANT_TOP_SNOW,
        ..ResolvedPaletteEntry::DIAGNOSTIC
    };
    let plant = ResolvedPaletteEntry {
        network_value: 2,
        sequential_id: Some(2),
        kind: VisualKind::Cross,
        ..ResolvedPaletteEntry::DIAGNOSTIC
    };
    for order in [[snow, plant], [plant, snow]] {
        let mut contributors = ResolvedContributors::default();
        for entry in order {
            contributors.push(entry);
        }
        assert_eq!(
            contributors.primary_network_value(),
            Some(snow.network_value)
        );
        assert_eq!(
            contributors.extra_model.unwrap().network_value,
            plant.network_value
        );
        contributors.push(plant);
        assert_eq!(contributors.primary_network_value(), None);
        assert!(contributors.extra_model.is_none());
        assert_eq!(
            contributors.diagnostic_network_value(),
            Some(plant.network_value)
        );
    }
}

/// A two-layer section: a three-bit layer, whose words hold ten indices, over a one-bit layer.
fn mixed_section() -> world::SubChunk {
    layered_section(3, 5)
}

/// Packs a variable-width primary palette over the same one-bit extra layer.
fn layered_section(bits: u32, len: u32) -> world::SubChunk {
    fn var_i32(out: &mut Vec<u8>, value: i32) {
        let mut encoded = ((value << 1) ^ (value >> 31)) as u32;
        loop {
            let byte = (encoded & 0x7f) as u8;
            encoded >>= 7;
            if encoded == 0 {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }
    fn layer(out: &mut Vec<u8>, bits: u32, palette: &[i32], mut index: impl FnMut(usize) -> u32) {
        out.push(((bits as u8) << 1) | 1);
        let per_word = 32 / bits as usize;
        for word in 0..4096_usize.div_ceil(per_word) {
            let mut packed = 0_u32;
            for slot in 0..per_word {
                let linear = word * per_word + slot;
                if linear < 4096 {
                    packed |= index(linear) << (slot as u32 * bits);
                }
            }
            out.extend(packed.to_le_bytes());
        }
        var_i32(out, palette.len() as i32);
        for &entry in palette {
            var_i32(out, entry);
        }
    }
    let mut seed = 0x9e37_79b9_u32;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let mut bytes = vec![8, 2];
    let palette = (0..len as i32).collect::<Vec<_>>();
    layer(&mut bytes, bits, &palette, |_| next() % len);
    layer(&mut bytes, 1, &[0, 2], |linear| u32::from(linear % 7 == 0));
    world::SubChunk::decode(&bytes, &world::RawBlockIds { air: 0 })
}

// The mesher decodes its section once; every voxel, and any coordinate outside the section, must
// answer exactly as the packed lookups do.
#[test]
fn decoded_voxels_answer_as_packed_lookups() {
    let section = mixed_section();
    let visuals = assets::RuntimeAssets::diagnostic();
    let facts = || {
        PaletteFacts::new(
            BlockClassifier::new(0),
            &visuals,
            NetworkIdMode::Sequential,
            &section,
        )
    };
    let packed = facts();
    let mut decoded = facts();
    decoded.decode_voxels();
    assert!(decoded.decoded);
    for x in 0..=SIDE {
        for y in 0..SIDE {
            for z in 0..SIDE {
                assert_eq!(
                    format!("{:?}", decoded.at(x, y, z)),
                    format!("{:?}", packed.at(x, y, z)),
                    "voxel {x},{y},{z}"
                );
                assert_eq!(
                    decoded.seasonal_shelters_at(x, y, z),
                    packed.seasonal_shelters_at(x, y, z)
                );
            }
        }
    }
}

// Masks classify each decoded answer once; every voxel must still see its own `at` answer.
#[test]
fn voxel_classes_match_each_voxels_answer() {
    let section = mixed_section();
    let visuals = assets::RuntimeAssets::diagnostic();
    let facts = || {
        PaletteFacts::new(
            BlockClassifier::new(0),
            &visuals,
            NetworkIdMode::Sequential,
            &section,
        )
    };
    let packed = facts();
    let mut decoded = facts();
    decoded.decode_voxels();
    assert!(decoded.decoded);
    for source in [&packed, &decoded] {
        let mut visits = vec![0_u8; SIDE * SIDE * SIDE];
        source.for_each_voxel_class(
            |entry| (entry.network_value, entry.sequential_id),
            |x, y, z, class| {
                let answer = packed.at(x, y, z);
                assert_eq!(class, (answer.network_value, answer.sequential_id));
                visits[(x << 8) | (z << 4) | y] += 1;
            },
        );
        assert!(visits.iter().all(|&count| count == 1));
    }
}

/// Observes every palette scratch allocation so warm jobs must keep their backing storage.
fn palette_buffers(scratch: &PaletteScratch) -> [(usize, usize); 9] {
    [
        (
            scratch.entries.as_ptr() as usize,
            scratch.entries.capacity(),
        ),
        (
            scratch.offsets.as_ptr() as usize,
            scratch.offsets.capacity(),
        ),
        (
            scratch.decoded.voxels.as_ptr() as usize,
            scratch.decoded.voxels.capacity(),
        ),
        (
            scratch.decoded.entries.as_ptr() as usize,
            scratch.decoded.entries.capacity(),
        ),
        (
            scratch.decoded.shelters.as_ptr() as usize,
            scratch.decoded.shelters.capacity(),
        ),
        (
            scratch.decoded.model_candidates.as_ptr() as usize,
            scratch.decoded.model_candidates.capacity(),
        ),
        (
            scratch.decoded.model_entries.as_ptr() as usize,
            scratch.decoded.model_entries.capacity(),
        ),
        (
            scratch.indices.as_ptr() as usize,
            scratch.indices.capacity(),
        ),
        (
            scratch.answer_of.as_ptr() as usize,
            scratch.answer_of.capacity(),
        ),
    ]
}

#[test]
fn warm_palette_jobs_keep_allocations_and_replace_poisoned_answers() {
    let section = mixed_section();
    let assets = RuntimeAssets::diagnostic();
    let mut scratch = PaletteScratch::default();
    let mut retained = None;
    for _ in 0..3 {
        let mut facts = PaletteFacts::with_scratch(
            BlockClassifier::new(0),
            &assets,
            NetworkIdMode::Sequential,
            &section,
            scratch,
        );
        facts.decode_voxels();
        let fresh = PaletteFacts::new(
            BlockClassifier::new(0),
            &assets,
            NetworkIdMode::Sequential,
            &section,
        );
        for x in 0..SIDE {
            for y in 0..SIDE {
                for z in 0..SIDE {
                    assert_eq!(
                        format!("{:?}", facts.at(x, y, z)),
                        format!("{:?}", fresh.at(x, y, z))
                    );
                }
            }
        }
        scratch = facts.scratch;
        let buffers = palette_buffers(&scratch);
        if let Some(retained) = retained {
            assert_eq!(buffers, retained);
        }
        retained = Some(buffers);
        scratch.decoded.voxels.fill(u16::MAX);
        scratch.answer_of.fill(0);
        scratch.decoded.entries.fill(ResolvedPaletteEntry::AIR);
        scratch.decoded.shelters.fill(false);
        scratch.decoded.model_candidates.fill(true);
        scratch.decoded.model_entries.fill([None, None]);
    }
}

#[test]
fn palette_scratch_discards_every_oversized_buffer() {
    let mut scratch = PaletteScratch::default();
    let oversized = MAX_DECODED_COMBINATIONS * crate::scratch::RETAIN_MULTIPLIER + 1;
    scratch.entries.resize(oversized, ResolvedPaletteEntry::AIR);
    scratch.offsets.resize(oversized, 0);
    scratch.decoded.voxels.resize(oversized, 0);
    scratch
        .decoded
        .entries
        .resize(oversized, ResolvedPaletteEntry::AIR);
    scratch.decoded.shelters.resize(oversized, false);
    scratch.decoded.model_candidates.resize(oversized, false);
    scratch
        .decoded
        .model_entries
        .resize(oversized, [None, None]);
    scratch.indices.resize(oversized, 0);
    scratch.answer_of.resize(oversized, 0);
    scratch.reset();
    assert_eq!(scratch.retained_bytes(), 0);
    assert!(
        palette_buffers(&scratch)
            .iter()
            .all(|&(_, capacity)| capacity == 0)
    );
}

/// Every role and flag pairing a palette entry can carry, with the kinds that change how a lone
/// entry resolves.
fn entry_kinds() -> Vec<ResolvedPaletteEntry> {
    let mut entries = Vec::new();
    for contributor_role in [
        ContributorRole::Primary,
        ContributorRole::LiquidAdditional,
        ContributorRole::Air,
    ] {
        for flags in [
            BlockFlags::empty(),
            BlockFlags::AIR,
            BlockFlags::CUBE_GEOMETRY,
            BlockFlags::OCCLUDES_FULL_FACE,
            BlockFlags::OCCLUDES_FULL_FACE | BlockFlags::CUBE_GEOMETRY,
            BlockFlags::OCCLUDES_FULL_FACE | BlockFlags::AIR,
        ] {
            for kind in [VisualKind::Cube, VisualKind::Liquid, VisualKind::Cross] {
                entries.push(ResolvedPaletteEntry {
                    contributor_role,
                    flags,
                    kind,
                    ..ResolvedPaletteEntry::DIAGNOSTIC
                });
            }
        }
    }
    entries
}

// Indices past the resolved entries answer as a truncated storage does: a diagnostic that hides
// nothing.
#[test]
fn occluding_rows_match_each_voxels_answer() {
    let layered = mixed_section();
    let single = {
        let values = std::array::from_fn(|linear| (linear as u32 * 7 + linear as u32 / 13) % 5);
        world::SubChunk::from_runtime_ids(&values)
    };
    let kinds = entry_kinds();
    let visuals = RuntimeAssets::diagnostic();
    for section in [&single, &layered] {
        for first in 0..kinds.len() {
            for resolved in 0..=5 {
                let mut facts = PaletteFacts::new(
                    BlockClassifier::new(0),
                    &visuals,
                    NetworkIdMode::Sequential,
                    section,
                );
                let mut entries = kinds.iter().copied().cycle().skip(first).step_by(7);
                facts.scratch.entries.clear();
                facts.scratch.offsets = vec![0];
                for _ in section.storages() {
                    facts
                        .scratch
                        .entries
                        .extend(entries.by_ref().take(resolved));
                    let end = facts.scratch.entries.len();
                    facts.scratch.offsets.push(end);
                }
                for plane in [0, 9, SIDE - 1] {
                    for axis in 0..3 {
                        let coordinate = |u, v| match axis {
                            0 => [plane, v, u],
                            1 => [u, plane, v],
                            _ => [u, v, plane],
                        };
                        let every = facts.occluding_rows([u16::MAX; SIDE], coordinate);
                        let wanted = std::array::from_fn(|v| 0x9d2b_u16.rotate_left(v as u32));
                        assert_eq!(
                            facts.occluding_rows(wanted, coordinate),
                            std::array::from_fn(|v| every[v] & wanted[v])
                        );
                        for (v, row) in every.into_iter().enumerate() {
                            for u in 0..SIDE {
                                let [x, y, z] = coordinate(u, v);
                                assert_eq!(
                                    row & (1 << u) != 0,
                                    facts
                                        .at(x, y, z)
                                        .flags
                                        .contains(BlockFlags::OCCLUDES_FULL_FACE),
                                    "{resolved} entries from {first}, voxel {x},{y},{z}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Sixteen-bit indices and sparse layer products keep the decoded path and packed answers.
#[test]
fn wide_palette_decodes_only_observed_combinations() {
    let visuals = assets::RuntimeAssets::diagnostic();
    for len in [257, 3000] {
        let section = layered_section(16, len);
        let facts = || {
            PaletteFacts::new(
                BlockClassifier::new(0),
                &visuals,
                NetworkIdMode::Sequential,
                &section,
            )
        };
        let packed = facts();
        let mut decoded = facts();
        decoded.decode_voxels();
        assert!(decoded.decoded);
        assert!(decoded.scratch.decoded.entries.len() > 256);
        assert!(decoded.scratch.answer_of.len() <= MAX_DECODED_COMBINATIONS);
        for i in 0..world::BLOCKS_PER_SUB_CHUNK {
            let (x, y, z) = (i >> 8, i & 15, (i >> 4) & 15);
            assert_eq!(
                decoded.at(x, y, z).network_value,
                packed.at(x, y, z).network_value
            );
            assert_eq!(
                decoded.seasonal_shelters_at(x, y, z),
                packed.seasonal_shelters_at(x, y, z)
            );
        }
    }
}
