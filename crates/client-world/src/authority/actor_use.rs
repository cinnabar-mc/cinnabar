//! What the client itself decides about a use on an actor, before the server answers.

use super::*;
use assets::facts::{FISHING_ROD_IDENTIFIER, VanillaItem, entity::ActorUseResolver};
use protocol::{ActorMetadata, ActorMetadataValue, VerifiedNetworkItemStack};
use protocol_ids::ActorDataKey;

/// Levels pinned below this version let every use on a leash knot interact.
const LEASH_KNOT_OFFER_VERSION: [u16; 3] = [1, 21, 90];

/// What one use on an actor does with its press.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActorUseOutcome {
    /// The actor's interaction succeeds.
    Interacts,
    /// The actor offers nothing, so the held item is used.
    UsesItem,
    /// The actor offers nothing, but the held item may not be used on it either.
    Blocked,
}

impl ActorUseOutcome {
    /// Whether the held item's own use must skip this press.
    #[must_use]
    pub const fn takes_press(self) -> bool {
        !matches!(self, Self::UsesItem)
    }
}

/// What the server offers for the actor the player looks at, from the local player's synced
/// data. Kept here because a dimension change replaces the local actor but not the offer.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ServerOffer {
    interact_text: bool, // the interact text is non-empty
    ride: bool,          // the actor can be ridden
}

impl ServerOffer {
    /// Reads a synced-data update; a value of the wrong type keeps the previous one.
    pub(super) fn observe(&mut self, metadata: &[ActorMetadata]) {
        const TEXT: u32 = ActorDataKey::InteractText.wire_value();
        const RIDE: u32 = ActorDataKey::CanRideTarget.wire_value();
        for entry in metadata {
            match (entry.key, &entry.value) {
                (TEXT, ActorMetadataValue::String(text)) => self.interact_text = !text.is_empty(),
                (RIDE, ActorMetadataValue::Byte(ride)) => self.ride = *ride == 1,
                _ => {}
            }
        }
    }
}

impl WorldAuthority {
    /// Decides a use on `actor` with `held`. Behavior components play no part: vanilla builds
    /// them only on the server, which offers them through the local player's synced data.
    #[must_use]
    pub fn actor_use(
        &self,
        actor: &ActorSnapshot,
        held: &VerifiedNetworkItemStack,
    ) -> ActorUseOutcome {
        let resolver = actor.entity_fact.actor_use_resolver;
        let offer = self.local.server_offer;
        let item = (!held.is_empty())
            .then(|| self.item_identifier(held.network_id()))
            .flatten();
        let holds = |identifier| item.as_deref() == Some(identifier);
        // The client itself lets a named tag name an actor whose name visibility was synced.
        let names = holds(VanillaItem::NameTag.identifier())
            && actor
                .metadata
                .contains_key(&ActorDataKey::AlwaysShowNameTag.wire_value())
            && protocol::item_custom_name(held.extra_data()).is_some();
        let interacts = names
            || match resolver {
                ActorUseResolver::Piglin => false,
                ActorUseResolver::Villager if actor.is_sleeping() => true,
                ActorUseResolver::LeashKnot if self.has_old_leash_knots() => true,
                _ => offer.interact_text,
            };
        // A fishing rod is used even when the actor interacts.
        if interacts && !holds(FISHING_ROD_IDENTIFIER) {
            return ActorUseOutcome::Interacts;
        }
        let prevents_default = matches!(
            resolver,
            ActorUseResolver::PreventDefault | ActorUseResolver::Villager
        );
        if prevents_default || offer.ride {
            ActorUseOutcome::Blocked
        } else {
            ActorUseOutcome::UsesItem
        }
    }

    /// Forgets the ride offer after a use on an actor was sent, as vanilla does. The server
    /// repeats it only when it changes.
    pub fn withdraw_ride_offer(&mut self) {
        self.local.server_offer.ride = false;
    }

    /// Sets StartGame's base game version, which pins older interaction rules.
    pub fn set_base_game_version(&mut self, version: protocol::BaseGameVersion) {
        self.base_game_version = version;
    }

    /// Whether the level predates the server offering leash-knot interactions.
    fn has_old_leash_knots(&self) -> bool {
        self.base_game_version
            .version()
            .is_some_and(|version| version < LEASH_KNOT_OFFER_VERSION)
    }
}

#[cfg(test)]
mod tests;
