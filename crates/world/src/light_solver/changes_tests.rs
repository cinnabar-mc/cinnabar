use std::{cell::Cell, collections::BTreeMap};

use super::*;

/// Blocks from a stable pattern with edited cells on top.
struct Edited {
    bounds: LightBounds,
    edits: BTreeMap<BlockPos, LightBlockSample>,
}

fn resident(emission: u8, filter: u8) -> LightBlockSample {
    LightBlockSample::Resident(LightProperties::new(emission, filter).unwrap())
}

fn pattern(position: BlockPos) -> u32 {
    (position.x as u32).wrapping_mul(73_856_093)
        ^ (position.y as u32).wrapping_mul(19_349_663)
        ^ (position.z as u32).wrapping_mul(83_492_791)
}

impl LightBlockAccess for Edited {
    fn sample(&self, position: BlockPos) -> LightBlockSample {
        if let Some(sample) = self.edits.get(&position) {
            return *sample;
        }
        match pattern(position) % 29 {
            0 => LightBlockSample::Unknown,
            1..=4 => resident(0, 15),
            5 => resident(0, 3),
            6 => resident(9, 2),
            _ => LightBlockSample::KnownAir,
        }
    }

    fn sky_seed(&self, position: BlockPos) -> u8 {
        if position.y == self.bounds.max.y {
            15
        } else if pattern(position).is_multiple_of(97) {
            9
        } else {
            0
        }
    }
}

/// The light around the bounds.
#[derive(Clone, Copy, Debug)]
enum Halo {
    /// Block light from the west and open sky from above.
    Lit,
    /// Every cell unknown, untrusted or trusted at any level, direct or not.
    Mixed,
}

/// The previous solve inside the bounds and a fixed halo outside.
struct Prior<'a> {
    output: Option<&'a LightSolveOutput>,
    bounds: LightBounds,
    halo: Halo,
}

impl LightReadAccess for Prior<'_> {
    fn read_light(&self, _dimension: i32, position: BlockPos, channel: LightChannel) -> u8 {
        self.output
            .map_or(0, |output| output.light_at(position, channel))
    }

    fn has_direct_sky_provenance(&self, dimension: i32, position: BlockPos) -> bool {
        self.output
            .is_some_and(|output| output.has_direct_sky_provenance(dimension, position))
    }

    fn boundary_light(
        &self,
        _dimension: i32,
        position: BlockPos,
        channel: LightChannel,
    ) -> BoundaryLightSample {
        match self.halo {
            Halo::Lit if position.x < self.bounds.min.x && channel == LightChannel::Block => {
                BoundaryLightSample::trusted(11, false).unwrap()
            }
            Halo::Lit if position.y > self.bounds.max.y && channel == LightChannel::Sky => {
                BoundaryLightSample::trusted(15, true).unwrap()
            }
            Halo::Lit => BoundaryLightSample::unknown(),
            Halo::Mixed => {
                let value = pattern(position)
                    .wrapping_add(light_channel_index(channel) as u32)
                    .wrapping_mul(0x9e37_79b9)
                    >> 16;
                match value % 5 {
                    0 => BoundaryLightSample::unknown(),
                    1 => BoundaryLightSample::untrusted(),
                    2 => BoundaryLightSample::trusted((value >> 4) as u8 % 16, false).unwrap(),
                    kind => BoundaryLightSample::trusted(15, kind == 3).unwrap(),
                }
            }
        }
    }
}

