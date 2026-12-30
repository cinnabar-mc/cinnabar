use super::*;

/// Orders transfer, failure recovery and acceptance completion after frame publication.
pub(crate) fn configure_finish_system(app: &mut App) {
    #[cfg(feature = "acceptance")]
    app.add_systems(
        Update,
        finish_acceptance_run
            .after(ClientFrameSet::NetworkSend)
            .after(ClientFrameSet::UiPublication)
            .after_ignore_deferred(record_metrics)
            .after_ignore_deferred(recover_session_failure),
    );
    app
        // The launcher gets first refusal on a fatal session error, so a failed
        // join returns to the menu instead of ending the process. This has to sit
        // after the failure is recorded (network drain) and before both systems
        // that act on it. The transfer follower runs first so a server-directed
        // move is classified as a replacement handoff, not a failure. Neither needs
        // a sync point: no StartGame can arrive before the end of the frame applies
        // their session restart.
        .add_systems(
            Update,
            (
                follow_server_transfer.run_if(|world: bevy::prelude::Res<ClientWorld>| {
                    world.connection.transfer_notice.is_some()
                }),
                // A transfer can itself fail. Read the error after it has run.
                recover_session_failure.run_if(
                    |fatal: bevy::prelude::Res<session_world::FatalError>| fatal.0.is_some(),
                ),
            )
                .chain_ignore_deferred()
                .run_if(
                    bevy::prelude::resource_exists::<
                        client_interaction::movement::PhysicsCollisionRegistries,
                    >,
                )
                .after(receive_network_events)
                .after(ClientFrameSet::NetworkSend)
                .after(ClientFrameSet::UiPublication)
                .before_ignore_deferred(exit_on_fatal_runtime_error),
        );
}
