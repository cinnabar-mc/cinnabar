use std::cell::{Cell, RefCell};

use assets::{
    BlockFlags, seasonal_foliage::SeasonalFoliageBlock,
    seasonal_foliage::seasonal_foliage_cell_shelters,
};
use chunk_pipeline::WorldStream;
use particles::{BlockIdentity, CollisionBoxes, Fluid, ParticleWorld};
use sim::{
    BlockPhysicsFlags, CollisionRegistry, CollisionWorld, PaletteWorld, ParticleCollisionScan,
    ParticleCollisionScratch,
};
use world::SubChunkKey;

/// Nearby particles commonly cover the same sections. Reuse their cave result only
/// within one immutable draw, after the renderer rounded each finite quad outward.
pub(super) fn particle_visibility<'a>(
    cave: &'a session_world::visibility::CaveVisibilityCache,
    camera: SubChunkKey,
    generation: u64,
    known: impl Fn(SubChunkKey) -> bool + 'a,
) -> impl FnMut([f32; 3], [f32; 3]) -> bool + 'a {
    let mut last = None;
    move |low: [f32; 3], high: [f32; 3]| {
        let section = |v: f32| (v.floor() as i32).div_euclid(world::SUB_CHUNK_SIDE as i32);
        let range = [low.map(section), high.map(section)];
        if let Some((saved, hidden)) = last
            && saved == range
        {
            return hidden;
        }
        let hidden = cave.hides_sections(camera, generation, &known, range[0], range[1]);
        last = Some((range, hidden));
        hidden
    }
}

const LIGHT_COLUMNS_SIDE: usize = 4;

#[derive(Clone, Copy)]
struct ColumnLight {
    column: [i32; 2],
    revision: u64,
}

/// Live-session world access for particle collision, lighting and fluid checks.
pub(super) struct StreamParticleWorld<'a> {
    stream: &'a WorldStream,
    scan: RefCell<ParticleCollisionScan<'a>>,
    light_range: Option<protocol::DimensionRange>,
    light_columns: [Cell<Option<ColumnLight>>; LIGHT_COLUMNS_SIDE * LIGHT_COLUMNS_SIDE],
    identities: Option<&'a client_interaction::movement::PhysicsCollisionRegistries>,
}

impl<'a> StreamParticleWorld<'a> {
    /// Binds a test stream without a previous frame.
    #[cfg(test)]
    pub(super) fn new(
        stream: &'a WorldStream,
        registry: &'a CollisionRegistry,
        identities: Option<&'a client_interaction::movement::PhysicsCollisionRegistries>,
    ) -> Self {
        Self::with_scratch(
            stream,
            registry,
            identities,
            ParticleCollisionScratch::default(),
        )
    }

    /// Binds all particle reads to this frame's world and registry.
    pub(super) fn with_scratch(
        stream: &'a WorldStream,
        registry: &'a CollisionRegistry,
        identities: Option<&'a client_interaction::movement::PhysicsCollisionRegistries>,
        scratch: ParticleCollisionScratch,
    ) -> Self {
        let palette = PaletteWorld::new(
            stream.collision_store(),
            registry,
            stream.current_dimension(),
            Default::default(),
        );
        Self {
            stream,
            scan: RefCell::new(scratch.scan(palette)),
            light_range: stream.dimension_range(stream.current_dimension()),
            light_columns: [const { Cell::new(None) }; LIGHT_COLUMNS_SIDE * LIGHT_COLUMNS_SIDE],
            identities,
        }
    }

    /// Only buffer capacity carries over to the next frame.
    pub(super) fn into_scratch(self) -> ParticleCollisionScratch {
        self.scan.into_inner().into_scratch()
    }

    /// The network runtime id at a block cell, when that chunk is loaded.
    pub(super) fn block_runtime_id(&self, block: [i32; 3]) -> Option<u32> {
        self.scan.borrow().world().primary_runtime_id(block).ok()
    }

