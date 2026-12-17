//! Mesh-job liquid and occlusion memoization.

use super::*;
use crate::{
    contributors::{PaletteFacts, PaletteScratch},
    scratch::reset_buffer,
};

const HALO_SIDE: usize = SIDE + 2;
pub(super) const HALO_VOLUME: usize = HALO_SIDE * HALO_SIDE * HALO_SIDE;
const NO_SOURCE: u16 = 1 << 15;
const LIQUID_KNOWN: u16 = 1 << 14;
const LIQUID_PRESENT: u16 = 1 << 13;
const OCCLUSION_KNOWN: u16 = 1 << 12;
const OCCLUDES: u16 = 1 << 11;
const FULL_CELL_BARRIER: u16 = 1 << 10;

/// Facts and liquid reference for one halo cell, read together on cache hits.
#[derive(Clone, Copy, Default)]
struct MemoSlot {
    flags: u16,
    /// One plus the index into `SamplerScratch::cells`, or zero for no supported liquid.
    cell_ref: u8,
}

/// Reusable halo memoization and neighbor palette allocations owned by `MeshScratch`.
#[derive(Default)]
pub(super) struct SamplerScratch {
    slots: Vec<MemoSlot>,
    cells: Vec<LiquidCell>,
    neighbor_palettes: Vec<PaletteScratch>,
}

impl SamplerScratch {
    /// Counts temporary sampler heap capacities across halo slots, liquid cells, and pooled palettes.
    pub(super) fn retained_bytes(&self) -> usize {
        self.slots.capacity() * size_of::<MemoSlot>()
            + self.cells.capacity() * size_of::<LiquidCell>()
            + self.neighbor_palettes.capacity() * size_of::<PaletteScratch>()
            + self
                .neighbor_palettes
                .iter()
                .map(PaletteScratch::retained_bytes)
                .sum::<usize>()
    }

    /// Clears memoization buffers and resets pooled neighbor palette capacities.
    pub(super) fn reset(&mut self) {
        reset_buffer(&mut self.slots, HALO_VOLUME);
        reset_buffer(&mut self.cells, usize::from(u8::MAX));
        for palette in &mut self.neighbor_palettes {
            palette.reset();
        }
        self.neighbor_palettes
            .retain(|palette| palette.retained_bytes() > 0);
    }
}

/// Owns one mesh job's lazily filled liquid and occlusion facts.
pub(super) struct Sampler<'chunk, 'assets, 'facts, 'scratch> {
    classifier: BlockClassifier,
    assets: &'assets RuntimeAssets,
    mode: NetworkIdMode,
    center_facts: Option<&'facts PaletteFacts<'chunk>>,
    pub(super) resolvers: [Option<PaletteFacts<'chunk>>; 27],
    scratch: &'scratch mut SamplerScratch,
}

impl<'chunk, 'assets, 'facts, 'scratch> Sampler<'chunk, 'assets, 'facts, 'scratch> {
    /// Prepares empty halo slots and lazy neighbor slots backed by reusable scratch buffers.
    pub(super) fn new(
        classifier: BlockClassifier,
        assets: &'assets RuntimeAssets,
        mode: NetworkIdMode,
        center_facts: Option<&'facts PaletteFacts<'chunk>>,
        scratch: &'scratch mut SamplerScratch,
    ) -> Self {
        scratch.slots.clear();
        scratch.slots.resize(HALO_VOLUME, MemoSlot::default());
        scratch.cells.clear();
        Self {
            classifier,
            assets,
            mode,
            center_facts,
            resolvers: [const { None }; 27],
            scratch,
        }
    }

    /// Resolves a coordinate from the captured neighbourhood, lazily initializing each neighbor
    /// sub-chunk's palette facts only when queried.
    fn contributors(
        &mut self,
        neighbourhood: &MeshNeighbourhood<'chunk>,
        coordinate: [i32; 3],
    ) -> Option<ResolvedContributors> {
        let (chunk, local) = neighbourhood.liquid_block_source(coordinate)?;
        let offset = coordinate
            .map(|value| i8::try_from(value.div_euclid(16)).ok())
            .map(Option::unwrap);
        if offset == [0, 0, 0]
            && let Some(center) = self.center_facts
        {
            return Some(center.contributors_at(
                usize::from(local[0]),
                usize::from(local[1]),
                usize::from(local[2]),
            ));
        }
        let facts = match &mut self.resolvers[offset_index(offset)] {
            Some(facts) => facts,
            slot @ None => {
                let palette_scratch = self.scratch.neighbor_palettes.pop().unwrap_or_default();
                slot.insert(PaletteFacts::with_scratch(
                    self.classifier,
                    self.assets,
                    self.mode,
                    chunk,
                    palette_scratch,
                ))
            }
        };
        Some(facts.contributors_at(
            usize::from(local[0]),
            usize::from(local[1]),
            usize::from(local[2]),
        ))
    }

