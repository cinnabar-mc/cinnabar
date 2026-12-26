//! Camera collision scans borrow palette layers and keep lenient skip counts.

use super::{
    Aabb, BlockPhysics, CameraSegmentEntry, EXACT_COORDINATE, LenientSkipCounts, PaletteWorld,
    SubChunkKey, Vec3, WorldQueryError,
    bamboo::{Halo, union_halo},
    raycast::{TraversalState, checked_offset, strictly_precedes},
    section::{BlockLayers, section_ids, section_slot},
    validate_collision_query,
};

#[derive(Clone, Copy)]
enum CameraBlock<'a> {
    Unloaded,
    Single(Option<&'a BlockPhysics>),
    Layers(BlockLayers<'a>),
}

#[derive(Clone, Copy)]
struct CameraSection<'a> {
    key: SubChunkKey,
    loaded: bool,
    halo: Option<Halo>,
    chunk: Option<&'a world::SubChunk>,
}

#[derive(Default)]
struct Sections<'a> {
    slots: [Option<CameraSection<'a>>; 8],
}

impl<'a> Sections<'a> {
    /// Borrows the palette once per section, including absent and unloaded sections.
    fn section(&mut self, world: &PaletteWorld<'a>, key: SubChunkKey) -> &mut CameraSection<'a> {
        let slot = &mut self.slots[section_slot(key)];
        if slot.is_none_or(|entry| entry.key != key) {
            let loaded =
                world.record_cell_read(key).is_ok() && world.store.is_sub_chunk_loaded(key);
            return slot.insert(CameraSection {
                key,
                loaded,
                chunk: if loaded {
                    world.store.sub_chunk_ref(key)
                } else {
                    None
                },
                halo: None,
            });
        }
        slot.as_mut().expect("matching section")
    }

    /// Adjacent palettes can shift colliders across seams. Unreadable layers need the full skip tally.
    fn halo(
        &mut self,
        world: &PaletteWorld<'a>,
        cell: [i32; 3],
        full: Halo,
    ) -> Result<Halo, WorldQueryError> {
        let min = checked_offset(cell, full.map(|(lo, _)| lo))?.map(|v| v >> 4);
        let max = checked_offset(cell, full.map(|(_, hi)| hi))?.map(|v| v >> 4);
        let mut halo = world.registry.collision_halo;
        for x in min[0]..=max[0] {
            for y in min[1]..=max[1] {
                for z in min[2]..=max[2] {
                    let section = self.section(world, SubChunkKey::new(world.dimension, x, y, z));
                    if !section.loaded {
                        return Ok(full);
                    }
                    let local = *section.halo.get_or_insert_with(|| {
                        let mut local = world.registry.collision_halo;
                        for id in section_ids(section.chunk, world.registry.air_runtime_id) {
                            let Some(physics) = world.registry.physics(id) else {
                                return full;
                            };
                            physics.include_offset_halo(&mut local);
                        }
                        local
                    });
                    if min == max || local == full {
                        return Ok(local);
                    }
                    halo = union_halo(halo, local);
                }
            }
        }
        Ok(halo)
    }

    /// Single-layer cells can retain the resolved physics directly.
    fn block(&mut self, world: &PaletteWorld<'a>, block: [i32; 3]) -> CameraBlock<'a> {
        let [x, y, z] = block.map(|v| v >> 4);
        let section = self.section(world, SubChunkKey::new(world.dimension, x, y, z));
        if !section.loaded {
            return CameraBlock::Unloaded;
        }
        let layers = BlockLayers::new(section.chunk, block, world.registry.air_runtime_id);
        if layers.len() == 1 {
            CameraBlock::Single(layers.get(0).and_then(|id| world.registry.physics(id)))
        } else {
            CameraBlock::Layers(layers)
        }
    }
}

#[derive(Clone, Copy)]
struct CachedBlock<'a> {
    position: [i32; 3],
    block: CameraBlock<'a>,
    ray: usize,
    skipped: LenientSkipCounts,
}

const BOOM_CELLS: usize = 128;

/// A short boom usually fits entirely on the stack. Eviction only costs another lookup.
struct Boom<'a> {
    sections: Sections<'a>,
    cells: [Option<CachedBlock<'a>>; BOOM_CELLS],
}

impl<'a> Boom<'a> {
    /// Shared terrain stays immutable, but intersections and door skips belong to one ray.
    fn visit(
        &mut self,
        world: &PaletteWorld<'a>,
        position: [i32; 3],
        ray: usize,
        origin: Vec3,
        delta: Vec3,
        best: &mut Option<f64>,
    ) -> Result<LenientSkipCounts, WorldQueryError> {
        let [x, y, z] = position.map(|v| v as usize);
        let index = (x ^ y.wrapping_mul(17) ^ z.wrapping_mul(37)) % self.cells.len();
        let slot = &mut self.cells[index];
        let block = match *slot {
            Some(cached) if cached.position == position => {
                if cached.ray == ray {
                    return Ok(cached.skipped);
                }
                cached.block
            }
            _ => {
                #[cfg(test)]
                CELL_READS.update(|count| count + 1);
                self.sections.block(world, position)
            }
        };
        let mut skipped = LenientSkipCounts::default();
        world.visit_camera_block(
            position,
            block,
            &mut skipped,
            &|shape| shape.segment_entry(origin, delta),
            &mut |hit| {
                *best = Some(best.map_or(hit, |previous| previous.min(hit)));
            },
        )?;
        *slot = Some(CachedBlock {
            position,
            block,
            ray,
            skipped,
        });
        Ok(skipped)
    }
}

impl<'a> PaletteWorld<'a> {
    /// Emits known solids in cell order without constructing identities or shape vectors.
    pub(super) fn visit_camera_colliders(
        &self,
        query: Aabb,
        visitor: &mut dyn FnMut(Aabb),
    ) -> Result<LenientSkipCounts, WorldQueryError> {
        validate_collision_query(query)?;
        let mut skipped = LenientSkipCounts::default();
        if query.min == query.max {
            return Ok(skipped);
        }
        let [min, max] = self.registry.query_bounds(query)?;
        let mut sections = Sections::default();
        for x in min[0]..=max[0] {
            for z in min[2]..=max[2] {
                for y in min[1]..=max[1] {
                    let position = [x, y, z];
                    self.visit_camera_block(
                        position,
                        sections.block(self, position),
                        &mut skipped,
                        &|shape| shape.intersects(query).then_some(shape),
                        visitor,
                    )?;
                }
            }
        }
        Ok(skipped)
    }