    /// Reuses the eight sections around a section corner for one immutable sampling pass.
    /// Missing and empty sections have a uniform answer from the ordinary palette query.
    pub(super) fn ambient_lookup(&self) -> impl FnMut([i32; 3]) -> Option<u32> + '_ {
        #[derive(Clone, Copy)]
        enum Section<'a> {
            Uniform(Option<u32>),
            Stored(&'a world::SubChunk),
        }
        let store = self.stream.collision_store();
        let dimension = self.stream.current_dimension();
        let mut sections = [None; 8];
        move |block @ [x, y, z]| {
            let key = SubChunkKey::new(dimension, x >> 4, y >> 4, z >> 4);
            let index = ((key.x & 1) << 2 | (key.y & 1) << 1 | (key.z & 1)) as usize;
            let section = match sections[index] {
                Some((saved, section)) if saved == key => section,
                _ => {
                    let section = if store.is_sub_chunk_loaded(key)
                        && let Some(chunk) = store.sub_chunk_ref(key)
                        && !chunk.has_no_storages()
                    {
                        Section::Stored(chunk)
                    } else {
                        Section::Uniform(self.block_runtime_id(block))
                    };
                    sections[index] = Some((key, section));
                    section
                }
            };
            match section {
                Section::Uniform(id) => id,
                Section::Stored(chunk) => {
                    chunk.runtime_id(0, (x & 15) as u8, (y & 15) as u8, (z & 15) as u8)
                }
            }
        }
    }

    /// Native colour shelter uses the un-reordered main/extra storage pair,
    /// not collision contributors or the below-block material admission.
    pub(super) fn seasonal_cell_shelters(&self, [x, y, z]: [i32; 3]) -> bool {
        let store = self.stream.collision_store();
        let key = SubChunkKey::new(self.stream.current_dimension(), x >> 4, y >> 4, z >> 4);
        if !store.is_sub_chunk_loaded(key) {
            return seasonal_foliage_cell_shelters(None, None);
        }
        let Some(sub_chunk) = store.sub_chunk_ref(key) else {
            return seasonal_foliage_cell_shelters(Some(SeasonalFoliageBlock::AIR), None);
        };
        let mode = self.stream.network_id_mode();
        let assets = self.stream.runtime_assets();
        let at = |layer| {
            sub_chunk.runtime_id(
                layer,
                x.rem_euclid(16) as u8,
                y.rem_euclid(16) as u8,
                z.rem_euclid(16) as u8,
            )
        };
        // Native has one extra layer. Additional non-air server layers remain
        // conservative rather than becoming an implicit exposed palette route.
        if (2..sub_chunk.storages().len()).any(|layer| {
            at(layer).is_none_or(|id| !assets.resolve(mode, id).flags().contains(BlockFlags::AIR))
        }) {
            return true;
        }
        let main = at(0).map_or(SeasonalFoliageBlock::AIR, |id| {
            assets.resolve(mode, id).into()
        });
        let extra = at(1).map(|id| assets.resolve(mode, id).into());
        seasonal_foliage_cell_shelters(Some(main), extra)
    }
}

impl ParticleWorld for StreamParticleWorld<'_> {
    fn block_identity(&self, block: [i32; 3]) -> Option<BlockIdentity<'_>> {
        let runtime = self.block_runtime_id(block)?;
        self.identities?
            .block_identifier(self.stream.network_id_mode(), runtime)
            .map(BlockIdentity)
    }

    fn solid_boxes(&self, min: [f32; 3], max: [f32; 3], out: &mut Vec<[f32; 6]>) {
        self.scan.borrow_mut().collect(min, max, out);
    }

    fn sweep_boxes(&self, min: [f32; 3], max: [f32; 3], out: &mut CollisionBoxes<'_>) {
        self.scan.borrow_mut().visit(min, max, |b| out.push(b));
    }

    fn light(&self, block: [i32; 3]) -> (u8, u8) {
        self.stream.light_level_at(block.map(|c| c as f32 + 0.5))
    }

    fn light_revision(&self, block: [i32; 3]) -> Option<[u64; 3]> {
        // Match the cell sampled by light(), including rounding at distant coordinates.
        let [x, y, z] = block.map(|c| (c as f32 + 0.5).floor() as i32);
        if self
            .light_range
            .is_some_and(|range| !range.contains_block_y(y))
        {
            return None;
        }
        // The stream is immutable for this draw. A slot collision just rereads the column.
        let column = [x >> 4, z >> 4];
        let [cx, cz] = column.map(|axis| axis as usize % LIGHT_COLUMNS_SIDE);
        let slot = &self.light_columns[cx + cz * LIGHT_COLUMNS_SIDE];
        let revision = match slot.get() {
            Some(cached) if cached.column == column => cached.revision,
            _ => {
                let key =
                    world::ChunkKey::new(self.stream.current_dimension(), column[0], column[1]);
                let revision = self.stream.column_light_revision(key).unwrap_or(0);
                slot.set(Some(ColumnLight { column, revision }));
                revision
            }
        };
        let (session, epoch) = self.stream.terrain_generation();
        Some([session, epoch, revision])
    }

    fn fluid(&self, block: [i32; 3]) -> Fluid {
        fluid_at(self.scan.borrow().world(), block)
    }
}

/// Reads the primary fluid only after every material layer has passed validation.
fn fluid_at(world: &impl CollisionWorld, block: [i32; 3]) -> Fluid {
    let mut primary = None;
    if world
        .visit_block_materials(block, &mut |facts| {
            primary.get_or_insert(facts.flags);
        })
        .is_err()
    {
        return Fluid::None;
    }
    match primary {
        Some(flags) if flags.contains(BlockPhysicsFlags::WATER) => Fluid::Water,
        Some(flags) if flags.contains(BlockPhysicsFlags::LAVA) => Fluid::Lava,
        _ => Fluid::None,
    }
}

#[cfg(test)]
mod tests;
