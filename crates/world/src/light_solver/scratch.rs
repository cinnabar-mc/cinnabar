use super::{changes::ChangesScratch, full::FullSolveScratch, output::MutableOutputScratch};

/// Reusable worker-local buffers whose capacity follows the largest bounded solve.
/// Completed results own their data and never borrow these buffers.
#[derive(Default)]
pub struct LightSolverScratch {
    pub(super) output: MutableOutputScratch,
    pub(super) full: FullSolveScratch,
    pub(super) changes: ChangesScratch,
}

#[cfg(test)]
mod tests {
    use crate::{
        BlockPos, DimensionLightProfile, EmptyLight, LightBlockAccess, LightBlockSample,
        LightBounds, LightProperties, LightReadAccess, LightSolveError, LightSolveOutput,
        SolverLimits, solve_light_full_with_scratch,
    };

    use super::*;

    struct Fixture {
        bounds: LightBounds,
        salt: u32,
        top_seed: u8,
    }

    impl LightBlockAccess for Fixture {
        fn sample(&self, position: BlockPos) -> LightBlockSample {
            if !self.bounds.contains(position) {
                return LightBlockSample::Unknown;
            }
            let value = (position.x as u32).wrapping_mul(73_856_093)
                ^ (position.y as u32).wrapping_mul(19_349_663)
                ^ (position.z as u32).wrapping_mul(83_492_791)
                ^ self.salt;
            match value % 11 {
                0 => LightBlockSample::Unknown,
                1 => LightBlockSample::Resident(LightProperties::new(13, 0).unwrap()),
                2 => LightBlockSample::Resident(LightProperties::new(0, 15).unwrap()),
                _ => LightBlockSample::KnownAir,
            }
        }

        fn sky_seed(&self, position: BlockPos) -> u8 {
            if position.y == self.bounds.max().y {
                self.top_seed
            } else {
                0
            }
        }
    }

    /// Compares both light channels, provenance, output generations, and queue work.
    fn assert_same(actual: &LightSolveOutput, expected: &LightSolveOutput) {
        assert_eq!(actual.sub_chunks(), expected.sub_chunks());
        assert_eq!(actual.stats(), expected.stats());
        for position in actual.bounds.positions() {
            assert_eq!(
                actual.has_direct_sky_provenance(actual.dimension, position),
                expected.has_direct_sky_provenance(expected.dimension, position),
            );
        }
    }

    #[test]
    fn reused_scratch_matches_fresh_solves_across_edits_bounds_and_dimensions() {
        let mut scratch = LightSolverScratch::default();
        let mut state = 0x9347_abd1_u32;
        for generation in 0..40 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let extent = 2 + (state % 4) as i32;
            let min = BlockPos::new((state % 7) as i32 - 3, -extent, 2);
            let bounds = LightBounds::new(
                (state % 3) as i32,
                min,
                BlockPos::new(min.x + extent, 0, 2 + extent),
            )
            .unwrap();
            let fixture = Fixture {
                bounds,
                salt: state,
                top_seed: 15,
            };
            let profile = match state % 3 {
                0 => DimensionLightProfile::Nether,
                1 => DimensionLightProfile::Overworld {
                    direct_sky_down: false,
                },
                _ => DimensionLightProfile::Overworld {
                    direct_sky_down: true,
                },
            };
            let solve = |scratch: &mut LightSolverScratch| {
                solve_light_full_with_scratch(
                    &fixture,
                    &EmptyLight,
                    bounds,
                    generation,
                    profile,
                    SolverLimits::new(216, 30_000),
                    scratch,
                )
                .unwrap()
            };
            assert_same(
                &solve(&mut scratch),
                &solve(&mut LightSolverScratch::default()),
            );
        }
    }

    #[test]
    fn failed_solves_do_not_leak_values_or_queued_work() {
        let bounds = LightBounds::new(0, BlockPos::new(0, 0, 0), BlockPos::new(3, 3, 3)).unwrap();
        let moved = LightBounds::new(1, BlockPos::new(-3, 0, 5), BlockPos::new(-1, 4, 8)).unwrap();
        let solve = |bounds, top_seed, max_queue_entries, scratch: &mut LightSolverScratch| {
            solve_light_full_with_scratch(
                &Fixture {
                    bounds,
                    salt: 41,
                    top_seed,
                },
                &EmptyLight,
                bounds,
                1,
                DimensionLightProfile::Overworld {
                    direct_sky_down: true,
                },
                SolverLimits::new(64, max_queue_entries),
                scratch,
            )
        };
        let mut scratch = LightSolverScratch::default();
        assert!(matches!(
            solve(bounds, 15, 3, &mut scratch),
            Err(LightSolveError::QueueLimitExceeded { .. })
        ));
        assert!(matches!(
            solve(bounds, 16, 10_000, &mut scratch),
            Err(LightSolveError::LightValueOutOfRange { value: 16 })
        ));
        for bounds in [bounds, moved] {
            assert_same(
                &solve(bounds, 15, 10_000, &mut scratch).unwrap(),
                &solve(bounds, 15, 10_000, &mut LightSolverScratch::default()).unwrap(),
            );
        }
    }
}
