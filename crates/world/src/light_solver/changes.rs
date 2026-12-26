//! Relighting a few changed cells of an already solved region. The prior field is the solved
//! light of the same blocks except at the changed cells, around the same boundary light, so
//! every other cell keeps the support and the level it had. Work follows the light that moves:
//! a cell is read when the solve first reaches it, and only cells whose light differs are
//! reported. Applied to the prior field they give what a whole solve gives.

use crate::{BLOCKS_PER_SUB_CHUNK, LightChannel, SubChunkKey};

use super::{
    scratch::LightSolverScratch,
    types::{
        BlockPos, DimensionLightProfile, LightBlockAccess, LightBlockSample, LightBounds,
        LightReadAccess, LightSolveError, NEIGHBOURS, SolverLimits, enqueue_counted,
        light_axis_len, light_channel_index, light_dense_index, split_position,
    },
};

const DOWN: [i32; 3] = [0, -1, 0];
const UP: [i32; 3] = [0, 1, 0];

/// One cell's light after a relight that changed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightCellChange {
    pub position: BlockPos,
    pub block: u8,
    pub sky: u8,
    pub direct_sky: bool,
}

/// One cell the solve has reached; block then sky in each pair.
#[derive(Clone, Copy)]
struct Cell {
    index: u32,
    position: BlockPos,
    /// `None` for an unknown block, which holds no light.
    filter: Option<u8>,
    /// Level the cell gives itself.
    base: [u8; 2],
    prior: [u8; 2],
    level: [u8; 2],
}

/// Worker-local buffers for [`solve_light_changes_with_scratch`].
#[derive(Default)]
pub(super) struct ChangesScratch {
    /// Per dense index, where in `cells` that cell is if this solve has reached it. A slot is
    /// only believed when its cell names the same index, so nothing is cleared between solves.
    slots: Vec<u32>,
    sections: [SectionSamples; 8],
    cells: Vec<Cell>,
    /// Darkened slots whose neighbours are still to be visited, with the level each lost.
    darken: Vec<(usize, u8)>,
    /// Slots whose level is rebuilt from what surrounds them.
    relit: Vec<usize>,
    /// Slots still to spread their light, by level.
    buckets: [Vec<usize>; 16],
}

/// Solves `bounds` again after its blocks changed at the `changed` cells only, from a `prior` that
/// is the solved light before them, with the same light around the bounds. Returns every cell
/// whose light is no longer the prior one, in the order the solve reached them.
pub fn solve_light_changes_with_scratch<A: LightBlockAccess, P: LightReadAccess>(
    blocks: &A,
    prior: &P,
    bounds: LightBounds,
    profile: DimensionLightProfile,
    limits: SolverLimits,
    scratch: &mut LightSolverScratch,
    changed: &[BlockPos],
) -> Result<Vec<LightCellChange>, LightSolveError> {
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
    let ChangesScratch {
        slots,
        sections,
        cells,
        darken,
        relit,
        buckets,
    } = &mut scratch.changes;
    if slots.len() < volume {
        slots.resize(volume, 0);
    }
    cells.clear();
    for section in sections.iter_mut() {
        section.key = None;
    }
    let mut relight = Relight {
        blocks,
        prior,
        bounds,
        y_len: light_axis_len(bounds.min.y, bounds.max.y),
        z_len: light_axis_len(bounds.min.z, bounds.max.z),
        profile,
        limits,
        queued: 0,
        sections,
        slots,
        cells,
        darken,
        relit,
        buckets,
    };
    for channel in [LightChannel::Block, LightChannel::Sky] {
        if channel == LightChannel::Block || profile.allows_sky() {
            relight.solve(channel, changed)?;
        }
    }
    Ok(cells
        .iter()
        .filter(|cell| cell.level != cell.prior)
        .map(|cell| LightCellChange {
            position: cell.position,
            block: cell.level[0],
            sky: cell.level[1],
            // Every other step costs a level, so only direct sky holds the full one.
            direct_sky: profile.direct_sky_down() && cell.level[1] == 15,
        })
        .collect())
}

/// Adjacent sections occupy distinct slots, even across the origin.
#[derive(Default)]
struct SectionSamples {
    key: Option<SubChunkKey>,
    hits: usize,
    bulk: bool,
    values: Vec<LightBlockSample>,
}

impl SectionSamples {
    /// Delay a whole section read until a wave touches enough cells to amortize it.
    fn sample(
        slots: &mut [Self; 8],
        blocks: &impl LightBlockAccess,
        dimension: i32,
        position: BlockPos,
    ) -> LightBlockSample {
        const PROMOTE: usize = 64;
        let (key, [x, y, z]) = split_position(dimension, position);
        let index = ((key.x & 1) << 2 | (key.y & 1) << 1 | (key.z & 1)) as usize;
        let slot = &mut slots[index];
        if slot.key != Some(key) {
            slot.key = Some(key);
            slot.hits = 0;
            slot.bulk = false;
        }
        slot.hits += 1;
        if slot.hits == PROMOTE {
            slot.values
                .resize(BLOCKS_PER_SUB_CHUNK, LightBlockSample::Unknown);
            slot.bulk = blocks.sample_section(
                key,
                slot.values
                    .as_mut_slice()
                    .try_into()
                    .expect("section length"),
            );
        }
        if slot.bulk {
            slot.values[usize::from(x) << 8 | usize::from(z) << 4 | usize::from(y)]
        } else {
            blocks.sample(position)
        }
    }
}

