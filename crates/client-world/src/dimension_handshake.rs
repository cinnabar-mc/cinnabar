//! Loading-screen reports and acknowledgements a dimension change owes the server.

use protocol::{ChangeDimensionEvent, LoadingScreenPhase, Packet};
use std::time::Duration;

const SERVER_ACK_TIMEOUT: Duration = Duration::from_secs(10);

/// The client side of a dimension change: which report or acknowledgement the server is owed
/// next. Senders keep their own error type; a refused packet leaves its step pending.
#[derive(Debug, Default)]
pub struct DimensionTransfer {
    active: Option<PendingTransfer>,
    screen: Option<LoadingScreen>,
}

/// Retains the reported screen while dimension requests replace one another.
#[derive(Debug)]
struct LoadingScreen {
    id: Option<u32>,
}

/// The next step a transfer owes. Steps only advance, at most one per update.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TransferPhase {
    /// The server may acknowledge before the start report is accepted.
    AnnounceStart { server_acknowledged: bool },
    /// Ends on acknowledgement or `SERVER_ACK_TIMEOUT`.
    AwaitServerAck,
    /// Dimension-done is owed once destination terrain is ready.
    AwaitTerrain,
    /// Dimension-done is queued; the screen ends once the destination is presented.
    AwaitPresentation,
}

#[derive(Debug)]
struct PendingTransfer {
    session: u64,
    epoch: u64,
    change: ChangeDimensionEvent,
    actor: u64,
    started_at: Duration,
    phase: TransferPhase,
    presentation_pending: bool, // One-shot reset taken by the next published frame in any phase.
    /// Vanilla shows and reports a dimension loading screen only for a living player, so a
    /// respawn into another dimension sends no loading-screen packets the server never expects.
    reports_loading_screen: bool,
    last_wait_log: Duration,
}

impl DimensionTransfer {
    /// Starts the handshake for `change`, replacing one still in progress.
    pub fn begin(
        &mut self,
        session: u64,
        epoch: u64,
        change: ChangeDimensionEvent,
        actor: u64,
        local_player_alive: bool,
        now: Duration,
    ) {
        tracing::debug!(session, epoch, dimension = change.dimension, loading_screen_id = ?change.loading_screen_id, "dimension transfer started");
        if self
            .active
            .as_ref()
            .is_none_or(|pending| pending.session != session || pending.actor != actor)
        {
            self.screen = None;
        }
        self.active = Some(PendingTransfer {
            session,
            epoch,
            change,
            actor,
            started_at: now,
            phase: TransferPhase::AnnounceStart {
                server_acknowledged: false,
            },
            presentation_pending: true,
            reports_loading_screen: local_player_alive,
            last_wait_log: now,
        });
    }

    /// Records the server's acknowledgement of the transfer committed at `epoch`.
    pub fn acknowledge(&mut self, epoch: u64) {
        let Some(pending) = self
            .active
            .as_mut()
            .filter(|pending| pending.epoch == epoch)
        else {
            return;
        };
        pending.phase = match pending.phase {
            TransferPhase::AnnounceStart {
                server_acknowledged: false,
            } => TransferPhase::AnnounceStart {
                server_acknowledged: true,
            },
            TransferPhase::AwaitServerAck => TransferPhase::AwaitTerrain,
            TransferPhase::AnnounceStart {
                server_acknowledged: true,
            }
            | TransferPhase::AwaitTerrain
            | TransferPhase::AwaitPresentation => return,
        };
        tracing::debug!(epoch, "dimension server acknowledgement received");
    }

    /// Drops a transfer that belongs to any session but `session`.
    pub fn synchronize_session(&mut self, session: Option<u64>) {
        if self
            .active
            .as_ref()
            .is_some_and(|pending| Some(pending.session) != session)
        {
            self.active = None;
            self.screen = None;
        }
    }

    /// Whether presentation must restart; true once per transfer.
    pub fn take_presentation_reset(&mut self) -> bool {
        self.active
            .as_mut()
            .is_some_and(|pending| std::mem::take(&mut pending.presentation_pending))
    }

    #[must_use]
    pub fn active(&self) -> bool {
        self.active.is_some()
    }

    /// Paces the caller's report of a transfer still waiting to once a second.
    pub fn log_wait_due(&mut self, now: Duration) -> bool {
        let Some(pending) = &mut self.active else {
            return false;
        };
        if now.saturating_sub(pending.last_wait_log) < Duration::from_secs(1) {
            return false;
        }
        pending.last_wait_log = now;
        true
    }

    /// Whether dimension-done is still owed.
    #[must_use]
    pub fn waiting_for_switch(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|pending| pending.phase != TransferPhase::AwaitPresentation)
    }

    /// Sends at most one step owed before the destination is presented.
    pub fn queue_switch<E>(
        &mut self,
        now: Duration,
        destination_ready: bool,
        mut send: impl FnMut(Packet) -> Result<(), E>,
    ) -> Result<(), E> {
        let Some(pending) = &mut self.active else {
            return Ok(());
        };
        match pending.phase {
            TransferPhase::AnnounceStart {
                server_acknowledged,
            } => {
                if let Some(screen) = &mut self.screen {
                    if let Some(id) = pending.change.loading_screen_id {
                        screen.id = Some(id);
                    }
                } else if pending.reports_loading_screen {
                    send(protocol::loading_screen_packet(
                        LoadingScreenPhase::Start,
                        pending.change.loading_screen_id,
                    ))?;
                    self.screen = Some(LoadingScreen {
                        id: pending.change.loading_screen_id,
                    });
                }
                pending.phase = if server_acknowledged {
                    TransferPhase::AwaitTerrain
                } else {
                    TransferPhase::AwaitServerAck
                };
                tracing::debug!(epoch = pending.epoch, loading_screen_id = ?pending.change.loading_screen_id, "dimension loading screen start queued");
            }
            TransferPhase::AwaitServerAck
                if now.saturating_sub(pending.started_at) > SERVER_ACK_TIMEOUT =>
            {
                pending.phase = TransferPhase::AwaitTerrain;
            }
            TransferPhase::AwaitTerrain if destination_ready => {
                send(protocol::dimension_change_done_packet(pending.actor))?;
                pending.phase = TransferPhase::AwaitPresentation;
                tracing::debug!(
                    epoch = pending.epoch,
                    runtime_id = pending.actor,
                    "dimension done queued after destination readiness"
                );
            }
            TransferPhase::AwaitServerAck
            | TransferPhase::AwaitTerrain
            | TransferPhase::AwaitPresentation => {}
        }
        Ok(())
    }

    /// Ends the transfer once its destination is presented; false while dimension-done is owed.
    pub fn finish_presentation<E>(
        &mut self,
        send: impl FnOnce(Packet) -> Result<(), E>,
    ) -> Result<bool, E> {
        let Some(pending) = &self.active else {
            return Ok(true);
        };
        if pending.phase != TransferPhase::AwaitPresentation {
            return Ok(false);
        }
        if let Some(screen) = self.screen.as_ref() {
            send(protocol::loading_screen_packet(
                LoadingScreenPhase::End,
                screen.id,
            ))?;
            tracing::debug!(epoch = pending.epoch, loading_screen_id = ?screen.id, "dimension loading screen end queued after presentation readiness");
        }
        self.active = None;
        self.screen = None;
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
