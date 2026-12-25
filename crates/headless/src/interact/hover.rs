//! Reports the hovered actor, which the server answers with the interaction it offers.

use super::{AimScene, aim::Target};
use client_world::WorldAuthority;
use gameplay::{
    entity_hover::{EntityHover, HoverSnapshot, HoveredActor, held_item_key},
    mining::hand_interaction_selection,
};
use protocol::{Packet, PhysicsSendIdentity};

/// What the tick's view hovers, and what the server was last told.
#[derive(Default)]
pub struct Hover {
    sent: EntityHover,
    seen: Option<HoverSnapshot>, // absent while frozen or while the hand awaits transport
}

impl Hover {
    /// Retains what a press on this tick would hit until the tick's input is sent.
    pub(super) fn observe(&mut self, target: Option<Target>, scene: &AimScene<'_>) {
        let player = &scene.items.player;
        self.seen = target
            .filter(|_| hand_interaction_selection(player).is_some())
            .map(|target| HoverSnapshot {
                actor: match target {
                    Target::Actor(hit) => hovered(&hit, scene.world),
                    Target::Block(_) | Target::Miss => None,
                },
                held_item: held_item_key(player.selected_stack(), scene.world),
            });
    }

    /// Drops the retained view, so a frozen tick reports nothing.
    pub(super) fn suspend(&mut self) {
        self.seen = None;
    }

    /// Reports a changed hover ahead of the tick's input. With nothing hovered the held item
    /// sets the interact text.
    pub fn send_tick<E>(
        &mut self,
        identity: PhysicsSendIdentity,
        world: &mut WorldAuthority,
        send: impl FnMut(Packet) -> Result<(), E>,
    ) -> Result<(), E> {
        let Some(mut seen) = self.seen else {
            return Ok(());
        };
        // An input sent late may name an actor that has since despawned.
        seen.actor = seen.actor.filter(|actor| {
            world.actor_lifetime(actor.identity.runtime_id) == Some(actor.identity)
        });
        self.sent
            .send_tick(identity.session_generation, identity.tick.get(), seen, send)?;
        if seen.actor.is_none() {
            world.refresh_interact_text(seen.held_item.0);
        }
        Ok(())
    }
}

/// The picked actor as a hover report names it.
fn hovered(hit: &gameplay::melee::ActorHit, world: &WorldAuthority) -> Option<HoveredActor> {
    let actor = world.actor(hit.runtime_id)?;
    Some(HoveredActor {
        unique_id: actor.unique_id,
        identity: world.actor_lifetime(hit.runtime_id)?,
        point: hit.point,
        metadata_revision: actor.metadata_revision,
    })
}
