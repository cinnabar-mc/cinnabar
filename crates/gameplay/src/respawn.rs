//! Searching withholds input; each ready control completes its own handshake.

use crate::{
    item_use::ItemUseRuntime,
    movement::{LocalPhysicsController, MovementTicker},
};
use client_world::CommittedControlEvent;
use protocol::Packet;

/// Where the local player's respawn handshake stands.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum RespawnPhase {
    /// No respawn is in progress.
    #[default]
    Settled,
    /// A committed death or searching respawn waits for its ready control.
    Searching,
    /// A ready control applied; the server is still owed this actor's completion.
    Completing { actor: u64 },
}

/// Holds the local player's input from death until the server hears it has respawned.
#[derive(Debug, Default)]
pub struct RespawnLifecycle {
    session: Option<u64>,
    last_sequence: Option<u64>,
    pending_control_sequence: Option<u64>,
    phase: RespawnPhase,
}

impl RespawnLifecycle {
    /// Drops a respawn that belongs to any session but `session`.
    pub fn synchronize_session(&mut self, session: Option<u64>) {
        if self.session != session {
            *self = Self {
                session,
                ..Self::default()
            };
        }
    }

    /// Whether a committed death or searching respawn still waits for its ready phase.
    #[must_use]
    pub const fn awaiting_respawn(&self) -> bool {
        matches!(self.phase, RespawnPhase::Searching)
    }

    /// Input remains withheld until the native completion precedes it in the queue.
    #[must_use]
    pub fn input_held(&self) -> bool {
        self.phase != RespawnPhase::Settled
            || self
                .pending_control_sequence
                .is_some_and(|pending| self.last_sequence.is_none_or(|consumed| consumed < pending))
    }

    /// Withholds fresh gameplay while committed death or respawn phases await older controls.
    pub fn retain_committed_input_hold(&mut self, controls: &[CommittedControlEvent]) {
        for control in controls {
            let sequence = match control {
                CommittedControlEvent::LocalDeath { sequence } => sequence,
                CommittedControlEvent::Respawn {
                    sequence, respawn, ..
                } if respawn.searching_for_spawn() || respawn.ready_to_spawn() => sequence,
                _ => continue,
            };
            self.pending_control_sequence = Some(
                self.pending_control_sequence
                    .map_or(*sequence, |pending| pending.max(*sequence)),
            );
        }
    }

    /// Applies ordered death and respawn readiness before spatial reconciliation, returning
    /// whether the control needs none.
    pub fn consume_nonspatial_phase(
        &mut self,
        session: u64,
        control: &CommittedControlEvent,
        local_actor: u64,
        movement: &mut MovementTicker,
        physics: &mut LocalPhysicsController,
        item_use: Option<&mut ItemUseRuntime>,
    ) -> bool {
        let (sequence, respawn) = match control {
            CommittedControlEvent::LocalDeath { sequence } => (sequence, None),
            CommittedControlEvent::Respawn {
                sequence, respawn, ..
            } => (sequence, Some(respawn)),
            _ => return false,
        };
        self.synchronize_session(Some(session));
        if self.last_sequence.is_some_and(|last| *sequence <= last) {
            return true;
        }
        self.last_sequence = Some(*sequence);
        if respawn.is_none_or(|respawn| respawn.searching_for_spawn()) {
            self.begin_search(movement, physics, item_use);
            if let Some(respawn) = respawn {
                log_respawn(*respawn);
            }
            return true;
        }
        if !respawn.is_some_and(|respawn| respawn.ready_to_spawn()) {
            return true;
        }
        if let Some(item_use) = item_use {
            item_use.cancel_for_respawn();
        }
        self.phase = RespawnPhase::Completing { actor: local_actor };
        false
    }

    /// Starts the death input hold once, discarding actions from the previous life.
    fn begin_search(
        &mut self,
        movement: &mut MovementTicker,
        physics: &mut LocalPhysicsController,
        item_use: Option<&mut ItemUseRuntime>,
    ) {
        if self.phase != RespawnPhase::Searching {
            movement.begin_respawn_search(physics);
            if let Some(item_use) = item_use {
                item_use.cancel_for_respawn();
            }
        }
        self.phase = RespawnPhase::Searching;
    }

    /// Sends the completion a ready control owes; a refused packet leaves it owed.
    pub fn queue_completion<E>(
        &mut self,
        send: impl FnOnce(Packet) -> Result<(), E>,
    ) -> Result<(), E> {
        if let RespawnPhase::Completing { actor } = self.phase {
            send(protocol::respawn_ready_packet(actor))?;
            self.phase = RespawnPhase::Settled;
        }
        Ok(())
    }
}

/// Records a committed respawn phase as it takes effect.
pub fn log_respawn(respawn: protocol::RespawnEvent) {
    tracing::info!(
        state = respawn.state,
        runtime_entity_id = respawn.runtime_entity_id,
        position = ?respawn.position,
        "applying committed Respawn"
    );
}

#[cfg(test)]
mod tests;
