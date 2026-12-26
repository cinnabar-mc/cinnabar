use std::collections::VecDeque;

use simulation_clock::MAX_TICKS_PER_FRAME;

use crate::{COMMITTED_PARTICLE_CAPACITY, CommittedParticleEvent};

/// Allow one live particle budget to wait while another enters the renderer.
pub(crate) const MAX_PENDING_ACTOR_EFFECTS: usize = 2 * 8_192;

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

/// Preserves trigger order and keeps actor batches separate from packet effects.
#[derive(Debug, Default)]
pub struct ParticleQueue {
    entries: VecDeque<Entry>,
    bounded: usize,
    actor_ticks: usize,
    actor_effects: usize,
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

    /// Retain recent ticks within a fixed actor budget, independent of packet capacity.
    pub(crate) fn push_actor_tick(&mut self, events: Vec<CommittedParticleEvent>) {
        if events.is_empty() {
            return;
        }
        self.actor_ticks += 1;
        self.actor_effects += events.len();
        self.entries.push_back(Entry::ActorTick(events));
        loop {
            let capacity = if self.actor_ticks > MAX_TICKS_PER_FRAME as usize {
                COMMITTED_PARTICLE_CAPACITY
            } else {
                MAX_PENDING_ACTOR_EFFECTS
            };
            if self.actor_effects <= capacity {
                break;
            }
            let (index, oldest) = self
                .entries
                .iter_mut()
                .enumerate()
                .find_map(|(index, entry)| match entry {
                    Entry::ActorTick(events) => Some((index, events)),
                    Entry::Bounded(_) => None,
                })
                .expect("actor tick count includes a queued batch");
            let excess = self.actor_effects - capacity;
            if oldest.len() > excess {
                oldest.drain(..excess);
                self.actor_effects -= excess;
            } else {
                self.actor_effects -= oldest.len();
                self.actor_ticks -= 1;
                self.entries.remove(index);
            }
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
                Entry::ActorTick(events) => self.push_actor_tick(events),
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

    /// Drops pending effects from other dimensions. A simulation tick occurs in one dimension.
    pub fn retain_dimension(&mut self, dimension: i32) {
        self.entries.retain(|entry| {
            if entry.dimension() == dimension {
                return true;
            }
            match entry {
                Entry::Bounded(_) => self.bounded -= 1,
                Entry::ActorTick(events) => {
                    self.actor_ticks -= 1;
                    self.actor_effects -= events.len();
                }
            }
            false
        });
    }

    /// Removes pending actor-tick spawns whose original actor is no longer present.
    pub fn retain_live_sources(
        &mut self,
        mut is_live: impl FnMut(actor_animation::ActorLifetimeId) -> bool,
    ) {
        let mut keep = |event: &CommittedParticleEvent| {
            event
                .actor_origin
                .is_none_or(|origin| is_live(origin.actor))
        };
        self.entries.retain_mut(|entry| match entry {
            Entry::Bounded(event) => {
                let keep = keep(event);
                self.bounded -= usize::from(!keep);
                keep
            }
            Entry::ActorTick(events) => {
                let before = events.len();
                events.retain(&mut keep);
                self.actor_effects -= before - events.len();
                self.actor_ticks -= usize::from(events.is_empty());
                !events.is_empty()
            }
        });
    }

    /// Deliver packets immediately and keep actor effects that cannot start this frame.
    pub fn take_ready(&mut self, slots: usize) -> Self {
        let mut room = slots.saturating_sub(self.bounded);
        if room >= self.actor_effects {
            return std::mem::take(self);
        }
        let mut ready = Self::default();
        if room == 0 && self.bounded == 0 {
            return ready;
        }
        for entry in std::mem::take(self).entries {
            match entry {
                Entry::Bounded(event) => ready.push(event),
                Entry::ActorTick(events) if room == 0 => self.push_actor_tick(events),
                Entry::ActorTick(mut events) => {
                    if events.len() > room {
                        self.push_actor_tick(events.split_off(room));
                    }
                    room -= events.len();
                    ready.push_actor_tick(events);
                }
            }
        }
        ready
    }

    /// Drains all effects in delivery order.
    pub fn drain(&mut self) -> impl Iterator<Item = CommittedParticleEvent> + '_ {
        self.actor_ticks = 0;
        self.actor_effects = 0;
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
        drop(self.drain());
    }
}
