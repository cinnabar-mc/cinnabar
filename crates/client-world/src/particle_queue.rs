use std::collections::VecDeque;

use crate::{COMMITTED_PARTICLE_CAPACITY, CommittedParticleEvent};

#[derive(Debug)]
enum Entry {
    Bounded(CommittedParticleEvent),
    ActorTick(Vec<CommittedParticleEvent>),
}

impl Entry {
    fn dimension(&self) -> i32 {
        match self {
            Self::Bounded(event) => event.dimension,
            Self::ActorTick(events) => events[0].dimension,
        }
    }
}

/// Preserves trigger order and applies backpressure only to individually queued effects.
#[derive(Debug, Default)]
pub struct ParticleQueue {
    entries: VecDeque<Entry>,
    bounded: usize,
}

impl ParticleQueue {
    pub(crate) fn push(&mut self, event: CommittedParticleEvent) {
        if self.bounded == COMMITTED_PARTICLE_CAPACITY {
            let oldest = self
                .entries
                .iter()
                .position(|entry| matches!(entry, Entry::Bounded(_)))
                .expect("a full bounded queue contains a bounded entry");
            self.entries.remove(oldest);
        } else {
            self.bounded += 1;
        }
        self.entries.push_back(Entry::Bounded(event));
    }

    /// Queues a completed tick's effects for delivery together in the next particle drive.
    pub(crate) fn push_actor_tick(&mut self, events: Vec<CommittedParticleEvent>) {
        if !events.is_empty() {
            self.entries.push_back(Entry::ActorTick(events));
        }
    }

    /// Transfers pending triggers while retaining the order and admission rules of each entry.
    pub fn append(&mut self, other: Self) {
        if other.entries.is_empty() {
            return;
        }
        if self.entries.is_empty() {
            *self = other;
            return;
        }
        for entry in other.entries {
            match entry {
                Entry::Bounded(event) => self.push(event),
                Entry::ActorTick(events) => self.entries.push_back(Entry::ActorTick(events)),
            }
        }
    }

    /// Visits the individually queued effects in delivery order.
    pub fn bounded_events(&self) -> impl Iterator<Item = &CommittedParticleEvent> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Bounded(event) => Some(event),
            Entry::ActorTick(_) => None,
        })
    }

    /// Discards tick batches when the consumer has no view in which to present them.
    pub fn discard_actor_ticks(&mut self) {
        self.entries
            .retain(|entry| matches!(entry, Entry::Bounded(_)));
    }

    /// Drops pending effects from other dimensions. A simulation tick occurs in one dimension.
    pub fn retain_dimension(&mut self, dimension: i32) {
        self.entries.retain(|entry| entry.dimension() == dimension);
        self.bounded = self
            .entries
            .iter()
            .filter(|entry| matches!(entry, Entry::Bounded(_)))
            .count();
    }

    /// Drains all effects in delivery order.
    pub fn drain(&mut self) -> impl Iterator<Item = CommittedParticleEvent> + '_ {
        self.bounded = 0;
        self.entries.drain(..).flat_map(|entry| {
            let (event, batch) = match entry {
                Entry::Bounded(event) => (Some(event), Vec::new()),
                Entry::ActorTick(batch) => (None, batch),
            };
            event.into_iter().chain(batch)
        })
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.bounded = 0;
    }
}
