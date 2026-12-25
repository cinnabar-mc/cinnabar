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

/// One use on an actor, decided before its transaction is sent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActorUseDecision {
    pub outcome: ActorUseOutcome,
    withdraws_ride: bool, // the class runs the base interaction, which drops the ride offer
}

/// What the server offers for the actor the player looks at, from the local player's synced
/// data. Kept here because a dimension change replaces the local actor but not the offer.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ServerOffer {
    interact_text: bool, // the interact text is non-empty
    ride: bool,          // the actor can be ridden
    odd_values: u64,     // updates skipped for a value of the wrong type
}

impl ServerOffer {
    /// Reads a synced-data update; a value of the wrong type keeps the previous one, is counted
    /// and is logged at powers of two.
    pub(super) fn observe(&mut self, metadata: &[ActorMetadata]) {
        const TEXT: u32 = ActorDataKey::InteractText.wire_value();
        const RIDE: u32 = ActorDataKey::CanRideTarget.wire_value();
        for entry in metadata {
            match (entry.key, &entry.value) {
                (TEXT, ActorMetadataValue::String(text)) => self.interact_text = !text.is_empty(),
                (RIDE, ActorMetadataValue::Byte(ride)) => self.ride = *ride == 1,
                (TEXT | RIDE, _) => {
                    self.odd_values = self.odd_values.saturating_add(1);
                    if self.odd_values.is_power_of_two() {
                        tracing::warn!(
                            key = entry.key,
                            skipped = self.odd_values,
                            "skipping an interaction offer of the wrong type"
                        );
                    }
                }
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
    ) -> ActorUseDecision {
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
        // These classes answer without running the base interaction.
        let answered = match resolver {
            ActorUseResolver::Piglin if !names => Some(false),
            ActorUseResolver::Villager if actor.is_sleeping() => Some(true),
            ActorUseResolver::LeashKnot if self.has_old_leash_knots() => Some(true),
            _ => None,
        };
        let interacts = answered.unwrap_or(names || offer.interact_text);
        let prevents_default = matches!(
            resolver,
            ActorUseResolver::PreventDefault | ActorUseResolver::Villager
        );
        // A fishing rod is used even when the actor interacts.
        let outcome = if interacts && !holds(FISHING_ROD_IDENTIFIER) {
            ActorUseOutcome::Interacts
        } else if prevents_default || offer.ride {
            ActorUseOutcome::Blocked
        } else {
            ActorUseOutcome::UsesItem
        };
        ActorUseDecision {
            outcome,
            withdraws_ride: answered.is_none(),
        }
    }

    /// Commits a sent use: the base interaction forgets the ride offer, as vanilla's does. The
    /// server repeats the offer only when it changes.
    pub fn commit_actor_use(&mut self, sent: ActorUseDecision) {
        if sent.withdraws_ride {
            self.local.server_offer.ride = false;
        }
    }

    /// Runs one client tick with no live actor hovered: the `held` network item's own interact
    /// text replaces the server's. An item that takes the interact button but has no text of
    /// its own leaves the server's in place.
    pub fn refresh_interact_text(&mut self, held: i32) {
        let supplied = self.actors.item_interact_text(held);
        let text = &mut self.local.server_offer.interact_text;
        *text = supplied.is_some_and(|supplied| supplied || *text);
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