    /// Shares section and cell reads until the last parallel ray finishes.
    pub(super) fn trace_camera_segments<const N: usize>(
        &self,
        origins: [Vec3; N],
        delta: Vec3,
    ) -> [CameraSegmentEntry; N] {
        let mut boom = Boom {
            sections: Sections::default(),
            cells: [None; BOOM_CELLS],
        };
        std::array::from_fn(|ray| self.camera_ray(origins[ray], delta, ray, &mut boom))
    }

    /// Stops only after the first hit and all simultaneous crossings.
    fn camera_ray(
        &self,
        origin: Vec3,
        delta: Vec3,
        ray: usize,
        boom: &mut Boom<'a>,
    ) -> CameraSegmentEntry {
        let origin = origin.rounded();
        let end = origin + delta;
        let delta = end - origin;
        validate_collision_query(Aabb::new(
            origin.component_min(end),
            origin.component_max(end),
        ))?;
        let mut state = TraversalState::new(origin, delta, 1.0)?;
        let mut skipped = LenientSkipCounts::default();
        let mut best: Option<f64> = None;
        let collision = self.registry.collision_halo;
        let diagnostic = self
            .registry
            .selection_halo
            .with_displacement(self.registry.displaced_collision_halo());
        // Closed faces can touch the origin from either side of an integer plane.
        let boundary = (0..3).any(|i| {
            collision[i] != diagnostic[i]
                && (origin[i].fract() == 0.0 || end[i].abs() >= f64::from(EXACT_COORDINATE / 2))
        });
        let mut inspect = |cell, best: &mut Option<f64>| -> Result<(), WorldQueryError> {
            let halo = if collision == diagnostic || boundary || self.read_observation.is_some() {
                diagnostic
            } else {
                boom.sections.halo(self, cell, diagnostic)?
            };
            for x in halo[0].0..=halo[0].1 {
                for y in halo[1].0..=halo[1].1 {
                    for z in halo[2].0..=halo[2].1 {
                        let position = checked_offset(cell, [x, y, z])?;
                        let counts = boom.visit(self, position, ray, origin, delta, best)?;
                        skipped.unloaded_chunk =
                            skipped.unloaded_chunk.saturating_add(counts.unloaded_chunk);
                        skipped.unknown_runtime_id = skipped
                            .unknown_runtime_id
                            .saturating_add(counts.unknown_runtime_id);
                    }
                }
            }
            Ok(())
        };
        loop {
            inspect(state.cell, &mut best)?;
            let next = state.next_crossing();
            if next > 1.0 || best.is_some_and(|hit| strictly_precedes(hit, f64::from(next))) {
                return Ok((best, skipped));
            }
            for cell in state.advance(next)? {
                inspect(cell, &mut best)?;
            }
        }
    }

