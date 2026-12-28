//! Live view-radius requests. The requested radius sets the render distance whatever the server
//! grants; the server's response only widens what residency keeps.

use bevy::prelude::{Local, Res, ResMut};
use client_packs::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use client_shell::ui_resources::UiRuntimeResource;
use client_state::RuntimeSettings;
use session_world::ClientWorld;

/// Sends the selected radius after joining and whenever it changes, retrying backpressure.
pub(crate) fn apply_render_distance(
    settings: Res<RuntimeSettings>,
    ui: Option<Res<UiRuntimeResource>>,
    world: Option<ResMut<ClientWorld>>,
    network: Option<Res<NetworkHandle<PackApplication>>>,
    mut sent: Local<Option<(u64, u8)>>,
) {
    let (Some(ui), Some(mut world), Some(network)) = (ui, world, network) else {
        return;
    };
    let radius = settings
        .user_settings_update()
        .1
        .video
        .render_distance_chunks;
    let Some(requested) = world
        .stream()
        .filter(|_| ui.session_id() != 0)
        .map(chunk_pipeline::WorldStream::requested_radius)
    else {
        *sent = None;
        return;
    };
    // Borrowed mutably only on a change, so the world is not marked changed every frame.
    if requested != Some(i32::from(radius))
        && let Some(stream) = world.stream_mut()
    {
        stream.set_requested_radius(i32::from(radius));
    }
    let revision = (ui.session_id(), radius);
    if *sent == Some(revision) {
        return;
    }
    let packet =
        protocol::request_chunk_radius_packet(radius, render_api::MAX_VIEW_RADIUS_CHUNKS as u8);
    if network.send_settings_packet(revision.0, packet).is_ok() {
        *sent = Some(revision);
        if client_shell::scene_phase().is_some() {
            world.connection.resume.sent_radius_request();
        }
    }
}
