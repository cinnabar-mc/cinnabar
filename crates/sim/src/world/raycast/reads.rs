//! World reads one block ray shares between the cells it inspects.

use std::{collections::BTreeMap, sync::atomic::Ordering};

use world::{Chunk, ChunkCollisionRevision, ChunkKey, SubChunk, SubChunkKey};

use super::super::{
    BlockPhysics, PaletteWorld, WorldCollisionIdentity, WorldQueryError,
    section::{Reach, section_slot},
};

impl PaletteWorld<'_> {
    /// Records liquid-dependent eligibility for both cell blocks and overlays.
    pub(super) fn ray_may_pick(&self, physics: &BlockPhysics) -> bool {
        let pickable = self.may_pick(physics);
        let mut alternate = self.pick_context;
        alternate.liquids = !alternate.liquids;
        if pickable
            != physics
                .pick_rule
                .allows(alternate, physics.flow.and_then(|flow| flow.liquid_depth))
        {
            self.liquid_sensitive.store(true, Ordering::Relaxed);
        }
        pickable
    }

    /// Whether any interaction ray on this view met layers or pick rules that may change
    /// when switching liquid targeting. A false result permits reusing the same ray and prefix.
    pub fn liquid_sensitive(&self) -> bool {
        self.liquid_sensitive.load(Ordering::Relaxed)
    }
}

/// Runtime ids whose physics one ray remembers; the cells around a player repeat a few blocks.
const REMEMBERED_BLOCKS: usize = 8;

/// One loaded section near a block ray.
#[derive(Clone, Copy)]
pub(super) struct RaySection<'a> {
    key: SubChunkKey,
    /// `None` retains the full halo for unbounded or contextual reads.
    pub(super) reach: Option<Reach>,
    /// `None` when the section holds no palette storage.
    pub(super) blocks: Option<&'a SubChunk>,
    /// The section's column, only for interaction rays with cell overlays.
    pub(super) actors: Option<&'a Chunk>,
}

/// One registered block and whether this ray's context may pick it.
#[derive(Clone, Copy)]
struct RememberedBlock<'a> {
    runtime_id: u32,
    physics: &'a BlockPhysics,
    pickable: bool,
}

/// The sections, columns and block facts one ray has already read. The store and registry are
/// borrowed for the whole ray, so a remembered read stays current.
pub(super) struct RayReads<'a, 'e> {
    track_revisions: bool,
    pub(super) expected: Option<&'e WorldCollisionIdentity>,
    pub(super) revisions: BTreeMap<ChunkKey, ChunkCollisionRevision>,
    /// One slot per combination of coordinate parities, so the sections meeting at a border or
    /// corner never displace each other.
    sections: [Option<RaySection<'a>>; 8],
    blocks: [Option<RememberedBlock<'a>>; REMEMBERED_BLOCKS],
}

impl<'a, 'e> RayReads<'a, 'e> {
    /// Remembers nothing yet; `expected` bounds the columns the ray may read.
    pub(super) fn new(expected: Option<&'e WorldCollisionIdentity>) -> Self {
        Self {
            track_revisions: true,
            expected,
            revisions: BTreeMap::new(),
            sections: [None; 8],
            blocks: [None; REMEMBERED_BLOCKS],
        }
    }

    /// Presentation borrows the same terrain without retaining interaction evidence.
    pub(super) fn camera() -> Self {
        Self {
            track_revisions: false,
            ..Self::new(None)
        }
    }

    /// The loaded section holding `block`, recording its column's revision when first read.
    pub(super) fn section(
        &mut self,
        world: &PaletteWorld<'a>,
        [x, y, z]: [i32; 3],
    ) -> Result<RaySection<'a>, WorldQueryError> {
        let key = SubChunkKey::new(world.dimension, x >> 4, y >> 4, z >> 4);
        let slot = section_slot(key);
        if let Some(section) = self.sections[slot]
            && section.key == key
        {
            return Ok(section);
        }
        let column = key.chunk();
        if self.track_revisions {
            world.inspect_pick_revision(column, self.expected, &mut self.revisions)?;
        }
        if world.record_cell_read(key).is_err() || !world.store.is_sub_chunk_loaded(key) {
            return Err(WorldQueryError::UnloadedChunk(column));
        }
        let blocks = world.store.sub_chunk_ref(key);
        let actors = if self.track_revisions && world.overlay_ids.is_some() {
            world.store.chunk(column).filter(|chunk| {
                chunk.block_entities().len() > 0
                    && chunk
                        .sub_chunk_block_entities(key)
                        .any(|(_, actor)| actor.cell_overlays().is_some())
            })
        } else {
            None
        };
        let section = RaySection {
            key,
            blocks,
            actors,
            reach: world.selection_reach(blocks, actors.is_some()),
        };
        // A liquid ray also inspects layers skipped by the ordinary ray.
        if section
            .blocks
            .is_some_and(|blocks| blocks.storages().len() > 1)
        {
            world.liquid_sensitive.store(true, Ordering::Relaxed);
        }
        self.sections[slot] = Some(section);
        Ok(section)
    }

    /// The registered physics of `runtime_id` when this ray's context may pick it.
    pub(super) fn pickable(
        &mut self,
        world: &PaletteWorld<'a>,
        runtime_id: u32,
        block: [i32; 3],
    ) -> Result<Option<&'a BlockPhysics>, WorldQueryError> {
        let slot = runtime_id as usize % REMEMBERED_BLOCKS;
        let remembered = match self.blocks[slot] {
            Some(remembered) if remembered.runtime_id == runtime_id => remembered,
            _ => {
                let physics = world
                    .registry
                    .physics(runtime_id)
                    .ok_or(WorldQueryError::UnknownRuntimeId { runtime_id, block })?;
                *self.blocks[slot].insert(RememberedBlock {
                    runtime_id,
                    physics,
                    pickable: world.ray_may_pick(physics),
                })
            }
        };
        Ok(remembered.pickable.then_some(remembered.physics))
    }
}
