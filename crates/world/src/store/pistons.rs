//! Piston arm motion clocked by the client simulation.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::{ChunkStore, column_map::ColumnMap};
use crate::{BlockEntityKey, BlockEntityNbt, Chunk, ChunkKey, CollisionRevisionError};

#[cfg(test)]
mod tests;

impl ChunkStore {
    /// The last client simulation tick reported through [`Self::set_simulation_tick`].
    #[must_use]
    pub const fn simulation_tick(&self) -> u64 {
        self.simulation_tick
    }

    /// Records that the client has simulated `tick`. Piston arm actors that arrive later
    /// continue from the progress their arm reached by then.
    ///
    /// Every loaded column whose arm progress differs between the previous tick and `tick`
    /// takes a new collision revision. A clock that restarts lower re-anchors every arm at
    /// the progress it had reached.
    pub fn set_simulation_tick(&mut self, tick: u64) -> Result<(), CollisionRevisionError> {
        let previous = self.simulation_tick;
        if tick < previous {
            return self.rebase_pistons(previous, tick);
        }
        let mut changed = BTreeSet::new();
        let chunks = &self.chunks;
        self.moving_pistons.retain(|key| {
            let Some(actor) = piston_actor(chunks, *key) else {
                return false;
            };
            let Some(motion) = actor.piston_motion() else {
                return false;
            };
            let (before, after) = (motion.step_at(previous), motion.step_at(tick));
            // Blocks a piston moves also collide where the last update left them, so they
            // settle a tick after the arm.
            let moves_blocks = !actor.piston_attached().is_empty();
            if before.progress != after.progress || (moves_blocks && before != after) {
                changed.insert(key.chunk());
            }
            // The server's own updates replace the blocks, however long they take.
            (moves_blocks && !motion.reports_rest())
                || motion.settled_after() + u64::from(moves_blocks) > tick
        });
        self.simulation_tick = tick;
        self.revise_columns(changed)
    }

    /// The piston arm actors stored at positions from `min` to `max` inclusive.
    pub fn piston_actors_in(
        &self,
        dimension: i32,
        min: [i32; 3],
        max: [i32; 3],
    ) -> impl Iterator<Item = (BlockEntityKey, PistonMotion)> + '_ {
        let columns = (min[0] >> 4..=max[0] >> 4)
            .flat_map(move |x| (min[2] >> 4..=max[2] >> 4).map(move |z| (x, z)));
        columns
            .filter_map(move |(x, z)| self.chunks.get(&ChunkKey::new(dimension, x, z)))
            .flat_map(move |chunk| {
                (min[0]..=max[0]).flat_map(move |x| {
                    chunk.block_entities.range(
                        BlockEntityKey::new(dimension, x, min[1], i32::MIN)
                            ..=BlockEntityKey::new(dimension, x, max[1], i32::MAX),
                    )
                })
            })
            .filter(move |(key, _)| (min[2]..=max[2]).contains(&key.z))
            .filter_map(|(&key, nbt)| Some((key, *nbt.piston_motion()?)))
    }

    /// The piston arm actors in `dimension` whose motion may still move them or their attached
    /// blocks after the simulation tick.
    pub fn moving_piston_actors(
        &self,
        dimension: i32,
    ) -> impl Iterator<Item = (BlockEntityKey, &BlockEntityNbt)> + '_ {
        self.moving_pistons
            .iter()
            .filter(move |key| key.dimension == dimension)
            .filter_map(|key| Some((*key, piston_actor(&self.chunks, *key)?)))
    }

    /// Anchors the piston arm actors of a replacement for `chunk` at the simulation tick.
    pub(super) fn report_pistons(
        &mut self,
        chunk: ChunkKey,
        entities: &mut BTreeMap<BlockEntityKey, Arc<BlockEntityNbt>>,
    ) {
        let moving = report(self.chunks.get(&chunk), self.simulation_tick, entities);
        self.moving_pistons.extend(moving);
    }

    /// Re-anchors every stored arm at `tick` with the progress it had reached by `from`.
    fn rebase_pistons(&mut self, from: u64, tick: u64) -> Result<(), CollisionRevisionError> {
        let columns: Vec<ChunkKey> = self
            .chunks
            .iter()
            .filter(|(_, chunk)| {
                chunk
                    .block_entities
                    .values()
                    .any(|nbt| nbt.piston_motion().is_some())
            })
            .map(|(key, _)| key)
            .collect();
        for &column in &columns {
            let chunk = self
                .chunks
                .edit(&mut self.content_revision)
                .get_mut(&column)
                .expect("listed columns are stored");
            for (&key, nbt) in Arc::make_mut(&mut chunk.block_entities) {
                if let Some(motion) = nbt.piston_motion() {
                    let rebased = motion.rebased(from, tick);
                    Arc::make_mut(nbt).set_piston_motion(rebased);
                    self.moving_pistons.insert(key);
                }
            }
        }
        self.simulation_tick = tick;
        self.revise_columns(columns)
    }

    /// Gives each loaded column a new collision revision, allocating every one first.
    fn revise_columns(
        &mut self,
        columns: impl IntoIterator<Item = ChunkKey>,
    ) -> Result<(), CollisionRevisionError> {
        let revisions = columns
            .into_iter()
            .filter(|column| self.collision_revisions.contains_key(column))
            .map(|column| Ok((column, self.collision_revision_allocator.allocate()?)))
            .collect::<Result<Vec<_>, CollisionRevisionError>>()?;
        for (column, revision) in revisions {
            self.apply_reserved_revision(column, Some(revision));
        }
        Ok(())
    }
}

/// Anchors each piston arm actor in `entities` at `tick`, continuing the motion of the actor
/// it replaces in `previous`, and returns their keys. Motions that do not change keep their
/// shared snapshot.
pub(super) fn report(
    previous: Option<&Chunk>,
    tick: u64,
    entities: &mut BTreeMap<BlockEntityKey, Arc<BlockEntityNbt>>,
) -> Vec<BlockEntityKey> {
    let mut reported = Vec::new();
    for (&key, nbt) in entities.iter_mut() {
        if nbt.piston_motion().is_none() {
            continue;
        }
        let replaced = previous
            .and_then(|chunk| chunk.block_entities.get(&key))
            .map(AsRef::as_ref);
        if replaced.map(BlockEntityNbt::shape_actor) != Some(nbt.shape_actor()) {
            Arc::make_mut(nbt).report_piston(replaced, tick);
        }
        reported.push(key);
    }
    reported
}

/// The stored arm actor at `key`.
fn piston_actor(chunks: &ColumnMap<Chunk>, key: BlockEntityKey) -> Option<&BlockEntityNbt> {
    chunks
        .get(&key.chunk())?
        .block_entities
        .get(&key)
        .map(AsRef::as_ref)
        .filter(|actor| actor.piston_motion().is_some())
}
