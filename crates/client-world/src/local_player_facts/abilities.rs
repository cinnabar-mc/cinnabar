//! Session-bound ability layers: the latest accepted update with any later game-mode
//! assignments applied, never an effective permission resolver.
use protocol::{AbilitiesUpdate, AbilityLayersEvidence, PlayerGameMode};

use crate::game_mode_capabilities::assign_mode_layers;

use super::LocalPlayerFacts;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Binding {
    session: u64,
    stream: u64,
    actor_unique_id: i64,
}

#[derive(Clone, Debug, Default)]
pub(super) struct LocalAbilities {
    binding: Option<Binding>,
    sequence: Option<u64>,
    update: Option<AbilitiesUpdate>,
}

impl LocalPlayerFacts {
    /// Retires evidence and its admission binding. A drain cannot re-arm it.
    pub fn clear_local_abilities(&mut self) {
        self.local_abilities = LocalAbilities::default();
    }

    /// Accepted fatal-free bootstrap tail only; no received evidence is invented.
    pub fn bind_local_abilities(
        &mut self,
        session: u64,
        stream: u64,
        actor_unique_id: i64,
        setup_succeeded: bool,
    ) {
        if self.session_id() == session && setup_succeeded {
            self.local_abilities = LocalAbilities {
                binding: Some(Binding {
                    session,
                    stream,
                    actor_unique_id,
                }),
                ..Default::default()
            };
        }
    }

    /// Missing, failed or replaced streams retire evidence, without minting a new binding.
    pub fn synchronize_local_abilities(&mut self, session: u64, stream: Option<u64>) {
        if !self.local_abilities_synchronized(session, stream) {
            self.clear_local_abilities();
        }
    }

    /// Whether [`Self::synchronize_local_abilities`] with these arguments would change nothing.
    pub fn local_abilities_synchronized(&self, session: u64, stream: Option<u64>) -> bool {
        self.local_abilities
            .binding
            .is_none_or(|binding| binding.session == session && Some(binding.stream) == stream)
    }

    /// Retains only newer evidence matching the accepted session, stream and actor. Whether it
    /// changed any fact besides the arrival sequence.
    pub fn apply_local_abilities(
        &mut self,
        session: u64,
        stream: u64,
        sequence: u64,
        update: AbilitiesUpdate,
    ) -> bool {
        let Some(binding) = self.local_abilities.binding else {
            return false;
        };
        if self.session_id() != session
            || binding.session != session
            || binding.stream != stream
            || binding.actor_unique_id != update.actor_unique_id
            || self
                .local_abilities
                .sequence
                .is_some_and(|old| sequence <= old)
        {
            return false;
        }
        let mut instabuild = self.instabuild.clone();
        instabuild.replace(&update.layers);
        let changed =
            instabuild != self.instabuild || self.local_abilities.update.as_ref() != Some(&update);
        self.instabuild = instabuild;
        self.local_abilities.sequence = Some(sequence);
        self.local_abilities.update = Some(update);
        changed
    }

    /// Rewrites the retained layers for a committed game mode; a later accepted update
    /// replaces the result. Unknown and unavailable evidence stay as they are.
    pub(super) fn assign_mode_to_local_abilities(&mut self, mode: PlayerGameMode) {
        if let Some(update) = &mut self.local_abilities.update
            && let AbilityLayersEvidence::Received(layers) = &update.layers
        {
            update.layers =
                AbilityLayersEvidence::Received(assign_mode_layers(layers, mode).into());
        }
    }

    /// None means unknown. Received-empty and unavailable remain distinct evidence, and
    /// received layers include game-mode assignments made since the update arrived.
    pub fn local_abilities(&self) -> Option<&AbilitiesUpdate> {
        self.local_abilities.update.as_ref()
    }

    /// Arrival sequence of the retained update; it advances even when the values repeat.
    pub const fn local_abilities_sequence(&self) -> Option<u64> {
        self.local_abilities.sequence
    }
}
