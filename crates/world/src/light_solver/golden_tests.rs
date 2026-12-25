use super::*;

struct BaselineBlocks;

impl LightBlockAccess for BaselineBlocks {
    fn sample(&self, position: BlockPos) -> LightBlockSample {
        if (position.x.wrapping_mul(3) ^ position.y ^ position.z.wrapping_mul(5)) & 31 == 0 {
            LightBlockSample::Resident(LightProperties::new(9, 2).unwrap())
        } else {
            LightBlockSample::KnownAir
        }
    }

    fn sky_seed(&self, position: BlockPos) -> u8 {
        if position.y.rem_euclid(23) == 0 {
            15
        } else {
            0
        }
    }
}

fn fingerprint(output: &LightSolveOutput) -> (u64, u64, usize, LightSolveStats) {
    let mut light_hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut provenance_hash = light_hash;
    for position in output.bounds.positions() {
        for channel in [LightChannel::Block, LightChannel::Sky] {
            light_hash ^= u64::from(output.light_at(position, channel));
            light_hash = light_hash.wrapping_mul(0x100_0000_01b3);
        }
        provenance_hash ^= u64::from(output.direct_sky.contains(&position));
        provenance_hash = provenance_hash.wrapping_mul(0x100_0000_01b3);
    }
    for (key, light) in output.sub_chunks() {
        for value in [key.dimension, key.x, key.y, key.z] {
            light_hash ^= value as u64;
            light_hash = light_hash.wrapping_mul(0x100_0000_01b3);
        }
        light_hash ^= light.generation();
        light_hash = light_hash.wrapping_mul(0x100_0000_01b3);
    }
    (
        light_hash,
        provenance_hash,
        output.sub_chunks().len(),
        output.stats(),
    )
}

#[test]
fn full_column_output_matches_recorded_values() {
    let mut mapping_work = Vec::new();
    for (label, bounds) in [
        (
            "16x16x16",
            LightBounds::new(0, BlockPos::new(-16, 0, 17), BlockPos::new(-1, 15, 32)).unwrap(),
        ),
        (
            "16x384x16",
            LightBounds::new(0, BlockPos::new(-16, -64, 17), BlockPos::new(-1, 319, 32)).unwrap(),
        ),
    ] {
        let volume = bounds.volume().unwrap();
        super::types::take_dense_index_calls();
        let output = solve_light_full_with_scratch(
            &BaselineBlocks,
            &EmptyLight,
            bounds,
            0x1234_5678,
            DimensionLightProfile::Overworld {
                direct_sky_down: true,
            },
            SolverLimits::new(volume, volume.saturating_mul(64)),
            &mut LightSolverScratch::default(),
        )
        .unwrap();
        let index_calls = super::types::take_dense_index_calls();
        mapping_work.push((label, volume, index_calls));
        let expected = match label {
            "16x16x16" => (
                11_701_639_296_605_938_954,
                3_729_786_652_408_525_661,
                2,
                LightSolveStats {
                    increase_dequeued: 7_562,
                    queue_peak: 1_337,
                },
            ),
            "16x384x16" => (
                12_412_752_408_638_411_408,
                17_288_014_161_954_932_521,
                48,
                LightSolveStats {
                    increase_dequeued: 171_839,
                    queue_peak: 36_166,
                },
            ),
            _ => unreachable!(),
        };
        eprintln!(
            "light_fixture {label} increase_dequeued={} queue_peak={} dense_index_calls={index_calls}",
            output.stats().increase_dequeued,
            output.stats().queue_peak
        );
        let actual = fingerprint(&output);
        assert_eq!(
            (actual.0, actual.1, actual.2),
            (expected.0, expected.1, expected.2),
            "{label}"
        );
        assert!(
            actual.3.increase_dequeued <= expected.3.increase_dequeued,
            "{label}: {:?}",
            actual.3
        );
        assert!(
            actual.3.queue_peak <= expected.3.queue_peak,
            "{label}: {:?}",
            actual.3
        );
    }
    for (label, volume, index_calls) in mapping_work {
        assert!(
            index_calls <= volume / 8,
            "{label}: {index_calls} dense-coordinate conversions exceed the work ceiling"
        );
    }
}
