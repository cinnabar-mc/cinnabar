//! Shulker box lids moved by block events and clocked by the client simulation.

use std::{collections::BTreeSet, sync::Arc};

use super::{ChunkStore, column_map::ColumnMap};
use crate::{BlockEntityKey, Chunk, ChunkKey, CollisionRevisionError, ShulkerLid};

#[cfg(test)]
mod tests;

impl ChunkStore {
    /// Opens or closes the lid of the shulker box at `key`, and reports whether it turned. An
    /// error leaves the lid as it was.
    pub fn turn_shulker_lid(
        &mut self,
        key: BlockEntityKey,
        opening: bool,
    ) -> Result<bool, CollisionRevisionError> {
        let Some(lid) = lid(&self.chunks, key) else {
            return Ok(false);
        };
        let turned = lid.turned(opening, self.simulation_tick);
        if turned == lid {
            return Ok(false);
        }
        let revision = self.reserve_actor_change(key.chunk(), true)?;
        self.set_lid(key, turned);
        self.open_lids.insert(key);
        self.apply_reserved_revision(key.chunk(), revision);
        Ok(true)
    }

    /// The lid of the shulker box at `key` unless it rests shut.
    #[must_use]
    pub fn open_shulker_lid(&self, key: BlockEntityKey) -> Option<ShulkerLid> {
        self.open_lids
            .contains(&key)
            .then(|| lid(&self.chunks, key))
            .flatten()
    }

    /// The lid of the shulker box at `key`, unless it rests shut from `tick` on. A replay of an
    /// earlier tick still meets a lid that has closed since.
    #[must_use]
    pub fn shulker_lid_on(&self, key: BlockEntityKey, tick: u64) -> Option<ShulkerLid> {
        if tick < self.simulation_tick {
            lid(&self.chunks, key)
        } else {
            self.open_shulker_lid(key)
        }
    }

    /// The columns whose boxes stretch differently on `tick` than on `previous`. Boxes that rest
    /// shut leave the open ones.
    pub(super) fn move_lids(&mut self, previous: u64, tick: u64) -> BTreeSet<ChunkKey> {
        let mut changed = BTreeSet::new();
        let chunks = &self.chunks;
        self.open_lids.retain(|key| {
            let Some(lid) = lid(chunks, *key) else {
                return false;
            };
            if lid.reach_at(previous) != lid.reach_at(tick) {
                changed.insert(key.chunk());
            }
            !lid.rests_shut(tick)
        });
        changed
    }

    /// Forgets the open lids whose box is no longer stored.
    pub(super) fn forget_removed_lids(&mut self) {
        let chunks = &self.chunks;
        self.open_lids.retain(|key| lid(chunks, *key).is_some());
    }

    /// Re-anchors every lid that ever moved for a clock that restarts from `from` at `tick`, and
    /// returns their columns.
    pub(super) fn rebase_lids(&mut self, from: u64, tick: u64) -> BTreeSet<ChunkKey> {
        let rebased: Vec<_> = self
            .chunks
            .iter()
            .flat_map(|(_, chunk)| chunk.block_entities.iter())
            .filter_map(|(&key, nbt)| {
                let lid = nbt.shulker_lid()?;
                let rebased = lid.rebased(from, tick);
                (rebased != lid).then_some((key, rebased))
            })
            .collect();
        for &(key, lid) in &rebased {
            self.set_lid(key, lid);
        }
        rebased.into_iter().map(|(key, _)| key.chunk()).collect()
    }

    fn set_lid(&mut self, key: BlockEntityKey, lid: ShulkerLid) {
        let chunk = self
            .chunks
            .column_mut(&mut self.content, key.chunk())
            .expect("a box with a lid is stored");
        if let Some(nbt) = Arc::make_mut(&mut chunk.block_entities).get_mut(&key) {
            Arc::make_mut(nbt).set_shulker_lid(lid);
        }
    }
}

/// The lid of the stored shulker box at `key`.
fn lid(chunks: &ColumnMap<Chunk>, key: BlockEntityKey) -> Option<ShulkerLid> {
    chunks
        .get(&key.chunk())?
        .block_entities
        .get(&key)?
        .shulker_lid()
}