    /// Tallies unreadable layers and paired doors without losing the cell's known shapes.
    fn visit_camera_block<T>(
        &self,
        position: [i32; 3],
        block: CameraBlock<'_>,
        skipped: &mut LenientSkipCounts,
        clip: &impl Fn(Aabb) -> Option<T>,
        visitor: &mut (impl FnMut(T) + ?Sized),
    ) -> Result<(), WorldQueryError> {
        let mut layer = |physics: Option<&BlockPhysics>| {
            let Some(physics) = physics else {
                skipped.unknown_runtime_id = skipped.unknown_runtime_id.saturating_add(1);
                return Ok(());
            };
            match self.visit_camera_cell(position, physics, clip, visitor) {
                Err(WorldQueryError::UnloadedChunk(_)) => {
                    skipped.unloaded_chunk = skipped.unloaded_chunk.saturating_add(1);
                    Ok(())
                }
                result => result,
            }
        };
        match block {
            CameraBlock::Unloaded => {
                skipped.unloaded_chunk = skipped.unloaded_chunk.saturating_add(1);
                Ok(())
            }
            CameraBlock::Single(physics) => layer(physics),
            CameraBlock::Layers(layers) => layers
                .iter()
                .try_for_each(|id| layer(self.registry.physics(id))),
        }
    }

    /// Paired doors use one stack shape; other blocks borrow the registered shape slice.
    pub(super) fn visit_camera_cell<T>(
        &self,
        block: [i32; 3],
        physics: &BlockPhysics,
        clip: &impl Fn(Aabb) -> Option<T>,
        visitor: &mut (impl FnMut(T) + ?Sized),
    ) -> Result<(), WorldQueryError> {
        if physics.door.is_none() && physics.shapes.is_empty() {
            return Ok(());
        }
        let offset = physics.shape_offset(block);
        if physics.door.is_some()
            && clip(Aabb::new(Vec3::ZERO, Vec3::ONE).translated(offset)).is_none()
        {
            return Ok(());
        }
        let door = self.resolved_door_shape(block, physics)?;
        let shapes = door.as_ref().map_or(&*physics.shapes, std::slice::from_ref);
        for shape in shapes {
            if let Some(value) = clip(shape.translated(offset)) {
                visitor(value);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    static CELL_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests;
