use super::*;
use client_session::SequencedWorldEvent;
use std::time::Duration;

const MOD: u64 = 7;
const OTHER: u64 = 8;

/// Holds the latency probes each holder names and releases `releases` first when it names one.
#[derive(Default)]
struct Script {
    holds: Vec<(u64, Vec<u64>)>,
    releases: Vec<(u64, u64)>,
    stalled: bool,
    capacity: Option<usize>,
}

impl InboundHolders for Script {
    fn ready(&self) -> bool {
        !self.stalled
    }

    fn capacity(&self) -> usize {
        self.capacity.unwrap_or(usize::MAX)
    }

    fn offer(&mut self, event: &WorldIngress, gate: &mut InboundGate) -> Vec<u64> {
        let Some(probe) = probe(event) else {
            return Vec::new();
        };
        for (holder, at) in &self.releases {
            if *at == probe {
                gate.release(*holder, None);
            }
        }
        self.holds
            .iter()
            .filter(|(_, probes)| probes.contains(&probe))
            .map(|(holder, _)| *holder)
            .collect()
    }
}

fn holding(probes: &[u64]) -> Script {
    Script {
        holds: vec![(MOD, probes.to_vec())],
        ..Script::default()
    }
}

fn wrap(session: u64, sequence: u64, event: WorldEvent) -> WorldIngress {
    WorldIngress::Event(SequencedWorldEvent {
        session_generation: SessionGeneration::new(session),
        sequence: FifoSequence::new(sequence),
        event,
    })
}

fn probe(ingress: &WorldIngress) -> Option<u64> {
    match ingress {
        WorldIngress::Event(event) => match event.event {
            WorldEvent::NetworkStackLatency(probe) => Some(probe),
            _ => None,
        },
        _ => None,
    }
}

/// A session queue carrying one probe per sequence, named after it.
struct Session {
    sender: tokio::sync::mpsc::Sender<WorldIngress>,
    receiver: tokio::sync::mpsc::Receiver<WorldIngress>,
    gate: InboundGate,
    start: Instant,
}

impl Session {
    fn new() -> Self {
        let (sender, receiver) = tokio::sync::mpsc::channel(client_session::WORLD_EVENT_CAPACITY);
        Self {
            sender,
            receiver,
            gate: InboundGate::default(),
            start: Instant::now(),
        }
    }

    fn probes(&self, sequences: impl IntoIterator<Item = u64>) {
        for sequence in sequences {
            let event = WorldEvent::NetworkStackLatency(sequence);
            self.sender.try_send(wrap(1, sequence, event)).unwrap();
        }
    }

    fn at(&self, millis: u64) -> Instant {
        self.start + Duration::from_millis(millis)
    }

    /// Everything one frame delivers, as (delivered sequence, probe).
    fn drain(&mut self, holders: &mut Script, now: Instant) -> Vec<(u64, Option<u64>)> {
        let mut source = GatedIngress {
            receiver: &mut self.receiver,
            gate: &mut self.gate,
            holders,
            now,
        };
        std::iter::from_fn(|| source.take())
            .map(|ingress| (ingress.identity().1, probe(&ingress)))
            .collect()
    }
}

#[test]
fn events_pass_unchanged_without_holders() {
    let mut session = Session::new();
    session.probes(5..8);
    let now = session.at(0);
    assert_eq!(
        session.drain(&mut Script::default(), now),
        [(5, Some(5)), (6, Some(6)), (7, Some(7))]
    );
    assert!(session.gate.is_empty());
}

#[test]
fn passing_events_overtake_held_ones_in_one_dense_sequence() {
    let mut session = Session::new();
    session.probes(1..=4);
    let now = session.at(0);
    assert_eq!(
        session.drain(&mut holding(&[2, 3]), now),
        [(1, Some(1)), (2, Some(4))]
    );
    assert_eq!(session.gate.held_by(MOD), 2);
    session.gate.release(MOD, None);
    session.probes([5]);
    assert_eq!(
        session.drain(&mut Script::default(), now),
        [(3, Some(2)), (4, Some(3)), (5, Some(5))]
    );
}

