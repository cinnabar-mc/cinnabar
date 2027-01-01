//! One reference per visible sheet in the unused tail of the committed water slot.
//! Staging and mixed terrain use the other slot.
use super::{DrawFunctionId, SortedRenderPhase, TransparentSortingInfo3d};
use crate::chunk::*;
use bevy::platform::collections::HashMap as FastHashMap;

pub(super) const SIDE: usize = 8;
pub(super) const CELLS: usize = SIDE * SIDE;
const _: () = assert!(CELLS == u64::BITS as usize);

/// One bit per section, with no horizontal wrap at the tile edges.
fn connected(cells: u64) -> u64 {
    const LEFT: u64 = u64::MAX / ((1 << SIDE) - 1);
    const RIGHT: u64 = LEFT << (SIDE - 1);
    let mut group = 1_u64 << cells.trailing_zeros();
    loop {
        let neighbours =
            ((group & !RIGHT) << 1) | ((group & !LEFT) >> 1) | (group << SIDE) | (group >> SIDE);
        let next = group | (neighbours & cells);
        if next == group {
            return group;
        }
        group = next;
    }
}

/// Visits occupied cells in spatial order, independent of camera direction.
fn members(mut mask: u64) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if mask == 0 {
            return None;
        }
        let index = mask.trailing_zeros();
        mask &= mask - 1;
        Some(index as usize)
    })
}

#[derive(Debug, Default, Clone, Copy)]
struct Sheet {
    item: usize,
    reference: PackedTransparentDrawRef,
}

/// A tile keeps its range across edits, including when a neighbour enters or leaves view.
#[derive(Debug)]
struct Tile {
    sheets: [Sheet; CELLS],
    run: usize,
    pending: u64,
    groups: [u64; CELLS / 2],
    count: usize,
    uploaded: [PackedTransparentDrawRef; CELLS],
    valid: usize,
}

impl Tile {
    /// Starts with no resident references, including when a slot is recycled.
    fn empty() -> Self {
        Self {
            sheets: [default(); CELLS],
            run: 0,
            pending: 0,
            groups: [0; CELLS / 2],
            count: 0,
            uploaded: [default(); CELLS],
            valid: 0,
        }
    }

    /// Only edge-connected sheets within one uninterrupted coplanar run can share a draw.
    fn finish_run(&mut self) {
        while self.pending != 0 {
            let group = connected(self.pending);
            self.pending &= !group;
            if group.count_ones() > 1 {
                self.groups[self.count] = group;
                self.count += 1;
            }
        }
    }

    /// Publishes ranges only after their addresses are resident. Singletons keep drawing directly.
    fn submit(
        &mut self,
        base: usize,
        phase: &mut SortedRenderPhase<Transparent3d>,
        budget: &mut TransparentUploadBudget,
        upload: &mut impl FnMut(usize, &[PackedTransparentDrawRef]) -> bool,
    ) -> usize {
        self.finish_run();
        let groups = &self.groups[..std::mem::take(&mut self.count)];
        let mut len = 0;
        let mut dirty = self.uploaded.len()..0;
        for &group in groups {
            for cell in members(group) {
                let reference = self.sheets[cell].reference;
                if len >= self.valid || self.uploaded[len] != reference {
                    self.uploaded[len] = reference;
                    dirty.start = dirty.start.min(len);
                    dirty.end = len + 1;
                }
                len += 1;
            }
        }
        if !dirty.is_empty()
            && (!budget.consume(dirty.len()) || !upload(base + dirty.start, &self.uploaded[dirty]))
        {
            self.valid = 0;
            return 0;
        }
        self.valid = len;
        let mut start = base as u32;
        for &group in groups {
            let end = start + group.count_ones();
            let mut cells = members(group);
            let first = self.sheets[cells.next().unwrap()].item;
            phase.items[first].extra_index = PhaseItemExtraIndex::IndirectParametersIndex {
                range: start..end,
                batch_set_index: None,
            };
            for cell in cells {
                phase.items[self.sheets[cell].item].batch_range = 0..0;
            }
            start = end;
        }
        len - groups.len()
    }
}

/// Slot numbers count backwards from the end, so a growing sorted prefix can evict just its overlap.
#[derive(Debug, Default)]
pub(in crate::chunk) struct SheetBatches {
    buffer: Option<BufferId>,
    stride: usize,
    slots: FastHashMap<SubChunkKey, usize>,
    tiles: Vec<Tile>,
    free: Vec<usize>,
}

