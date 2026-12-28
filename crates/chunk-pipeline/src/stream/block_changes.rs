//! Watch loaded cell edits at the common prediction and server commit boundary.
use super::*;
use std::sync::{Mutex, Weak};

type Listener = Weak<dyn Fn([i32; 3]) + Send + Sync>;

/// A watched section before a commit, with the cells the commit rewrites.
type Edit = (SubChunkKey, Option<Arc<world::SubChunk>>, Vec<BlockPos>);

struct Watch {
    dimension: i32,
    min: [i32; 3],
    max: [i32; 3],
    listener: Listener,
}

impl Watch {
    /// Compare included section coordinates, including boxes across negative boundaries.
    fn intersects(&self, key: SubChunkKey) -> bool {
        self.dimension == key.dimension
            && [key.x, key.y, key.z]
                .into_iter()
                .enumerate()
                .all(|(i, section)| {
                    self.min[i].div_euclid(16) <= section
                        && section <= self.max[i].saturating_sub(1).div_euclid(16)
                })
    }
}

#[derive(Default)]
pub(super) struct Observers {
    watches: Mutex<Vec<Watch>>,
    registered: AtomicBool,
}

impl WorldStream {
    /// Skip the lock on idle frames, but remove the last listener when its owner stops.
    pub fn clear_block_observers(&self) {
        if self.block_observers.registered.load(Ordering::Relaxed) {
            self.set_block_observers(|_| {});
        }
    }

    /// Replace the current dimension's observers with one entry per subscribed box.
    pub fn set_block_observers(
        &self,
        register: impl FnOnce(&mut dyn FnMut([i32; 3], [i32; 3], Listener)),
    ) {
        let mut observers = self.block_observers.watches.lock().unwrap();
        observers.clear();
        register(&mut |min, max, listener| {
            observers.push(Watch {
                dimension: self.current_dimension(),
                min,
                max,
                listener,
            });
        });
        self.block_observers
            .registered
            .store(!observers.is_empty(), Ordering::Relaxed);
    }

    /// Commits a worker batch and replays newer predictions over it as one edit. Watches
    /// already counted those predictions, and never see the older terrain between the two.
    pub(super) fn commit_deferred_batch(&mut self, event: PreparedWorldEvent) {
        let edits = match &event {
            PreparedWorldEvent::BlockUpdates {
                result: Ok(batch), ..
            }
            | PreparedWorldEvent::SyncedBlockUpdates {
                result: Ok(batch), ..
            } => self
                .block_observers
                .before(self.authority.terrain(), &batch.mutations),
            _ => Vec::new(),
        };
        let observers = std::mem::take(&mut self.block_observers);
        self.apply_prepared(event);
        self.reapply_deferred_predictions();
        self.block_observers = observers;
        self.publish_block_edits(edits);
    }

    /// Reports the cells whose blocks now differ from before the commit.
    pub(super) fn publish_block_edits(&mut self, edits: Vec<Edit>) {
        let air = self.air_block_id();
        for (key, before, cells) in edits {
            let after = self.authority.terrain().sub_chunk(key);
            self.block_observers
                .publish(key, before.as_deref(), after.as_deref(), air, &cells);
        }
    }
}

impl Observers {
    /// Retain only the previous sections needed to distinguish edits from matching writes.
    pub(super) fn before(
        &mut self,
        store: &ChunkStore,
        prepared: &[PreparedSubChunkMutation],
    ) -> Vec<Edit> {
        let observers = self.watches.get_mut().unwrap();
        observers.retain(|w| w.listener.strong_count() > 0);
        if observers.is_empty() {
            return Vec::new();
        }
        prepared
            .iter()
            .filter(|m| m.changed())
            .filter_map(|m| {
                let key = m.key();
                (observers.iter().any(|w| w.intersects(key)) && store.is_sub_chunk_loaded(key))
                    .then(|| (key, store.sub_chunk(key), m.changed_positions().collect()))
            })
            .collect()
    }

    /// Report once per changed cell, including secondary layers and implicit air.
    fn publish(
        &mut self,
        key: SubChunkKey,
        before: Option<&world::SubChunk>,
        after: Option<&world::SubChunk>,
        air: u32,
        cells: &[BlockPos],
    ) {
        let watches = self.watches.get_mut().unwrap();
        let mut seen = HashSet::new();
        for cell in cells {
            let p = [cell.x, cell.y, cell.z];
            let mut interested = watches
                .iter()
                .filter(|w| {
                    w.dimension == key.dimension
                        && (0..3).all(|i| (w.min[i]..w.max[i]).contains(&p[i]))
                })
                .peekable();
            if interested.peek().is_none() || !seen.insert(p) {
                continue;
            }
            let [x, y, z] = p.map(|v| v.rem_euclid(16) as u8);
            let layers = |s: Option<&world::SubChunk>| s.map_or(0, |s| s.storages().len());
            let id = |s: Option<&world::SubChunk>, layer| {
                s.and_then(|s| s.runtime_id(layer, x, y, z)).unwrap_or(air)
            };
            if (0..layers(before).max(layers(after)))
                .any(|layer| id(before, layer) != id(after, layer))
            {
                for watch in interested {
                    if let Some(listener) = watch.listener.upgrade() {
                        listener(p);
                    }
                }
            }
        }
    }
}