#[test]
fn release_by_arrival_keeps_later_events() {
    let mut session = Session::new();
    let mut script = holding(&[1, 2]);
    session.probes([1]);
    let (first, second) = (session.at(0), session.at(50));
    session.drain(&mut script, first);
    session.probes([2]);
    session.drain(&mut script, second);
    assert_eq!(session.gate.oldest(MOD), Some(first));
    session.gate.release(MOD, Some(session.at(49)));
    assert_eq!(session.drain(&mut script, second), [(1, Some(1))]);
    assert_eq!(session.gate.oldest(MOD), Some(second));
}

#[test]
fn a_release_during_an_offer_precedes_the_offered_event() {
    let mut session = Session::new();
    session.probes(1..=3);
    let mut script = holding(&[1, 2]);
    script.releases = vec![(MOD, 3)];
    let now = session.at(0);
    assert_eq!(
        session.drain(&mut script, now),
        [(1, Some(1)), (2, Some(2)), (3, Some(3))]
    );
}

#[test]
fn an_event_waits_for_every_holder() {
    let mut session = Session::new();
    session.probes([1]);
    let mut script = Script {
        holds: vec![(MOD, vec![1]), (OTHER, vec![1])],
        ..Script::default()
    };
    let now = session.at(0);
    assert!(session.drain(&mut script, now).is_empty());
    session.gate.release(MOD, None);
    assert!(session.drain(&mut script, now).is_empty());
    session.gate.retain(|holder| holder != OTHER);
    assert_eq!(session.drain(&mut script, now), [(1, Some(1))]);
}

#[test]
fn dimension_changes_and_transfers_release_everything_first() {
    let change = WorldEvent::ChangeDimension(protocol::ChangeDimensionEvent {
        dimension: 1,
        position: [0.; 3],
        respawn: false,
        loading_screen_id: None,
    });
    let barrier = WorldIngress::FastTransferBarrier {
        session_generation: SessionGeneration::new(1),
        sequence: FifoSequence::new(3),
        action_sequence: 1,
    };
    for boundary in [wrap(1, 3, change), barrier] {
        let mut session = Session::new();
        session.probes([1, 2]);
        session.sender.try_send(boundary).unwrap();
        let now = session.at(0);
        assert_eq!(
            session.drain(&mut holding(&[1, 2]), now),
            [(1, Some(1)), (2, Some(2)), (3, None)]
        );
    }
}

#[test]
fn a_new_session_discards_held_events_and_restarts_numbering() {
    let mut session = Session::new();
    session.probes([4]);
    let now = session.at(0);
    assert!(session.drain(&mut holding(&[4]), now).is_empty());
    let next = wrap(2, 1, WorldEvent::NetworkStackLatency(9));
    session.sender.try_send(next).unwrap();
    assert_eq!(session.drain(&mut holding(&[4]), now), [(1, Some(9))]);
    assert!(session.gate.is_empty());
}

#[test]
fn undecided_events_stay_in_the_session_queue() {
    let mut session = Session::new();
    session.probes([1]);
    let now = session.at(0);
    let mut stalled = Script {
        stalled: true,
        ..Script::default()
    };
    assert!(session.drain(&mut stalled, now).is_empty());
    assert!(session.gate.is_empty());
    assert_eq!(session.drain(&mut Script::default(), now), [(1, Some(1))]);
}

#[test]
fn an_overfull_gate_releases_everything_in_order() {
    let mut session = Session::new();
    session.probes(1..=3);
    let mut script = holding(&[1, 2, 3]);
    script.capacity = Some(2);
    let now = session.at(0);
    assert_eq!(
        session.drain(&mut script, now),
        [(1, Some(1)), (2, Some(2)), (3, Some(3))]
    );
    assert!(!session.gate.holding());
}
