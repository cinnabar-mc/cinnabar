//! Holds server events back before world ingress on behalf of holders such as mods.
//!
//! Consumers reject a gap or a step back in the session FIFO, so events are renumbered in the
//! order they leave the gate.

use crate::ingress::IngressSource;
use client_session::WorldIngress;
use protocol::{WorldEvent, identity::FifoSequence};
use simulation_clock::identity::SessionGeneration;
use std::collections::{BTreeMap, VecDeque};
use web_time::Instant;

/// Decides which server events wait.
pub trait InboundHolders {
    /// Whether another event can be decided now; otherwise it stays in the session's queue.
    fn ready(&self) -> bool;
    /// The most events that may wait at once; one more releases them all.
    fn capacity(&self) -> usize;
    /// The holders keeping `event` back. They may first release earlier events through `gate`.
    fn offer(&mut self, event: &WorldIngress, gate: &mut InboundGate) -> Vec<u64>;
}

struct Held {
    received: Instant,
    holders: Vec<u64>,
    ingress: WorldIngress,
}

/// Events waiting for their holders, and those released but not yet taken.
#[derive(Default)]
pub struct InboundGate {
    held: VecDeque<Held>,
    released: VecDeque<WorldIngress>,
    counts: BTreeMap<u64, usize>,
    session: Option<SessionGeneration>,
    next: Option<FifoSequence>,
}

impl InboundGate {
    /// Events held or released but not yet taken.
    pub fn len(&self) -> usize {
        self.held.len() + self.released.len()
    }

    /// Whether no event waits in the gate.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether any holder keeps an event back.
    pub fn holding(&self) -> bool {
        !self.held.is_empty()
    }

    /// How many events `holder` keeps back.
    pub fn held_by(&self, holder: u64) -> usize {
        self.counts.get(&holder).copied().unwrap_or(0)
    }

    /// When the oldest event `holder` keeps back arrived.
    pub fn oldest(&self, holder: u64) -> Option<Instant> {
        if self.held_by(holder) == 0 {
            return None;
        }
        self.held
            .iter()
            .find(|held| held.holders.contains(&holder))
            .map(|held| held.received)
    }

    /// Drops `holder` from every event that arrived by `received_by`, or from all of them. Events
    /// left without a holder leave in arrival order.
    pub fn release(&mut self, holder: u64, received_by: Option<Instant>) {
        if self.held_by(holder) == 0 {
            return;
        }
        self.retain_holders(|candidate, received| {
            candidate != holder || received_by.is_some_and(|limit| received > limit)
        });
    }

    /// Releases every event kept back only by holders `keep` rejects.
    pub fn retain(&mut self, keep: impl Fn(u64) -> bool) {
        if self.counts.keys().any(|holder| !keep(*holder)) {
            self.retain_holders(|holder, _| keep(holder));
        }
    }

    fn retain_holders(&mut self, keep: impl Fn(u64, Instant) -> bool) {
        self.counts.clear();
        for mut held in std::mem::take(&mut self.held) {
            held.holders.retain(|holder| keep(*holder, held.received));
            if held.holders.is_empty() {
                self.released.push_back(held.ingress);
            } else {
                for holder in &held.holders {
                    *self.counts.entry(*holder).or_default() += 1;
                }
                self.held.push_back(held);
            }
        }
    }

    /// Queues one arriving event behind its holders, or for delivery when it has none.
    fn admit(&mut self, ingress: WorldIngress, now: Instant, holders: &mut dyn InboundHolders) {
        let (session, sequence) = identity(&ingress);
        if self.session != Some(session) {
            *self = Self {
                session: Some(session),
                next: Some(sequence),
                ..Self::default()
            };
        }
        if replaces_world(&ingress) {
            self.retain(|_| false);
            self.released.push_back(ingress);
            return;
        }
        let capacity = holders.capacity();
        let holders = holders.offer(&ingress, self);
        if holders.is_empty() {
            self.released.push_back(ingress);
            return;
        }
        for holder in &holders {
            *self.counts.entry(*holder).or_default() += 1;
        }
        self.held.push_back(Held {
            received: now,
            holders,
            ingress,
        });
        if self.held.len() > capacity {
            self.retain(|_| false);
        }
    }

    /// Takes the next released event under the next sequence of the delivered FIFO.
    fn take_released(&mut self) -> Option<WorldIngress> {
        let mut ingress = self.released.pop_front()?;
        let next = self.next?;
        match &mut ingress {
            WorldIngress::Event(event) => event.sequence = next,
            WorldIngress::LevelChunk { sequence, .. }
            | WorldIngress::FastTransferBarrier { sequence, .. } => *sequence = next,
        }
        self.next = Some(next.next());
        Some(ingress)
    }
}

/// The session queue seen through a gate for one frame's drain.
pub struct GatedIngress<'a> {
    pub receiver: &'a mut tokio::sync::mpsc::Receiver<WorldIngress>,
    pub gate: &'a mut InboundGate,
    pub holders: &'a mut dyn InboundHolders,
    /// When this frame's events count as received.
    pub now: Instant,
}

impl IngressSource for GatedIngress<'_> {
    /// Looks past at most one session queue of held events, so a drain's deadline still applies.
    fn take(&mut self) -> Option<WorldIngress> {
        for _ in 0..=client_session::WORLD_EVENT_CAPACITY {
            if let Some(ingress) = self.gate.take_released() {
                return Some(ingress);
            }
            if !self.holders.ready() {
                return None;
            }
            let ingress = self.receiver.try_recv().ok()?;
            self.gate.admit(ingress, self.now, self.holders);
        }
        None
    }
}

/// Whether events from before and after `ingress` belong to different worlds.
fn replaces_world(ingress: &WorldIngress) -> bool {
    match ingress {
        WorldIngress::FastTransferBarrier { .. } => true,
        WorldIngress::Event(event) => matches!(event.event, WorldEvent::ChangeDimension(_)),
        WorldIngress::LevelChunk { .. } => false,
    }
}

fn identity(ingress: &WorldIngress) -> (SessionGeneration, FifoSequence) {
    match ingress {
        WorldIngress::Event(event) => (event.session_generation, event.sequence),
        WorldIngress::LevelChunk {
            session_generation,
            sequence,
            ..
        }
        | WorldIngress::FastTransferBarrier {
            session_generation,
            sequence,
            ..
        } => (*session_generation, *sequence),
    }
}

#[cfg(test)]
mod tests;
