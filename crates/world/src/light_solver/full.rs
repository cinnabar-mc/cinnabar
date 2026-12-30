//! A full solve: light computed from the blocks, sky seeds and trusted halo alone. Light is a
//! fixed point of those inputs, so the retained interior light is never read or darkened, which
//! costs more than solving afresh.
//!
//! Cells live in a dense grid padded by one blocked cell on every side, so neighbour steps need
//! no bounds checks. Direct sky is one top-down pass per column; the rest of each channel spreads
//! from 15 down through per-level buckets, so a cell spreads once, at its final level.

use std::ops::RangeInclusive;

use crate::{BLOCKS_PER_SUB_CHUNK, LightChannel, SUB_CHUNK_SIDE, SubChunkKey};

use super::{
    output::LightSolveOutput,
    scratch::LightSolverScratch,
    types::{
        BlockPos, BoundaryLightSection, DimensionLightProfile, LightBlockAccess, LightBlockSample,
        LightBounds, LightReadAccess, LightSolveError, LightSolveStats, NEIGHBOURS, SolverLimits,
        enqueue_counted, light_axis_len,
    },
};

/// Filter of a padded cell light never enters: outside the bounds, or an unknown block.
const BLOCKED: u8 = u8::MAX;

/// Light levels; a cell at level 1 or 0 lights no neighbour.
const LEVELS: usize = 16;

/// Worker-local grids and buckets for [`solve_light_full_with_scratch`].
#[derive(Default)]
pub(super) struct FullSolveScratch {
    filter: Vec<u8>,
    block: Vec<u8>,
    sky: Vec<u8>,
    dark: Vec<SubChunkKey>,
    /// Per column of the top face: trusted direct sky enters it from above.
    direct_above: Vec<bool>,
    buckets: [Vec<u32>; LEVELS],
    /// One section's samples, from a source's whole-section read.
    section: Vec<LightBlockSample>,
}

/// The padded grid's shape: in-bounds extents and the index steps along each axis.
#[derive(Clone, Copy)]
struct Grid {
    x_len: usize,
    y_len: usize,
    z_len: usize,
    x_step: usize,
    y_step: usize,
}

impl Grid {
    fn new(bounds: LightBounds) -> Self {
        let x_len = light_axis_len(bounds.min().x, bounds.max().x);
        let y_len = light_axis_len(bounds.min().y, bounds.max().y);
        let z_len = light_axis_len(bounds.min().z, bounds.max().z);
        let y_step = z_len + 2;
        Self {
            x_len,
            y_len,
            z_len,
            x_step: (y_len + 2) * y_step,
            y_step,
        }
    }

    fn volume(self) -> usize {
        (self.x_len + 2) * self.x_step
    }

    /// The padded index of in-bounds cell `[x, y, z]`, counted from the bounds' minimum.
    #[inline]
    fn index(self, x: usize, y: usize, z: usize) -> usize {
        (x + 1) * self.x_step + (y + 1) * self.y_step + z + 1
    }

    /// Index offsets to the six face neighbours, in [`NEIGHBOURS`] order.
    fn steps(self) -> [isize; 6] {
        let (x, y) = (self.x_step as isize, self.y_step as isize);
        [-x, x, -y, y, -1, 1]
    }
}

