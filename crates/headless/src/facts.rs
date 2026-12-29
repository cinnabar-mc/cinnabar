//! Commits server-written player facts into the state gameplay reads.

use crate::items::Items;
use client_world::{CommittedUiEvent, LocalPlayerStat};
use protocol::{ActorAttribute, HudEvent, UiEvent};
use protocol_ids::Attribute;

/// The full health bar SetHealth assumes until an attribute states another maximum.
const DEFAULT_MAX_HEALTH: f32 = 20.;

impl Items {
    /// Applies one committed event for `session`; those only a renderer would consume do nothing.
    ///
    /// Mounts stay out: riding is not simulated, so movement must not follow a seat.
    pub fn commit(&mut self, session: u64, event: CommittedUiEvent) {
        let facts = &mut self.player.facts;
        match event {
            CommittedUiEvent::LocalAbilities {
                sequence,
                stream_identity,
                event,
            } => {
                facts.apply_local_abilities(session, stream_identity, sequence, event);
            }
            CommittedUiEvent::Ui {
                event: UiEvent::GameMode(event),
                ..
            } => {
                facts.apply_game_mode_update(event.update);
            }
            CommittedUiEvent::Ui {
                event: UiEvent::DefaultGameMode(event),
                ..
            } => {
                facts.apply_default_game_mode_update(event.update);
            }
            CommittedUiEvent::Ui {
                event: UiEvent::Hud(HudEvent::Health { health }),
                ..
            } if health >= 0 => {
                let current = health as f32;
                self.health = Some([current, current.max(DEFAULT_MAX_HEALTH)]);
            }
            CommittedUiEvent::LocalAttributes { attributes, .. } => self.attributes(&attributes),
            CommittedUiEvent::LocalSpawn { health, .. } => self.attributes(&health),
            _ => {}
        }
    }

    /// Keeps health and hunger; an out-of-range attribute leaves the previous value.
    fn attributes(&mut self, attributes: &[ActorAttribute]) {
        for attribute in attributes {
            if attribute.name.as_ref() == Attribute::Health.wire_name() {
                if LocalPlayerStat::from_attribute(attribute).is_some() {
                    self.health = Some([attribute.current, attribute.max]);
                }
            } else if attribute.name.as_ref() == Attribute::PlayerHunger.wire_name() {
                self.player.facts.apply_hunger_attribute(attribute);
            }
        }
    }
}
