use super::{SessionController, SessionResources, SessionSlot};
use bevy::prelude::{DetectChangesMut, Res, ResMut};
use client_shell::menu::MenuRuntime;
use session_world::{ClientWorld, FatalError, resume::Action};
use std::time::Instant;

fn eligible(
    controller: &SessionController,
    menu: &MenuRuntime,
    world: &ClientWorld,
    fatal: &FatalError,
) -> bool {
    matches!(controller.slot, SessionSlot::Live(_))
        && menu.is_launcher()
        && !menu.is_connecting()
        && !controller.is_local_world()
        && fatal.0.is_none()
        && world.connection.transfer_notice.is_none()
}

/// Block the first input sample. Only the session owner consumes the transition,
/// after network events and explicit leave requests have had a chance to win.
pub(crate) fn cover_return(
    controller: Res<SessionController>,
    mut menu: ResMut<MenuRuntime>,
    world: Res<ClientWorld>,
    fatal: Res<FatalError>,
) {
    if let Some(phase) = client_shell::scene_phase()
        && world.connection.resume.returning(phase)
        && eligible(&controller, &menu, &world, &fatal)
    {
        menu.set_checking_connection(true);
    }
}

/// Poll a live remote session after input and transport events have been handled.
pub(crate) fn poll_session(
    session: &mut SessionResources<'_, '_>,
    menu: &mut MenuRuntime,
    phase: u64,
    now: Instant,
) {
    if session.controller.retry_on_foreground && phase.is_multiple_of(2) {
        menu.set_checking_connection(false);
        session.controller.retry_on_foreground = false;
        if session.state.fatal_error.0.is_none() {
            bevy::log::debug!("requesting reconnect after foreground connection loss");
            menu.activate(launcher::menu::MenuAction::Reconnect);
        }
        return;
    }
    if !eligible(
        &session.controller,
        menu,
        &session.state.client_world,
        &session.state.fatal_error,
    ) {
        return;
    }
    let id = session.state.runtime.session_id();
    let world = session.state.client_world.bypass_change_detection();
    let (sequence, replies) = session.network.foreground_probe_progress();
    let action = world.connection.resume.poll(phase, now, sequence, replies);
    menu.set_checking_connection(
        action == Action::Rejoin || world.connection.resume.covers_gameplay(),
    );
    match action {
        Action::None => {}
        Action::Send => {
            let Some(radius) = world
                .stream()
                .and_then(|stream| stream.requested_radius())
                .and_then(|radius| u8::try_from(radius).ok())
            else {
                return;
            };
            let packet = protocol::request_chunk_radius_packet(
                radius,
                render_api::MAX_VIEW_RADIUS_CHUNKS as u8,
            );
            if session.network.send_settings_packet(id, packet).is_ok() {
                bevy::log::debug!("sent foreground connection check for session {id}");
                world.connection.resume.probe_sent(replies);
            }
        }
        Action::Rejoin => {
            // Use the normal disconnect and retry UI. Account changes and user cancellation
            // retain the same priority and checks as pressing Reconnect on the failure screen.
            super::record_fatal_error(
                &mut session.state.fatal_error.0,
                "Connection timed out after returning to the app".into(),
            );
            session.controller.retry_on_foreground = true;
        }
    }
}