/// One relight's inputs and worker buffers.
struct Relight<'a, A, P> {
    blocks: &'a A,
    prior: &'a P,
    bounds: LightBounds,
    y_len: usize,
    z_len: usize,
    profile: DimensionLightProfile,
    limits: SolverLimits,
    queued: usize,
    slots: &'a mut [u32],
    sections: &'a mut [SectionSamples; 8],
    cells: &'a mut Vec<Cell>,
    darken: &'a mut Vec<(usize, u8)>,
    relit: &'a mut Vec<usize>,
    buckets: &'a mut [Vec<usize>; 16],
}

impl<A: LightBlockAccess, P: LightReadAccess> Relight<'_, A, P> {
    /// Settles one channel: removes the light that lost its support, then lets what remains
    /// around it, and any new source, spread back.
    fn solve(
        &mut self,
        channel: LightChannel,
        changed: &[BlockPos],
    ) -> Result<(), LightSolveError> {
        self.darken.clear();
        self.relit.clear();
        for bucket in self.buckets.iter_mut() {
            bucket.clear();
        }
        let lane = light_channel_index(channel);
        // Away from the changed cells and their neighbours every cell keeps its support, so only
        // those can start darkening.
        for &position in changed {
            for offset in std::iter::once([0; 3]).chain(NEIGHBOURS) {
                let Some(slot) = self.step(position, offset)? else {
                    continue;
                };
                if offset == [0; 3] {
                    self.relit.push(slot);
                }
                if !self.keeps_support(channel, slot)? {
                    self.darken(lane, slot)?;
                }
            }
        }
        while let Some((slot, lost)) = self.darken.pop() {
            let position = self.cells[slot].position;
            for offset in NEIGHBOURS {
                let Some(next) = self.step(position, offset)? else {
                    continue;
                };
                let cell = &self.cells[next];
                let level = cell.level[lane];
                let fed =
                    level < lost || (level == 15 && self.carries_direct(channel, offset, lost));
                if fed && level > cell.base[lane] {
                    self.darken(lane, next)?;
                }
            }
        }
        for relit in 0..self.relit.len() {
            let slot = self.relit[relit];
            let level = self.cells[slot].level[lane].max(self.incoming(channel, slot)?);
            self.raise(lane, slot, level)?;
        }
        for level in (2..=15).rev() {
            while let Some(slot) = self.buckets[usize::from(level)].pop() {
                let Cell {
                    position,
                    level: levels,
                    ..
                } = self.cells[slot];
                if levels[lane] != level {
                    continue;
                }
                for offset in NEIGHBOURS {
                    let Some(next) = self.step(position, offset)? else {
                        continue;
                    };
                    let cell = &self.cells[next];
                    let Some(filter) = cell.filter else {
                        continue;
                    };
                    let direct = self.carries_direct(channel, offset, level);
                    let arriving = arriving_level(level, direct, filter);
                    if arriving > cell.level[lane] {
                        self.raise(lane, next, arriving)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// The slot of the cell one `offset` from `position`, read on first use; `None` outside the
    /// bounds.
    #[inline]
    fn step(
        &mut self,
        position: BlockPos,
        offset: [i32; 3],
    ) -> Result<Option<usize>, LightSolveError> {
        let Some(position) = position.checked_offset(offset) else {
            return Ok(None);
        };
        let Some(index) = light_dense_index(self.bounds, self.y_len, self.z_len, position) else {
            return Ok(None);
        };
        let slot = self.slots[index] as usize;
        if self
            .cells
            .get(slot)
            .is_some_and(|cell| cell.index as usize == index)
        {
            return Ok(Some(slot));
        }
        self.read(index, position).map(Some)
    }

    /// Reads a cell the solve reaches for the first time.
    fn read(&mut self, index: usize, position: BlockPos) -> Result<usize, LightSolveError> {
        let nibble = |value: u8| {
            if value > 15 {
                Err(LightSolveError::LightValueOutOfRange { value })
            } else {
                Ok(value)
            }
        };
        let sample =
            SectionSamples::sample(self.sections, self.blocks, self.bounds.dimension, position);
        let filter = sample.filter();
        let sky_base = match filter {
            Some(filter) if self.profile.allows_sky() => {
                nibble(self.blocks.sky_seed(position))?.saturating_sub(filter)
            }
            _ => 0,
        };
        let light = |channel| {
            nibble(
                self.prior
                    .read_light(self.bounds.dimension, position, channel),
            )
        };
        let prior = [light(LightChannel::Block)?, light(LightChannel::Sky)?];
        let slot = self.cells.len();
        self.slots[index] = slot as u32;
        self.cells.push(Cell {
            index: index as u32,
            position,
            filter,
            base: [sample.emission(), sky_base],
            prior,
            level: prior,
        });
        Ok(slot)
    }

    /// Whether the cell's level is still reached from itself or the prior light around it.
    fn keeps_support(
        &mut self,
        channel: LightChannel,
        slot: usize,
    ) -> Result<bool, LightSolveError> {
        let lane = light_channel_index(channel);
        let cell = self.cells[slot];
        let level = cell.level[lane];
        if level <= cell.base[lane] {
            return Ok(true);
        }
        let Some(filter) = cell.filter else {
            return Ok(false);
        };
        for direction in [3, 0, 1, 2, 4, 5] {
            let offset = NEIGHBOURS[direction];
            let arriving = if let Some(next) = self.step(cell.position, offset)? {
                let Cell {
                    filter: Some(_),
                    prior,
                    ..
                } = self.cells[next]
                else {
                    continue;
                };
                let direct = self.carries_direct(channel, offset.map(|axis| -axis), prior[lane]);
                arriving_level(prior[lane], direct, filter)
            } else {
                self.boundary_level(channel, cell.position, offset, filter)
            };
            if arriving >= level {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The strongest light the cell gets from itself, its neighbours and the trusted halo.
    fn incoming(&mut self, channel: LightChannel, slot: usize) -> Result<u8, LightSolveError> {
        let lane = light_channel_index(channel);
        let cell = self.cells[slot];
        let Some(filter) = cell.filter else {
            return Ok(0);
        };
        let mut strongest = cell.base[lane];
        for offset in NEIGHBOURS {
            let arriving = if let Some(next) = self.step(cell.position, offset)? {
                let level = self.cells[next].level[lane];
                let direct = self.carries_direct(channel, offset.map(|axis| -axis), level);
                arriving_level(level, direct, filter)
            } else {
                self.boundary_level(channel, cell.position, offset, filter)
            };
            strongest = strongest.max(arriving);
        }
        Ok(strongest)
    }

    /// The light a cell behind `filter` gets from the known, trusted halo cell at `offset`.
    fn boundary_level(
        &self,
        channel: LightChannel,
        position: BlockPos,
        offset: [i32; 3],
        filter: u8,
    ) -> u8 {
        let Some(outside) = position
            .checked_offset(offset)
            .filter(|&outside| self.blocks.is_known(outside))
        else {
            return 0;
        };
        self.prior
            .boundary_light(self.bounds.dimension, outside, channel)
            .trusted_parts()
            .map_or(0, |(level, direct_sky)| {
                let direct =
                    direct_sky && offset == UP && self.carries_direct(channel, DOWN, level);
                arriving_level(level, direct, filter)
            })
    }

    /// Whether light at `level` stepping by `offset` is direct sky, which open cells keep whole.
    fn carries_direct(&self, channel: LightChannel, offset: [i32; 3], level: u8) -> bool {
        channel == LightChannel::Sky
            && level == 15
            && offset == DOWN
            && self.profile.direct_sky_down()
    }

    /// Takes the cell's light away, to be rebuilt once everything it fed is dark too.
    fn darken(&mut self, lane: usize, slot: usize) -> Result<(), LightSolveError> {
        enqueue_counted(&mut self.queued, 1, self.limits.max_queue_entries)?;
        let lost = std::mem::take(&mut self.cells[slot].level[lane]);
        self.darken.push((slot, lost));
        self.relit.push(slot);
        Ok(())
    }

    /// Lights the cell to `level` and queues it to spread; the last level reaches no further.
    fn raise(&mut self, lane: usize, slot: usize, level: u8) -> Result<(), LightSolveError> {
        self.cells[slot].level[lane] = level;
        if level > 1 {
            enqueue_counted(&mut self.queued, 1, self.limits.max_queue_entries)?;
            self.buckets[usize::from(level)].push(slot);
        }
        Ok(())
    }
}

/// What is left of `level` once it has entered a cell with `filter`.
fn arriving_level(level: u8, direct: bool, filter: u8) -> u8 {
    if direct && filter == 0 {
        level
    } else {
        level.saturating_sub(filter.max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn adjacent_sections_share_no_samples_and_collisions_refill() {
        struct Source(Cell<usize>);
        impl LightBlockAccess for Source {
            fn sample(&self, position: BlockPos) -> LightBlockSample {
                if position.x < 0 {
                    LightBlockSample::KnownAir
                } else {
                    LightBlockSample::Unknown
                }
            }
            fn sample_section(
                &self,
                key: SubChunkKey,
                out: &mut [LightBlockSample; BLOCKS_PER_SUB_CHUNK],
            ) -> bool {
                self.0.set(self.0.get() + 1);
                out.fill(self.sample(BlockPos::new(key.x * 16, 0, 0)));
                true
            }
        }
        let blocks = Source(Cell::new(0));
        let mut slots = Default::default();
        for x in [-1, 0, -1, 16, -1] {
            for index in 0..128 {
                let position = BlockPos::new(x, index % 16, index / 16);
                assert_eq!(
                    SectionSamples::sample(&mut slots, &blocks, 0, position),
                    blocks.sample(position)
                );
            }
        }
        assert_eq!(blocks.0.get(), 4);
    }
}