#[test]
fn relighting_only_changed_cells_matches_a_whole_solve_after_each_edit() {
    let kinds = [
        LightBlockSample::Unknown,
        LightBlockSample::KnownAir,
        LightBlockSample::KnownAir,
        resident(0, 15),
        resident(15, 0),
        resident(14, 15),
        resident(0, 3),
        resident(9, 2),
    ];
    // Two sections stacked, so edits cross the section border at y = 0 as well as the bounds.
    let bounds = LightBounds::new(0, BlockPos::new(0, -16, 0), BlockPos::new(15, 15, 15)).unwrap();
    let limits = SolverLimits::new(16 * 32 * 16, 1_000_000);
    let mut random = 0x2545_f491_u32;
    let mut next = move |below: u32| {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random % below
    };
    let profiles = [
        DimensionLightProfile::Overworld {
            direct_sky_down: true,
        },
        DimensionLightProfile::Overworld {
            direct_sky_down: false,
        },
        DimensionLightProfile::Nether,
        DimensionLightProfile::End,
    ];
    for (profile, halo) in profiles
        .into_iter()
        .flat_map(|profile| [(profile, Halo::Lit), (profile, Halo::Mixed)])
    {
        let mut blocks = Edited {
            bounds,
            edits: BTreeMap::new(),
        };
        let mut scratch = LightSolverScratch::default();
        let solve = |blocks: &Edited, prior: &Prior<'_>, generation, scratch: &mut _| {
            solve_light_full_with_scratch(
                blocks, prior, bounds, generation, profile, limits, scratch,
            )
            .unwrap()
        };
        let unlit = Prior {
            output: None,
            bounds,
            halo,
        };
        let mut previous = solve(&blocks, &unlit, 0, &mut scratch);
        for generation in 1..=60 {
            let mut changed = Vec::new();
            for _ in 0..=next(3) {
                // Cells on a face, the section border or anywhere, about evenly.
                let mut axis = |len: u32| match next(3) {
                    0 => 0,
                    1 => len - 1,
                    _ => next(len),
                };
                let mut position = BlockPos::new(axis(16) as i32, 0, axis(16) as i32);
                position.y = match next(4) {
                    0 => -1 + next(2) as i32,
                    1 => [bounds.min.y, bounds.max.y][next(2) as usize],
                    _ => next(32) as i32 - 16,
                };
                blocks
                    .edits
                    .insert(position, kinds[next(kinds.len() as u32) as usize]);
                changed.push(position);
            }
            let prior = Prior {
                output: Some(&previous),
                bounds,
                halo,
            };
            let whole = solve(&blocks, &prior, generation, &mut scratch);
            let changes = solve_light_changes_with_scratch(
                &blocks,
                &prior,
                bounds,
                profile,
                limits,
                &mut scratch,
                &changed,
            )
            .unwrap();
            let by_position = changes
                .iter()
                .map(|change| (change.position, *change))
                .collect::<BTreeMap<_, _>>();
            assert_eq!(by_position.len(), changes.len(), "a cell is reported twice");
            let light = |output: &LightSolveOutput, position| LightCellChange {
                position,
                block: output.light_at(position, LightChannel::Block),
                sky: output.light_at(position, LightChannel::Sky),
                direct_sky: output.has_direct_sky_provenance(0, position),
            };
            for position in bounds.positions() {
                let before = light(&previous, position);
                let after = light(&whole, position);
                assert_eq!(
                    by_position.get(&position),
                    (before != after).then_some(&after),
                    "{before:?} after edit {generation} {changed:?}, {profile:?}, {halo:?}"
                );
            }
            for (key, expected) in whole.sub_chunks() {
                let section = changes
                    .iter()
                    .filter(|change| split_position(0, change.position).0 == *key)
                    .copied()
                    .collect::<Vec<_>>();
                assert_eq!(
                    &previous.sub_chunks()[key].with_changes(&section, generation),
                    expected.as_ref()
                );
            }
            previous = whole;
        }
    }
}

/// Solid stone around one open cell, counting block reads.
struct Quarry {
    opened: BlockPos,
    reads: Cell<usize>,
}

impl LightBlockAccess for Quarry {
    fn sample(&self, position: BlockPos) -> LightBlockSample {
        self.reads.set(self.reads.get() + 1);
        if position == self.opened {
            LightBlockSample::KnownAir
        } else {
            resident(0, 15)
        }
    }
}

/// The cell, its neighbours and theirs answer for an edit no light reaches.
#[test]
fn an_edit_in_the_dark_reads_only_the_blocks_around_it() {
    let bounds = LightBounds::new(0, BlockPos::new(0, 0, 0), BlockPos::new(15, 15, 15)).unwrap();
    let blocks = Quarry {
        opened: BlockPos::new(7, 7, 7),
        reads: Cell::new(0),
    };
    let changes = solve_light_changes_with_scratch(
        &blocks,
        &EmptyLight,
        bounds,
        DimensionLightProfile::Overworld {
            direct_sky_down: true,
        },
        SolverLimits::new(4_096, 1_000),
        &mut LightSolverScratch::default(),
        &[blocks.opened],
    )
    .unwrap();
    assert_eq!(changes, []);
    assert!(blocks.reads.get() <= 25, "{} reads", blocks.reads.get());
}

#[test]
fn a_relight_past_its_queue_limit_fails_and_leaves_the_scratch_usable() {
    let bounds = LightBounds::new(0, BlockPos::new(0, 0, 0), BlockPos::new(15, 15, 15)).unwrap();
    let torch = BlockPos::new(8, 8, 8);
    let mut blocks = Edited {
        bounds,
        edits: bounds
            .positions()
            .map(|position| (position, LightBlockSample::KnownAir))
            .collect(),
    };
    blocks.edits.insert(torch, resident(14, 0));
    let mut scratch = LightSolverScratch::default();
    let mut relight = |max_queue_entries| {
        solve_light_changes_with_scratch(
            &blocks,
            &EmptyLight,
            bounds,
            DimensionLightProfile::Nether,
            SolverLimits::new(4_096, max_queue_entries),
            &mut scratch,
            &[torch],
        )
    };
    let expected = relight(100_000).unwrap();
    assert_eq!(
        relight(3),
        Err(LightSolveError::QueueLimitExceeded { max: 3 })
    );
    assert_eq!(relight(100_000).unwrap(), expected);
    assert!(expected.len() > 1_000);
}
