//! Tick-time hover reports.
use gameplay::entity_hover::{EntityHover, HoverSnapshot, HoveredActor};
use protocol::PhysicsSendIdentity;
use session_world::ClientWorld;

#[derive(Clone, Copy)]
pub(super) struct HoverReport {
    pub(super) first_tick: u64,
    pub(super) snapshot: HoverSnapshot,
    pub(super) capture: Option<protocol::capture::PickState>,
}

#[derive(Default)]
pub(crate) struct HoverSender {
    admitted: EntityHover,
    last: Option<PhysicsSendIdentity>,
    pending: Option<(PhysicsSendIdentity, HoverReport)>,
}

impl HoverSender {
    /// Reports what the tick hovered, and returns it. A restored input owns its original pick
    /// even if a newer frame has already published.
    pub(crate) fn send_tick<E>(
        &mut self,
        identity: PhysicsSendIdentity,
        target: Option<&super::MeleeTarget>,
        world: &ClientWorld,
        mut send: impl FnMut(protocol::Packet) -> Result<(), E>,
    ) -> Result<Option<HoverSnapshot>, E> {
        let tick = identity.tick.get();
        // A correction replayed a tick whose hover was admitted from geometry it retired.
        if self.last.is_some_and(|last| {
            tick <= last.tick.get() && last.reanchor_epoch != identity.reanchor_epoch
        }) {
            self.admitted = EntityHover::default();
        }
        // A despawn retires the saved pick, so the retry reports the current one.
        let retry = self.pending.take().filter(|(old, report)| {
            *old == identity && report.snapshot.actor.is_none_or(|actor| live(world, actor))
        });
        let Some(report) = retry
            .map(|(_, report)| report)
            .or_else(|| target?.hover.filter(|report| tick >= report.first_tick))
        else {
            return Ok(None);
        };
        self.admitted
            .send_tick(
                identity.session_generation,
                tick,
                report.snapshot,
                |mut packet| {
                    if let Some(state) = report.capture {
                        packet.capture_pick(state);
                    }
                    send(packet)
                },
            )
            .inspect(|_| self.last = Some(identity))
            .inspect_err(|_| self.pending = Some((identity, report)))
            .map(|()| Some(report.snapshot))
    }
}

/// A new spawn can reuse both actor IDs before the queue drains.
fn live(world: &ClientWorld, actor: HoveredActor) -> bool {
    world.stream().is_some_and(|stream| {
        let world = stream.authority();
        let id = actor.identity.runtime_id;
        world.actor_lifetime(id) == Some(actor.identity)
            && world
                .actor(id)
                .is_some_and(|current| current.unique_id == actor.unique_id && !current.status.dead)
    })
}
