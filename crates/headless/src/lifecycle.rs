//! Death, respawn and dimension-change handshakes between committed controls and movement.

use crate::motion::Motion;
use anyhow::Result;
use client_session::{NetworkHandle, PacketSendError};
use client_world::{CommittedControlEvent, DimensionTransfer};
use gameplay::{item_use::ItemUseRuntime, respawn::RespawnLifecycle};
use protocol::ChangeDimensionEvent;
use std::time::Duration;

#[derive(Default)]
pub struct Lifecycle {
    transfer: DimensionTransfer,
    respawn: RespawnLifecycle,
    /// A death whose respawn request is not queued yet.
    request_due: bool,
}

/// Turns a full queue into `None`: its packet stays owed until the next attempt.
fn admitted<T>(sent: Result<T, PacketSendError>) -> Result<Option<T>> {
    match sent {
        Ok(value) => Ok(Some(value)),
        Err(PacketSendError::Full(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

impl Lifecycle {
    /// Whether a dimension change still freezes the player.
    pub fn transferring(&self) -> bool {
        self.transfer.active()
    }

    /// Whether death or an unfinished respawn withholds movement from the server.
    pub fn input_held(&self) -> bool {
        self.respawn.input_held()
    }

    /// Advances the handshakes for `control`, returning whether movement must skip it.
    pub fn consume(
        &mut self,
        control: &CommittedControlEvent,
        actor: u64,
        now: Duration,
        motion: &mut Motion,
        item_use: &mut ItemUseRuntime,
    ) -> bool {
        let session = motion.ticker.session_generation();
        if let CommittedControlEvent::DimensionChangeAck {
            dimension_epoch, ..
        } = control
        {
            self.transfer.acknowledge(*dimension_epoch);
            return true;
        }
        let nonspatial = self.respawn.consume_nonspatial_phase(
            session,
            control,
            actor,
            &mut motion.ticker,
            &mut motion.physics,
            Some(item_use),
        );
        match control {
            // There is no death screen to click, so the request follows at once.
            CommittedControlEvent::LocalDeath { .. } => self.request_due = true,
            CommittedControlEvent::Respawn { .. } if !nonspatial => self.request_due = false,
            CommittedControlEvent::ChangeDimension {
                sequence,
                change,
                resolved,
            } => self.transfer.begin(
                session,
                *sequence,
                ChangeDimensionEvent {
                    position: resolved.position,
                    ..*change
                },
                actor,
                !self.respawn.awaiting_respawn(),
                now,
            ),
            // No step left here: acknowledgements and nonspatial respawns were handled above, and
            // the caller hands the rest to `Motion::apply`.
            CommittedControlEvent::ClientInputLocks { .. }
            | CommittedControlEvent::NetworkStackLatency { .. }
            | CommittedControlEvent::TransactionRequest { .. }
            | CommittedControlEvent::LocalMovementEffect { .. }
            | CommittedControlEvent::LocalGameMode { .. }
            | CommittedControlEvent::LocalMovementFlags { .. }
            | CommittedControlEvent::LocalMovementSpeed { .. }
            | CommittedControlEvent::MovePlayer { .. }
            | CommittedControlEvent::PlayerMovementCorrection { .. }
            | CommittedControlEvent::VehicleMovementCorrection { .. }
            | CommittedControlEvent::LocalActorMotion { .. }
            | CommittedControlEvent::LocalActorMove { .. }
            | CommittedControlEvent::LocalMovementBoost { .. }
            | CommittedControlEvent::LocalHurt { .. }
            | CommittedControlEvent::PlayerListChanged { .. }
            | CommittedControlEvent::DimensionChangeAck { .. }
            | CommittedControlEvent::Respawn { .. }
            | CommittedControlEvent::SetTime { .. }
            | CommittedControlEvent::WorldClocks { .. }
            | CommittedControlEvent::DaylightCycle { .. }
            | CommittedControlEvent::WeatherCycle { .. }
            | CommittedControlEvent::Weather { .. } => {}
        }
        nonspatial
    }

    /// Queues what the handshakes owe the server, at most one dimension step per tick.
    pub fn advance(
        &mut self,
        actor: u64,
        now: Duration,
        destination_ready: bool,
        net: &NetworkHandle<usize>,
    ) -> Result<()> {
        if self.request_due {
            let request = protocol::respawn_request_packet(actor);
            self.request_due = admitted(net.send_dimension_packet(request))?.is_none();
        }
        self.complete_respawn(net)?;
        let send = |packet| net.send_dimension_packet(packet);
        // Nothing is drawn, so decoded terrain is all the presentation there is.
        if destination_ready {
            admitted(self.transfer.finish_presentation(send))?;
        }
        admitted(self.transfer.queue_switch(now, destination_ready, send))?;
        Ok(())
    }

    /// Sends the completion a respawn owes. Until it returns true, the caller must leave later
    /// events unread so none overtakes it.
    pub fn complete_respawn(&mut self, net: &NetworkHandle<usize>) -> Result<bool> {
        let sent = self
            .respawn
            .queue_completion(|packet| net.send_dimension_packet(packet));
        Ok(admitted(sent)?.is_some())
    }
}