    /// Fills the requested part once; a full liquid table falls back to direct resolution.
    fn slot(
        &mut self,
        neighbourhood: &MeshNeighbourhood<'chunk>,
        index: usize,
        coordinate: [i32; 3],
        want: u16,
    ) -> Option<MemoSlot> {
        let mut slot = self.scratch.slots[index];
        let flags = slot.flags;
        if flags & (want | NO_SOURCE) != 0 {
            return Some(slot);
        }
        let Some(contributors) = self.contributors(neighbourhood, coordinate) else {
            slot.flags = NO_SOURCE;
            self.scratch.slots[index] = slot;
            return Some(slot);
        };
        let mut updated = flags | want;
        if want == LIQUID_KNOWN {
            let part = LiquidPart::resolve(self.assets, contributors);
            if let Some(cell) = part.cell {
                let cells = &mut self.scratch.cells;
                let position = match cells.iter().position(|known| *known == cell) {
                    Some(position) => position,
                    None if cells.len() < usize::from(u8::MAX) => {
                        cells.push(cell);
                        cells.len() - 1
                    }
                    None => return None,
                };
                slot.cell_ref = position as u8 + 1;
            }
            if part.present {
                updated |= LIQUID_PRESENT;
            }
        } else {
            let part = OcclusionPart::resolve(self.assets, contributors);
            updated |= u16::from(part.opaque_faces);
            if part.occludes {
                updated |= OCCLUDES;
            }
            if part.full_cell_barrier {
                updated |= FULL_CELL_BARRIER;
            }
        }
        slot.flags = updated;
        self.scratch.slots[index] = slot;
        Some(slot)
    }

    /// Whether the primary block at `coordinate` is one of the sorted `water_filled` values.
    pub(super) fn water_filled(
        &mut self,
        neighbourhood: &MeshNeighbourhood<'chunk>,
        coordinate: [i32; 3],
        water_filled: &[u32],
    ) -> bool {
        !water_filled.is_empty()
            && self
                .contributors(neighbourhood, coordinate)
                .and_then(ResolvedContributors::primary_network_value)
                .is_some_and(|value| water_filled.binary_search(&value).is_ok())
    }
}

impl Drop for Sampler<'_, '_, '_, '_> {
    fn drop(&mut self) {
        for resolver in &mut self.resolvers {
            if let Some(mut facts) = resolver.take() {
                facts.scratch.reset();
                if facts.scratch.retained_bytes() > 0 {
                    self.scratch.neighbor_palettes.push(facts.scratch);
                }
            }
        }
    }
}

impl<'chunk> LiquidSampler<'chunk> for Sampler<'chunk, '_, '_, '_> {
    fn liquid_part(
        &mut self,
        neighbourhood: &MeshNeighbourhood<'chunk>,
        coordinate: [i32; 3],
    ) -> Option<LiquidPart> {
        let slot = halo_index(coordinate)
            .and_then(|index| self.slot(neighbourhood, index, coordinate, LIQUID_KNOWN));
        let Some(slot) = slot else {
            return self
                .contributors(neighbourhood, coordinate)
                .map(|contributors| LiquidPart::resolve(self.assets, contributors));
        };
        let flags = slot.flags;
        (flags & NO_SOURCE == 0).then(|| LiquidPart {
            present: flags & LIQUID_PRESENT != 0,
            cell: usize::from(slot.cell_ref)
                .checked_sub(1)
                .map(|position| self.scratch.cells[position]),
        })
    }

    fn occlusion_part(
        &mut self,
        neighbourhood: &MeshNeighbourhood<'chunk>,
        coordinate: [i32; 3],
    ) -> Option<OcclusionPart> {
        let Some(index) = halo_index(coordinate) else {
            return self
                .contributors(neighbourhood, coordinate)
                .map(|contributors| OcclusionPart::resolve(self.assets, contributors));
        };
        let flags = self
            .slot(neighbourhood, index, coordinate, OCCLUSION_KNOWN)?
            .flags;
        (flags & NO_SOURCE == 0).then_some(OcclusionPart {
            occludes: flags & OCCLUDES != 0,
            full_cell_barrier: flags & FULL_CELL_BARRIER != 0,
            opaque_faces: flags as u8,
        })
    }
}

/// Maps the one-cell meshing halo to a slot; wider snapshot samples use the direct path.
fn halo_index(coordinate: [i32; 3]) -> Option<usize> {
    let [x, y, z] = coordinate.map(|value| {
        usize::try_from(value.wrapping_add(1))
            .ok()
            .filter(|&value| value < HALO_SIDE)
    });
    Some((x? * HALO_SIDE + y?) * HALO_SIDE + z?)
}

/// Selects the resolver for one of the captured 27 sub-chunk offsets.
pub(super) const fn offset_index([x, y, z]: [i8; 3]) -> usize {
    ((x + 1) as usize) * 9 + ((y + 1) as usize) * 3 + (z + 1) as usize
}

#[test]
fn mesh_scratch_counts_neighbor_palette_capacity_after_reset() {
    let mut scratch = crate::MeshScratch::default();
    let pool = &mut scratch.liquids.sampler.neighbor_palettes;
    pool.push(PaletteScratch::default());
    let bytes = pool.capacity() * size_of::<PaletteScratch>();
    scratch.reset();
    assert!(scratch.liquids.sampler.neighbor_palettes.is_empty());
    assert_eq!(scratch.retained_bytes(), bytes);
}