/// Solves `bounds` from `blocks` and the trusted halo of `prior`, ignoring `prior`'s interior
/// light.
#[allow(clippy::too_many_arguments)]
pub fn solve_light_full_with_scratch<A: LightBlockAccess, P: LightReadAccess>(
    blocks: &A,
    prior: &P,
    bounds: LightBounds,
    generation: u64,
    profile: DimensionLightProfile,
    limits: SolverLimits,
    scratch: &mut LightSolverScratch,
) -> Result<LightSolveOutput, LightSolveError> {
    let volume = bounds.volume().ok_or(LightSolveError::VoxelLimitExceeded {
        requested: usize::MAX,
        max: limits.max_voxels,
    })?;
    if volume > limits.max_voxels {
        return Err(LightSolveError::VoxelLimitExceeded {
            requested: volume,
            max: limits.max_voxels,
        });
    }
    let grid = Grid::new(bounds);
    let full = &mut scratch.full;
    reset(&mut full.filter, grid.volume(), BLOCKED);
    reset(&mut full.block, grid.volume(), 0);
    reset(&mut full.sky, grid.volume(), 0);
    full.dark.clear();
    reset(&mut full.direct_above, grid.x_len * grid.z_len, false);

    read_blocks(blocks, bounds, grid, profile, full)?;
    seed_halo(blocks, prior, bounds, grid, profile, full);
    if profile.direct_sky_down() {
        fill_direct_sky(grid, full);
    }

    let mut stats = LightSolveStats::default();
    let mut queued_total = 0_usize;
    let FullSolveScratch {
        filter,
        block,
        sky,
        buckets,
        ..
    } = full;
    spread(
        grid,
        filter,
        block,
        buckets,
        limits,
        &mut queued_total,
        &mut stats,
    )?;
    if profile.allows_sky() {
        spread(
            grid,
            filter,
            sky,
            buckets,
            limits,
            &mut queued_total,
            &mut stats,
        )?;
    }

    Ok(LightSolveOutput::pack(
        bounds,
        generation,
        stats,
        &full.dark,
        |x, y, z| {
            let cell = grid.index(x, y, z);
            // Only an unattenuated direct ray can retain level 15 in this profile.
            (full.filter[cell] != BLOCKED).then(|| {
                (
                    [full.block[cell], full.sky[cell]],
                    profile.direct_sky_down() && full.sky[cell] == 15,
                )
            })
        },
    ))
}

/// Empties `values` and refills it with `volume` copies of `fill`, keeping its allocation.
fn reset<T: Copy>(values: &mut Vec<T>, volume: usize, fill: T) {
    values.clear();
    values.resize(volume, fill);
}

