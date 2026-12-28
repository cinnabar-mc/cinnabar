//! Per-region position streams. A suspended frame acknowledges only its frozen prefix.
use crate::{TerrainPosition, runtime::cinnabar::extension::terrain::BlockChanges};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
};

type Sink = dyn Fn([i32; 3]) + Send + Sync;

#[derive(Default)]
struct Queue {
    sequence: u64,
    positions: VecDeque<TerrainPosition>,
}

impl Queue {
    /// Keep the newest positions even when a callback stalls.
    fn push(&mut self, [x, y, z]: [i32; 3]) {
        self.sequence = self.sequence.wrapping_add(1);
        if self.positions.len() == mod_api::MAX_TERRAIN_CHANGES {
            self.positions.pop_front();
        }
        self.positions.push_back(TerrainPosition { x, y, z });
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Region {
    pub scope: (u64, i32),
    pub min: TerrainPosition,
    pub max: TerrainPosition,
}

impl Region {
    /// A new subscription has no history, including after changing worlds.
    pub fn empty(self) -> BlockChanges {
        BlockChanges {
            session: self.scope.0,
            dimension: self.scope.1,
            sequence: 0,
            overflow: false,
            positions: Vec::new(),
        }
    }
}

struct Watch {
    region: Region,
    acknowledged: u64,
    queue: Arc<Mutex<Queue>>,
    sink: Arc<Sink>,
}

impl Watch {
    /// Only the host owns the listener. Removing the subscription disconnects it.
    fn new(region: Region) -> Self {
        let queue = Arc::new(Mutex::new(Queue::default()));
        let writer = queue.clone();
        Self {
            region,
            acknowledged: 0,
            queue,
            sink: Arc::new(move |p| writer.lock().unwrap().push(p)),
        }
    }

    /// Replaces a watch that was cleared while a frame still read it. Edits in between are
    /// unknown, so the next batch continues the sequence and reports overflow.
    fn after_gap(region: Region, acknowledged: u64) -> Self {
        let watch = Self {
            acknowledged,
            ..Self::new(region)
        };
        watch.queue.lock().unwrap().sequence = acknowledged.wrapping_add(1);
        watch
    }

    /// Freeze the unread suffix without consuming it until callback publication.
    fn snapshot(&self) -> BlockChanges {
        let queue = self.queue.lock().unwrap();
        let unread = queue.sequence.wrapping_sub(self.acknowledged);
        let count = unread.min(queue.positions.len() as u64) as usize;
        BlockChanges {
            sequence: queue.sequence,
            overflow: unread > count as u64,
            positions: queue
                .positions
                .iter()
                .skip(queue.positions.len() - count)
                .copied()
                .collect(),
            ..self.region.empty()
        }
    }
}

#[derive(Default)]
pub(crate) struct Changes {
    watches: Vec<Watch>,
    frozen: Vec<(Region, BlockChanges)>,
    /// Regions this callback read, with the sequence of a batch that came from a watch.
    pub pending: Vec<(Region, Option<u64>)>,
}

impl Changes {
    /// Bind reads to the frame even when execution resumes later.
    pub fn transaction(&self) -> Self {
        Self {
            frozen: self
                .watches
                .iter()
                .map(|w| (w.region, w.snapshot()))
                .collect(),
            ..Default::default()
        }
    }

    /// Read the transaction snapshot or the live state for synchronous callbacks.
    pub fn read(&mut self, region: Region) -> BlockChanges {
        let batch = self
            .frozen
            .iter()
            .find(|(r, _)| *r == region)
            .map(|(_, batch)| batch.clone())
            .or_else(|| {
                self.watches
                    .iter()
                    .find(|w| w.region == region)
                    .map(Watch::snapshot)
            });
        if !self.pending.iter().any(|(r, _)| *r == region) {
            let sequence = batch.as_ref().map(|batch| batch.sequence);
            self.pending.push((region, sequence));
        }
        batch.unwrap_or_else(|| region.empty())
    }

    /// Renew exactly the regions read by the last successful frame.
    pub fn commit(&mut self) {
        self.watches
            .retain(|w| self.pending.iter().any(|(r, _)| *r == w.region));
        for (region, sequence) in self.pending.drain(..) {
            let watch = self.watches.iter_mut().find(|w| w.region == region);
            match (watch, sequence) {
                (Some(watch), Some(sequence)) => watch.acknowledged = sequence,
                (Some(_), None) => {}
                (None, Some(sequence)) => self.watches.push(Watch::after_gap(region, sequence)),
                (None, None) => self.watches.push(Watch::new(region)),
            }
        }
    }
}

impl crate::ModHost {
    /// Whether the last successful frame retained any block subscriptions.
    pub fn has_block_watches(&mut self) -> bool {
        !self.instance.block_changes().watches.is_empty()
    }

    /// Register weak listeners only for active subscriptions in this world.
    pub fn observe_block_changes(
        &mut self,
        scope: Option<(u64, i32)>,
        mut register: impl FnMut([i32; 3], [i32; 3], Weak<Sink>),
    ) {
        let active = self.is_active() && self.grants().terrain;
        let changes = self.instance.block_changes();
        changes
            .watches
            .retain(|w| active && Some(w.region.scope) == scope);
        for w in &changes.watches {
            let coords = |p: TerrainPosition| [p.x, p.y, p.z];
            register(
                coords(w.region.min),
                coords(w.region.max),
                Arc::downgrade(&w.sink),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A watch cleared during a suspended frame loses edits, and the mod must learn of it.
    #[test]
    fn block_changes_report_a_gap_after_a_cleared_watch_resumes() {
        let region = Region {
            scope: (1, 0),
            min: TerrainPosition { x: 0, y: 0, z: 0 },
            max: TerrainPosition { x: 1, y: 1, z: 1 },
        };
        for edits in [0, 2] {
            let mut changes = Changes::default();
            changes.read(region);
            changes.commit();
            for _ in 0..edits {
                (changes.watches[0].sink)([0; 3]);
            }
            let mut suspended = changes.transaction();
            let read = suspended.read(region);
            assert_eq!((read.sequence, read.overflow), (edits, false));
            changes.watches.clear();
            changes.pending = suspended.pending;
            changes.commit();
            let gap = changes.read(region);
            assert_eq!((gap.sequence, gap.overflow), (edits + 1, true));
            assert!(gap.positions.is_empty());
            changes.commit();
            (changes.watches[0].sink)([0; 3]);
            let next = changes.read(region);
            assert_eq!((next.sequence, next.overflow), (edits + 2, false));
            assert_eq!(next.positions, [region.min]);
        }
    }

    #[test]
    fn block_changes_acknowledge_only_successful_frozen_reads() {
        let mut changes = Changes::default();
        let region = Region {
            scope: (1, 0),
            min: TerrainPosition { x: 0, y: 0, z: 0 },
            max: TerrainPosition { x: 1, y: 1, z: 1 },
        };
        let mut failed = changes.transaction();
        assert!(failed.read(region).positions.is_empty());
        drop(failed);
        assert!(changes.watches.is_empty());
        changes.read(region);
        changes.commit();
        let sink = Arc::downgrade(&changes.watches[0].sink);
        for _ in 0..=mod_api::MAX_TERRAIN_CHANGES {
            sink.upgrade().unwrap()([0; 3]);
        }
        let mut frozen = changes.transaction();
        sink.upgrade().unwrap()([0; 3]);
        let batch = frozen.read(region);
        assert!(batch.overflow);
        assert_eq!(batch.positions.len(), mod_api::MAX_TERRAIN_CHANGES);
        assert_eq!(batch.sequence, mod_api::MAX_TERRAIN_CHANGES as u64 + 1);
        assert!(changes.transaction().read(region).overflow);
        changes.pending = frozen.pending;
        changes.commit();
        let next = changes.read(region);
        assert!(!next.overflow);
        assert_eq!(next.positions, [region.min]);
        assert_eq!(next.sequence, batch.sequence + 1);
        changes.commit();
        assert!(changes.transaction().read(region).positions.is_empty());
        changes.commit();
        assert!(sink.upgrade().is_none());
    }
}
