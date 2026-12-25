use super::*;

struct Sources {
    bounds: LightBounds,
    sky: bool,
}

impl LightBlockAccess for Sources {
    /// Two separated sources light the same cell between them.
    fn sample(&self, position: BlockPos) -> LightBlockSample {
        if !self.bounds.contains(position) {
            return LightBlockSample::Unknown;
        }
        if !self.sky && position.y == 0 {
            LightBlockSample::Resident(LightProperties::new(3, 0).unwrap())
        } else if !self.sky && position.y == 2 {
            LightBlockSample::Resident(LightProperties::new(15, 0).unwrap())
        } else {
            LightBlockSample::KnownAir
        }
    }

    /// The upper source replaces the lower one's weaker sky with direct downward sky.
    fn sky_seed(&self, position: BlockPos) -> u8 {
        if !self.sky {
            return 0;
        }
        match position.y {
            0 => 14,
            2 => 15,
            _ => 0,
        }
    }
}

/// Checks final light and provenance where a stronger source outshines a queued weaker one, and
/// that only `spreads` cells pass their light on.
fn assert_stronger_source_wins(sky: bool, spreads: usize) {
    let bounds = LightBounds::new(0, BlockPos::new(0, 0, 0), BlockPos::new(0, 2, 0)).unwrap();
    let sources = Sources { bounds, sky };
    let output = solve_light_full_with_scratch(
        &sources,
        &EmptyLight,
        bounds,
        1,
        DimensionLightProfile::Overworld {
            direct_sky_down: true,
        },
        SolverLimits::new(3, 100),
        &mut LightSolverScratch::default(),
    )
    .unwrap();
    for y in 0..=2 {
        let position = BlockPos::new(0, y, 0);
        assert_eq!(
            output.light_at(position, LightChannel::Block),
            if sky { 0 } else { 13 + y as u8 }
        );
        assert_eq!(
            output.light_at(position, LightChannel::Sky),
            if sky { 15 } else { 0 }
        );
        assert_eq!(output.has_direct_sky_provenance(0, position), sky);
    }
    assert_eq!(output.stats().increase_dequeued, spreads);
}

#[test]
fn a_block_source_raised_while_queued_spreads_once_at_its_final_level() {
    assert_stronger_source_wins(false, 3);
}

#[test]
fn direct_sky_fills_its_column_without_queued_work() {
    assert_stronger_source_wins(true, 0);
}
