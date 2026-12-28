//! Watch loaded cell edits at the common prediction and server commit boundary.
use super::*;
use std::sync::{Mutex, Weak};

type Listener = Weak<dyn Fn([i32; 3]) + Send + Sync>;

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
pub(super) struct Observers(Mutex<Vec<Watch>>);

impl WorldStream {
    /// Replace the current dimension's observers with one entry per subscribed box.
    pub fn set_block_observers(
        &self,
        register: impl FnOnce(&mut dyn FnMut([i32; 3], [i32; 3], Listener)),
    ) {
        let mut observers = self.block_observers.0.lock().unwrap();
        observers.clear();
        register(&mut |min, max, listener| {
            observers.push(Watch {
                dimension: self.current_dimension(),
                min,
                max,
                listener,
            });
        });
    }
}

impl Observers {
    /// Retain only the previous sections needed to distinguish edits from matching writes.
    pub(super) fn before(
        &mut self,
        store: &ChunkStore,
        prepared: &[PreparedSubChunkMutation],
    ) -> Vec<(SubChunkKey, Option<Arc<world::SubChunk>>)> {
        let observers = self.0.get_mut().unwrap();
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
                    .then(|| (key, store.sub_chunk(key)))
            })
            .collect()
    }

    /// Report once per changed cell, including secondary layers and implicit air.
    pub(super) fn publish(
        &mut self,
        key: SubChunkKey,
        before: Option<&world::SubChunk>,
        after: Option<&world::SubChunk>,
        air: u32,
        cells: &[BlockPos],
    ) {
        let watches = self.0.get_mut().unwrap();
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
