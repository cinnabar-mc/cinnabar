//! Dimension acknowledgement after server and terrain readiness, before presentation completes.

use crate::runtime::network::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;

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
    if bevy::log::tracing::enabled!(bevy::log::Level::DEBUG)
        && client_world.dimension_transfer.log_wait_due(time.elapsed())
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
            .queue_switch(time.elapsed(), destination_ready, |packet| {
                network.send_dimension_packet(packet)
            })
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

#[cfg(test)]
#[path = "dimension_tests.rs"]
mod tests;