impl SheetBatches {
    /// Reuse the tile storage after a slot swap, but republish its addresses before drawing.
    pub(in crate::chunk) fn invalidate(&mut self) {
        self.buffer = None;
    }

    /// The sorted prefix has first claim on this slot, even on frames that skip batching.
    pub(in crate::chunk) fn reserve_sorted(&mut self, refs: usize) {
        let capacity = self.stride.saturating_sub(refs) / CELLS;
        if capacity < self.tiles.len() {
            self.slots.retain(|_, slot| *slot < capacity);
            self.free.retain(|&slot| slot < capacity);
            self.tiles.truncate(capacity);
        }
    }

    /// A page belongs to at most one visible tile and cannot reach the sorted prefix.
    fn tile(&mut self, key: SubChunkKey, capacity: usize) -> Option<&mut Tile> {
        let slot = if let Some(&slot) = self.slots.get(&key) {
            slot
        } else {
            let slot = if let Some(slot) = self.free.pop() {
                slot
            } else if self.tiles.len() < capacity {
                self.tiles.push(Tile::empty());
                self.tiles.len() - 1
            } else {
                return None;
            };
            self.slots.insert(key, slot);
            slot
        };
        Some(&mut self.tiles[slot])
    }

    /// Collects exactly the sheets the sorted phase would draw, once per visible section key.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::chunk) fn batch<'a>(
        &mut self,
        phase: &mut SortedRenderPhase<Transparent3d>,
        draw: DrawFunctionId,
        allocation: impl Fn(Entity) -> Option<&'a GpuChunkAllocation>,
        buffer: BufferId,
        stride: usize,
        sorted: usize,
        budget: &mut TransparentUploadBudget,
        mut upload: impl FnMut(usize, &[PackedTransparentDrawRef]) -> bool,
    ) {
        if self.buffer != Some(buffer) || self.stride != stride {
            self.buffer = Some(buffer);
            self.stride = stride;
            for tile in &mut self.tiles {
                tile.valid = 0;
            }
        }
        self.reserve_sorted(sorted);
        let capacity = (stride.saturating_sub(sorted) / CELLS)
            .min(DEFAULT_TRANSPARENT_UPLOAD_REFS_PER_FRAME / CELLS);
        let mut previous = None;
        let mut run = 0;
        for (index, item) in phase.items.values().enumerate() {
            let Some((key, plane, reference)) = sheet(item, draw, &allocation) else {
                previous = None;
                continue;
            };
            let layer = (item.pipeline, key.dimension, key.y, plane);
            if previous != Some(layer) {
                previous = Some(layer);
                run = index;
            }
            let side = SIDE as i32;
            let tile_key = SubChunkKey {
                x: key.x.div_euclid(side),
                z: key.z.div_euclid(side),
                ..key
            };
            let Some(tile) = self.tile(tile_key, capacity) else {
                continue;
            };
            if tile.run != run {
                tile.finish_run();
                tile.run = run;
            }
            let cell = (key.z.rem_euclid(side) * side + key.x.rem_euclid(side)) as usize;
            tile.pending |= 1 << cell;
            tile.sheets[cell] = Sheet {
                item: index,
                reference,
            };
        }
        let mut saved = 0;
        self.slots.retain(|_, &mut slot| {
            let tile = &mut self.tiles[slot];
            if tile.pending == 0 {
                tile.valid = 0;
                self.free.push(slot);
                return false;
            }
            let base = stride - (slot + 1) * CELLS;
            saved += tile.submit(base, phase, budget, &mut upload);
            true
        });
        if saved > 0 {
            phase
                .items
                .retain(|_, item| item.draw_function != draw || !item.batch_range.is_empty());
        }
    }
}

/// The first record supplies the original origin, lighting and biome table for this sheet.
fn sheet<'a>(
    item: &Transparent3d,
    draw: DrawFunctionId,
    allocation: &impl Fn(Entity) -> Option<&'a GpuChunkAllocation>,
) -> Option<(SubChunkKey, WaterSheetPlane, PackedTransparentDrawRef)> {
    if item.draw_function != draw
        || !item.indexed
        || item.batch_range != (0..1)
        || !matches!(item.extra_index, PhaseItemExtraIndex::None)
        || !matches!(item.sorting_info, TransparentSortingInfo3d::AlwaysOnTop)
    {
        return None;
    }
    let gpu = allocation(item.entity.0)?;
    let plane = gpu.water_sheet?;
    let record = crate::chunk::gpu::types::transparent_liquid_records(gpu)?.start;
    let reference = PackedTransparentDrawRef::new(record, gpu.metadata_index);
    Some((gpu.key, plane, reference))
}
