//! Dimension acknowledgement after server and terrain readiness, before presentation completes.

use crate::runtime::network::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use std::time::Duration;

use protocol::{ChangeDimensionEvent, LoadingScreenPhase, Packet};

use client_session::PacketSendError;

const SERVER_ACK_TIMEOUT: Duration = Duration::from_secs(10);

/// Transfer control packets keep progressing when the window cannot present.
pub(crate) fn advance_dimension_transfer(
    mut client_world: bevy::prelude::ResMut<super::ClientWorld>,
    mut fatal_error: bevy::prelude::ResMut<super::FatalError>,
    network: bevy::prelude::Res<NetworkHandle<PackApplication>>,
    clock: bevy::prelude::Res<client_presentation::environment::WorldClock>,
    time: bevy::prelude::Res<bevy::prelude::Time<bevy::time::Real>>,
    #[cfg(not(target_arch = "wasm32"))] mut menu: Option<
        bevy::prelude::ResMut<client_shell::menu::MenuRuntime>,
    >,
) {
    let session = client_world
        .stream
        .as_ref()
        .map(|_| clock.session_generation());
    client_world.dimension_transfer.synchronize_session(session);
    client_world.respawn.synchronize_session(session);
    let transferring = client_world.dimension_transfer.active();
    if let Some(stream) = client_world.stream.as_mut() {
        let priority = transferring.then(|| stream.resolved_server_position().position);
        stream.set_dimension_transfer_priority(priority);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if transferring && let Some(menu) = menu.as_deref_mut() {
        menu.set_visible(false);
    }
    if client_world.dimension_transfer.log_wait_due(time.elapsed())
        && let Some(stream) = &client_world.stream
    {
        bevy::log::debug!(
            position = ?stream.resolved_server_position().position,
            destination_decoded = stream.dimension_transfer_ready(stream.resolved_server_position().position),
            destination_presentable = stream.dimension_transfer_presentable(stream.resolved_server_position().position),
            local_terrain_ready = stream.local_terrain_ready(),
            loaded_columns = stream.loaded_column_count(),
            full_client_offsets_loaded = stream.dimension_loading_columns_ready(),
            missing_loading_columns = ?stream.dimension_loading_missing_columns(),
            "dimension loading wait"
        );
    }
    let destination_ready = transferring
        && client_world.stream.as_ref().is_some_and(|stream| {
            stream.dimension_transfer_ready(stream.resolved_server_position().position)
        });
    if let Err(error) =
        client_world
            .dimension_transfer
            .queue_switch(time.elapsed(), destination_ready, &network)
    {
        if error.is_closed() {
            super::record_fatal_error(&mut fatal_error.0, format!("dimension transfer: {error}"));
        }
        return;
    }
    if let Err(error) = client_world
        .respawn
        .queue_completion(|packet| network.send_dimension_packet(packet))
        && error.is_closed()
    {
        super::record_fatal_error(&mut fatal_error.0, format!("respawn completion: {error}"));
    }
}

#[derive(Debug, Default)]
pub(crate) struct DimensionTransfer {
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
    pub(crate) fn begin(
        &mut self,
        session: u64,
        epoch: u64,
        change: ChangeDimensionEvent,
        actor: u64,
        local_player_alive: bool,
        now: Duration,
    ) {
        bevy::log::debug!(session, epoch, dimension = change.dimension, loading_screen_id = ?change.loading_screen_id, "dimension transfer started");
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

    pub(crate) fn acknowledge(&mut self, epoch: u64) {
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
        bevy::log::debug!(epoch, "dimension server acknowledgement received");
    }

    pub(crate) fn synchronize_session(&mut self, session: Option<u64>) {
        if self
            .active
            .as_ref()
            .is_some_and(|pending| Some(pending.session) != session)
        {
            self.active = None;
            self.screen = None;
        }
    }

    pub(crate) fn take_presentation_reset(&mut self) -> bool {
        self.active
            .as_mut()
            .is_some_and(|pending| std::mem::take(&mut pending.presentation_pending))
    }

    pub(crate) fn active(&self) -> bool {
        self.active.is_some()
    }

    fn log_wait_due(&mut self, now: Duration) -> bool {
        let Some(pending) = &mut self.active else {
            return false;
        };
        if !bevy::log::tracing::enabled!(bevy::log::Level::DEBUG)
            || now.saturating_sub(pending.last_wait_log) < Duration::from_secs(1)
        {
            return false;
        }
        pending.last_wait_log = now;
        true
    }

    pub(crate) fn waiting_for_switch(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|pending| pending.phase != TransferPhase::AwaitPresentation)
    }

    pub(crate) fn queue_switch(
        &mut self,
        now: Duration,
        destination_ready: bool,
        network: &NetworkHandle<PackApplication>,
    ) -> Result<(), PacketSendError> {
        self.send_before_presentation(now, destination_ready, |packet| {
            network.send_dimension_packet(packet)
        })
    }

    fn send_before_presentation(
        &mut self,
        now: Duration,
        destination_ready: bool,
        mut send: impl FnMut(Packet) -> Result<(), PacketSendError>,
    ) -> Result<(), PacketSendError> {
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
                bevy::log::debug!(epoch = pending.epoch, loading_screen_id = ?pending.change.loading_screen_id, "dimension loading screen start queued");
            }
            TransferPhase::AwaitServerAck
                if now.saturating_sub(pending.started_at) > SERVER_ACK_TIMEOUT =>
            {
                pending.phase = TransferPhase::AwaitTerrain;
            }
            TransferPhase::AwaitTerrain if destination_ready => {
                send(protocol::dimension_change_done_packet(pending.actor))?;
                pending.phase = TransferPhase::AwaitPresentation;
                bevy::log::debug!(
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

    pub(crate) fn finish_presentation(
        &mut self,
        network: &NetworkHandle<PackApplication>,
    ) -> Result<bool, PacketSendError> {
        self.complete_with(|packet| network.send_dimension_packet(packet))
    }

    fn complete_with(
        &mut self,
        send: impl FnOnce(Packet) -> Result<(), PacketSendError>,
    ) -> Result<bool, PacketSendError> {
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
            bevy::log::debug!(epoch = pending.epoch, loading_screen_id = ?screen.id, "dimension loading screen end queued after presentation readiness");
        }
        self.active = None;
        self.screen = None;
        Ok(true)
    }
}

#[cfg(test)]
#[path = "dimension_tests.rs"]
mod tests;
