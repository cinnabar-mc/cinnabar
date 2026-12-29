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

    /// Re-anchors every open lid for a clock that restarts from `from` at `tick`.
    pub(super) fn rebase_lids(&mut self, from: u64, tick: u64) -> BTreeSet<ChunkKey> {
        let open: Vec<_> = self.open_lids.iter().copied().collect();
        for &key in &open {
            if let Some(lid) = lid(&self.chunks, key) {
                self.set_lid(key, lid.rebased(from, tick));
            }
        }
        open.into_iter().map(BlockEntityKey::chunk).collect()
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