/// Copies each known cell's filter, emission and sky seed less its filter into the grid, a
/// section at a time through the source's whole-section read where it has one.
fn read_blocks<A: LightBlockAccess>(
    blocks: &A,
    bounds: LightBounds,
    grid: Grid,
    profile: DimensionLightProfile,
    full: &mut FullSolveScratch,
) -> Result<(), LightSolveError> {
    let side = SUB_CHUNK_SIDE as i64;
    let (min, max) = (bounds.min(), bounds.max());
    let lower = |value: i32| i64::from(value).div_euclid(side);
    full.section.clear();
    full.section
        .resize(BLOCKS_PER_SUB_CHUNK, LightBlockSample::Unknown);
    let section: &mut [LightBlockSample; BLOCKS_PER_SUB_CHUNK] = (&mut full.section[..])
        .try_into()
        .expect("the section buffer holds one sub-chunk");
    for section_x in lower(min.x)..=lower(max.x) {
        for section_y in lower(min.y)..=lower(max.y) {
            for section_z in lower(min.z)..=lower(max.z) {
                // Section indices of in-bounds blocks fit an i32 sub-chunk coordinate.
                let key = SubChunkKey::new(
                    bounds.dimension(),
                    section_x as i32,
                    section_y as i32,
                    section_z as i32,
                );
                let bulk = blocks.sample_section(key, section);
                let origin = [section_x * side, section_y * side, section_z * side];
                let clip = |axis: usize, low: i32, high: i32| {
                    i64::from(low).max(origin[axis])..=i64::from(high).min(origin[axis] + side - 1)
                };
                // Opaque, non-emitting sections cannot transmit either channel. Leave the
                // grid blocked but retain known darkness and validate every supplied seed.
                if bulk
                    && section
                        .iter()
                        .all(|sample| sample.filter() == Some(15) && sample.emission() == 0)
                {
                    full.dark.push(key);
                    for x in clip(0, min.x, max.x) {
                        for y in clip(1, min.y, max.y) {
                            for z in clip(2, min.z, max.z) {
                                let value =
                                    blocks.sky_seed(BlockPos::new(x as i32, y as i32, z as i32));
                                if value > 15 {
                                    return Err(LightSolveError::LightValueOutOfRange { value });
                                }
                            }
                        }
                    }
                    continue;
                }
                for world_x in clip(0, min.x, max.x) {
                    for world_y in clip(1, min.y, max.y) {
                        for world_z in clip(2, min.z, max.z) {
                            // Every clipped coordinate lies within the bounds.
                            let position =
                                BlockPos::new(world_x as i32, world_y as i32, world_z as i32);
                            let sample = if bulk {
                                let local =
                                    |value: i64, axis: usize| (value - origin[axis]) as usize;
                                section[local(world_x, 0) << 8
                                    | local(world_z, 2) << 4
                                    | local(world_y, 1)]
                            } else {
                                blocks.sample(position)
                            };
                            let Some(filter) = sample.filter() else {
                                continue;
                            };
                            let cell = grid.index(
                                (world_x - i64::from(min.x)) as usize,
                                (world_y - i64::from(min.y)) as usize,
                                (world_z - i64::from(min.z)) as usize,
                            );
                            full.filter[cell] = filter;
                            full.block[cell] = sample.emission();
                            let seed = blocks.sky_seed(position);
                            if seed > 15 {
                                return Err(LightSolveError::LightValueOutOfRange { value: seed });
                            }
                            if profile.allows_sky() {
                                full.sky[cell] = seed.saturating_sub(filter);
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Raises each face cell to the light its trusted halo neighbours send in, recording the top
/// face's columns that direct sky enters from above. Each face resolves a neighbour sub-chunk
/// once, through the sources' whole-section reads where they have them.
fn seed_halo<A: LightBlockAccess, P: LightReadAccess>(
    blocks: &A,
    prior: &P,
    bounds: LightBounds,
    grid: Grid,
    profile: DimensionLightProfile,
    full: &mut FullSolveScratch,
) {
    let (min, max) = (bounds.min(), bounds.max());
    for (direction, offset) in NEIGHBOURS.into_iter().enumerate() {
        let face = if direction % 2 == 0 { min } else { max };
        let Some(outside) = face.checked_offset(offset) else {
            continue;
        };
        let mut halo = Halo {
            direction,
            low: [min.x, min.y, min.z],
            high: [max.x, max.y, max.z],
        };
        let axis = direction / 2;
        halo.low[axis] = [outside.x, outside.y, outside.z][axis];
        halo.high[axis] = halo.low[axis];
        for section_x in halo.sections(0) {
            for section_y in halo.sections(1) {
                for section_z in halo.sections(2) {
                    let key = SubChunkKey::new(bounds.dimension(), section_x, section_y, section_z);
                    let known = blocks.is_section_known(key);
                    let light = prior.boundary_section(key);
                    if known == Some(false) || light.is_some_and(BoundaryLightSection::is_dark) {
                        continue;
                    }
                    let sample = |position, index, channel| {
                        light
                            .map_or_else(
                                || prior.boundary_light(bounds.dimension(), position, channel),
                                |light| light.sample(channel, index),
                            )
                            .trusted_parts()
                    };
                    let is_known = |position| known.unwrap_or_else(|| blocks.is_known(position));
                    seed_halo_section(&halo, key, bounds, grid, profile, full, is_known, sample);
                }
            }
        }
    }
}

/// The one-cell layer beyond one face of the bounds, as inclusive world coordinates.
struct Halo {
    /// Index of the face's outward step in [`NEIGHBOURS`].
    direction: usize,
    low: [i32; 3],
    high: [i32; 3],
}

impl Halo {
    /// The sub-chunk coordinates this layer covers along `axis`.
    fn sections(&self, axis: usize) -> RangeInclusive<i32> {
        let side = SUB_CHUNK_SIDE as i32;
        self.low[axis].div_euclid(side)..=self.high[axis].div_euclid(side)
    }

    /// The world coordinates this layer shares with sub-chunk coordinate `section` along `axis`.
    fn clip(&self, axis: usize, section: i32) -> RangeInclusive<i32> {
        let origin = section * SUB_CHUNK_SIDE as i32;
        self.low[axis].max(origin)..=self.high[axis].min(origin + (SUB_CHUNK_SIDE as i32 - 1))
    }
}

/// [`seed_halo`] for the halo cells within sub-chunk `key`. `sample` takes a cell's position, its
/// section index `x << 8 | z << 4 | y`, and a channel, and returns trusted light only.
#[allow(clippy::too_many_arguments)]
fn seed_halo_section(
    halo: &Halo,
    key: SubChunkKey,
    bounds: LightBounds,
    grid: Grid,
    profile: DimensionLightProfile,
    full: &mut FullSolveScratch,
    is_known: impl Fn(BlockPos) -> bool,
    sample: impl Fn(BlockPos, usize, LightChannel) -> Option<(u8, bool)>,
) {
    let min = bounds.min();
    let [step_x, step_y, step_z] = NEIGHBOURS[halo.direction];
    let local = |value: i32| value.rem_euclid(SUB_CHUNK_SIDE as i32) as usize;
    for halo_x in halo.clip(0, key.x) {
        for halo_y in halo.clip(1, key.y) {
            for halo_z in halo.clip(2, key.z) {
                let x = (halo_x - step_x - min.x) as usize;
                let y = (halo_y - step_y - min.y) as usize;
                let z = (halo_z - step_z - min.z) as usize;
                let cell = grid.index(x, y, z);
                let filter = full.filter[cell];
                if filter == BLOCKED {
                    continue;
                }
                let position = BlockPos::new(halo_x, halo_y, halo_z);
                debug_assert!(!bounds.contains(position));
                if !is_known(position) {
                    continue;
                }
                let index = local(halo_x) << 8 | local(halo_z) << 4 | local(halo_y);
                for channel in [LightChannel::Block, LightChannel::Sky] {
                    if channel == LightChannel::Sky && !profile.allows_sky() {
                        continue;
                    }
                    let Some((level, direct)) = sample(position, index, channel) else {
                        continue;
                    };
                    if level == 0 {
                        continue;
                    }
                    let values = match channel {
                        LightChannel::Block => &mut full.block,
                        LightChannel::Sky => &mut full.sky,
                    };
                    let incoming = level.saturating_sub(filter.max(1));
                    values[cell] = values[cell].max(incoming);
                    if channel == LightChannel::Sky
                        && step_y == 1
                        && profile.direct_sky_down()
                        && level == 15
                        && direct
                        && filter == 0
                    {
                        full.direct_above[x * grid.z_len + z] = true;
                    }
                }
            }
        }
    }
}

/// Marks direct sky down each column: an open cell is direct under a direct cell, under trusted
/// direct sky entering the top face, or where its own sky seed is full. Direct cells are at 15.
fn fill_direct_sky(grid: Grid, full: &mut FullSolveScratch) {
    for x in 0..grid.x_len {
        for z in 0..grid.z_len {
            let mut lit_from_above = full.direct_above[x * grid.z_len + z];
            for y in (0..grid.y_len).rev() {
                let cell = grid.index(x, y, z);
                let direct = full.filter[cell] == 0 && (lit_from_above || full.sky[cell] == 15);
                if direct {
                    full.sky[cell] = 15;
                }
                lit_from_above = direct;
            }
        }
    }
}

/// Spreads `values` from every lit cell through open neighbours, each step losing the
/// destination's filter (at least one level), until no cell can rise.
///
/// A lit cell that cannot raise any neighbour when seeding is never queued: values only rise,
/// so it could not raise one later either, and if it rises itself it is queued at that level.
fn spread(
    grid: Grid,
    filter: &[u8],
    values: &mut [u8],
    buckets: &mut [Vec<u32>; LEVELS],
    limits: SolverLimits,
    queued_total: &mut usize,
    stats: &mut LightSolveStats,
) -> Result<(), LightSolveError> {
    let mut pending = 0_usize;
    for bucket in buckets.iter_mut() {
        bucket.clear();
    }
    let steps = grid.steps();
    for x in 0..grid.x_len {
        for y in 0..grid.y_len {
            let row = grid.index(x, y, 0);
            for cell in row..row + grid.z_len {
                let level = values[cell];
                if level > 1
                    && filter[cell] != BLOCKED
                    && steps.iter().any(|&step| {
                        let next = cell.wrapping_add_signed(step);
                        let next_filter = filter[next];
                        next_filter != BLOCKED
                            && level.saturating_sub(next_filter.max(1)) > values[next]
                    })
                {
                    enqueue_counted(queued_total, 1, limits.max_queue_entries)?;
                    buckets[usize::from(level)].push(cell as u32);
                    pending += 1;
                }
            }
        }
    }
    stats.queue_peak = stats.queue_peak.max(pending);
    for level in (2..LEVELS).rev() {
        while let Some(cell) = buckets[level].pop() {
            pending -= 1;
            let cell = cell as usize;
            if usize::from(values[cell]) != level {
                continue;
            }
            stats.increase_dequeued += 1;
            for step in steps {
                let next = cell.wrapping_add_signed(step);
                let next_filter = filter[next];
                if next_filter == BLOCKED {
                    continue;
                }
                let candidate = (level as u8).saturating_sub(next_filter.max(1));
                if candidate > values[next] {
                    values[next] = candidate;
                    if candidate > 1 {
                        enqueue_counted(queued_total, 1, limits.max_queue_entries)?;
                        buckets[usize::from(candidate)].push(next as u32);
                        pending += 1;
                        stats.queue_peak = stats.queue_peak.max(pending);
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::{EmptyLight, LightProperties};

    /// Known sections answered in bulk; `sample` counts per-block property reads.
    struct BulkBlocks {
        reads: Cell<usize>,
        seed: u8,
    }

    fn stone() -> LightBlockSample {
        LightBlockSample::Resident(LightProperties::new(0, 15).unwrap())
    }

    impl LightBlockAccess for BulkBlocks {
        fn sample(&self, _position: BlockPos) -> LightBlockSample {
            self.reads.set(self.reads.get() + 1);
            stone()
        }

        fn sky_seed(&self, _position: BlockPos) -> u8 {
            self.seed
        }

        fn is_known(&self, _position: BlockPos) -> bool {
            true
        }

        fn sample_section(
            &self,
            _key: SubChunkKey,
            out: &mut [LightBlockSample; BLOCKS_PER_SUB_CHUNK],
        ) -> bool {
            out.fill(stone());
            true
        }
    }

    #[test]
    fn uniform_dark_sections_still_validate_clipped_seeds() {
        let at = BlockPos::new(-1, 15, 3);
        let result = solve_light_full_with_scratch(
            &BulkBlocks {
                reads: Cell::new(0),
                seed: 16,
            },
            &EmptyLight,
            LightBounds::new(0, at, at).unwrap(),
            1,
            DimensionLightProfile::Overworld {
                direct_sky_down: true,
            },
            SolverLimits::new(1, 1024),
            &mut LightSolverScratch::default(),
        );
        assert!(matches!(
            result,
            Err(LightSolveError::LightValueOutOfRange { value: 16 })
        ));
    }

    /// Seeding a section's faces asks only whether each neighbour is known, so a source that
    /// knows its sections serves a full solve without one per-block property read.
    #[test]
    fn halo_seeding_reads_no_neighbour_block_properties() {
        let bounds =
            LightBounds::new(0, BlockPos::new(0, 0, 0), BlockPos::new(15, 15, 15)).unwrap();
        let blocks = BulkBlocks {
            reads: Cell::new(0),
            seed: 15,
        };
        let output = solve_light_full_with_scratch(
            &blocks,
            &EmptyLight,
            bounds,
            1,
            DimensionLightProfile::Overworld {
                direct_sky_down: true,
            },
            SolverLimits::new(BLOCKS_PER_SUB_CHUNK, 1_000_000),
            &mut LightSolverScratch::default(),
        )
        .unwrap();
        assert_eq!(blocks.reads.get(), 0);
        assert_eq!(output.sub_chunks().len(), 1);
        assert_eq!(
            output.sub_chunks().values().next().unwrap().as_ref(),
            &crate::SubChunkLight::dark(1)
        );
    }
}
