//! Offers decoded server events to granted inbound handlers and applies their holds.
use client_extensions::modding::multi::ModHosts;
use client_runtime::inbound_gate::{InboundGate, InboundHolders};
use client_session::WorldIngress;
use mod_host::{InboundContext, InboundExpiry, InboundKind, InboundMovement};
use protocol::{ActorEvent, UiEvent, WorldEvent};
use std::time::Duration;
use web_time::Instant;

/// The running mods as one frame's inbound holders; none decides nothing.
pub(crate) struct ModInbound<'a>(Option<&'a mut ModHosts>);

impl<'a> ModInbound<'a> {
    /// Releases what expired, was given back, or belongs to a mod that stopped holding.
    pub(crate) fn begin(
        mods: Option<&'a mut super::ModRuntime>,
        gate: &mut InboundGate,
        now: Instant,
    ) -> Self {
        let hosts = mods
            .filter(|mods| !mods.suspended)
            .map(|mods| &mut mods.hosts);
        let Some(hosts) = hosts else {
            gate.retain(|_| false);
            return Self(None);
        };
        gate.retain(|holder| {
            (0..hosts.host_count()).any(|index| {
                let host = hosts.host(index);
                host.frame_owner().get() == holder && host.inbound_holding().is_some()
            })
        });
        for host in hosts.iter_mut() {
            let holder = host.frame_owner().get();
            if host.take_inbound_release() {
                gate.release(holder, None);
            }
            let Some(holding) = host.inbound_holding() else {
                continue;
            };
            let delay = Duration::from_millis(u64::from(holding.delay_ms));
            let Some(expired) = now.checked_sub(delay) else {
                continue;
            };
            match holding.expiry {
                InboundExpiry::Each => gate.release(holder, Some(expired)),
                InboundExpiry::All if gate.oldest(holder).is_some_and(|at| at <= expired) => {
                    gate.release(holder, None);
                }
                InboundExpiry::All => {}
            }
        }
        Self(Some(hosts))
    }

    /// Reports each mod's remaining holds to its next frame callback.
    pub(crate) fn finish(self, gate: &InboundGate) {
        for host in self.0.into_iter().flat_map(ModHosts::iter_mut) {
            host.observe_inbound_held(held(gate, host.frame_owner().get()));
        }
    }
}

impl InboundHolders for ModInbound<'_> {
    fn ready(&self) -> bool {
        self.0.as_ref().is_none_or(|hosts| hosts.admits_inbound())
    }

    fn capacity(&self) -> usize {
        mod_api::MAX_HELD_INBOUND_EVENTS
    }

    fn offer(&mut self, event: &WorldIngress, gate: &mut InboundGate) -> Vec<u64> {
        let Some(hosts) = self.0.as_deref_mut() else {
            return Vec::new();
        };
        let mut holders = Vec::new();
        for index in 0..hosts.host_count() {
            if hosts.host(index).inbound_holding().is_none() {
                continue;
            }
            let holder = hosts.host(index).frame_owner().get();
            let Some(decision) = hosts.handle_inbound(index, context(event, held(gate, holder)))
            else {
                gate.release(holder, None);
                continue;
            };
            if decision.release {
                gate.release(holder, None);
            }
            if decision.hold {
                holders.push(holder);
            }
        }
        holders
    }
}

fn held(gate: &InboundGate, holder: u64) -> u32 {
    u32::try_from(gate.held_by(holder)).unwrap_or(u32::MAX)
}

/// The facts a handler decides from; the instance supplies its own clock and actor view.
fn context(ingress: &WorldIngress, held: u32) -> InboundContext {
    let (kind, actor, movement) = match ingress {
        WorldIngress::Event(event) => facts(&event.event),
        WorldIngress::LevelChunk { .. } => (InboundKind::Terrain, None, None),
        WorldIngress::FastTransferBarrier { .. } => (InboundKind::Other, None, None),
    };
    InboundContext {
        kind,
        actor,
        movement,
        presented: None,
        elapsed_ms: 0,
        held,
        hold: false,
        release: false,
    }
}

fn facts(event: &WorldEvent) -> (InboundKind, Option<u64>, Option<InboundMovement>) {
    let state = |actor| (InboundKind::ActorState, Some(actor), None);
    let moved = |actor, [x, y, z]: [Option<f32>; 3], yaw| {
        let movement = InboundMovement { x, y, z, yaw };
        (InboundKind::ActorMove, Some(actor), Some(movement))
    };
    match event {
        WorldEvent::MovePlayer(event) => {
            moved(event.runtime_id, event.position.map(Some), Some(event.yaw))
        }
        WorldEvent::Actor(ActorEvent::Move(event)) => {
            moved(event.runtime_id, event.position, event.yaw)
        }
        WorldEvent::Actor(ActorEvent::Metadata(event)) => state(event.runtime_id),
        WorldEvent::Actor(ActorEvent::Attributes(event)) => state(event.runtime_id),
        WorldEvent::ActorMotion(event) => state(event.actor_runtime_id),
        WorldEvent::ActorEffect(event) => state(event.actor_runtime_id),
        WorldEvent::PlayerMovementCorrection(_) | WorldEvent::MovementEffect(_) => {
            (InboundKind::PlayerControl, None, None)
        }
        WorldEvent::NetworkStackLatency(_) => (InboundKind::Latency, None, None),
        WorldEvent::LevelChunk(_)
        | WorldEvent::SubChunks(_)
        | WorldEvent::BlockUpdates(_)
        | WorldEvent::SyncedBlockUpdates(_) => (InboundKind::Terrain, None, None),
        WorldEvent::Abilities(_)
        | WorldEvent::Ui(UiEvent::GameMode(_) | UiEvent::PlayerGameMode { .. }) => {
            (InboundKind::Abilities, None, None)
        }
        _ => (InboundKind::Other, None, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_report_their_kind_actor_and_carried_coordinates() {
        let event = protocol::ActorMoveEvent {
            dimension: 0,
            runtime_id: 9,
            position: [Some(1.), None, Some(3.)],
            position_origin: protocol::ActorPositionOrigin::NetworkOffset,
            pitch: None,
            yaw: Some(90.),
            head_yaw: None,
            on_ground: None,
            teleported: false,
            force_local_move: false,
            player_mode: None,
            source_tick: None,
            interpolation: Default::default(),
        };
        let (kind, actor, movement) = facts(&WorldEvent::Actor(ActorEvent::Move(event)));
        assert_eq!((kind, actor), (InboundKind::ActorMove, Some(9)));
        let movement = movement.unwrap();
        assert_eq!(
            (movement.x, movement.y, movement.z, movement.yaw),
            (Some(1.), None, Some(3.), Some(90.))
        );
        let motion = protocol::ActorMotionEvent {
            actor_runtime_id: 4,
            motion: [0.; 3],
            tick: 0,
        };
        let (kind, actor, movement) = facts(&WorldEvent::ActorMotion(motion));
        assert_eq!((kind, actor), (InboundKind::ActorState, Some(4)));
        assert!(movement.is_none());
        assert_eq!(
            facts(&WorldEvent::NetworkStackLatency(1)).0,
            InboundKind::Latency
        );
        assert_eq!(
            facts(&WorldEvent::ChunkRadiusUpdated(8)).0,
            InboundKind::Other
        );
    }
}
