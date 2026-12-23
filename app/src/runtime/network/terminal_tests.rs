//! How a session's end reaches the menu: the first cause wins and a dead worker is an end.
use super::*;
use crate::{
    game_session::{EndCause, SessionWorld},
    runtime::{shutdown::FatalError, world::ClientWorld},
    session::{SessionController, recover_session_failure},
};
use bevy::prelude::App;
use client_session::{NetworkFailureOrigin, SequencedWorldEvent, WorldIngress};
use client_shell::{menu::MenuRuntime, ui_resources::UiRuntimeResource};
use protocol::{ServerDisconnectEvent, WorldEvent};

type Controls = tokio::sync::mpsc::Sender<NetworkControlEvent>;

/// A joined session whose worker is played by the returned control sender.
fn joined_app() -> (App, Controls) {
    let (mut app, _) = crate::runtime::world::committed_ui::tests::fixture_app();
    let (network, controls) =
        client_session::NetworkHandle::<PackApplication>::stub_with_control_sender();
    app.init_resource::<PublicationController>()
        .init_resource::<ChunkUploadAcknowledgements>()
        .init_resource::<LocalAvatarPresentation>()
        .init_resource::<PackReload>()
        .insert_resource(PhysicsAuthorityGate::ProductionEnabled)
        .insert_resource(AutoFly::new(false))
        .insert_resource(crate::runtime::visibility::AppMetrics(
            diagnostics::metrics::MetricsCollector::new(),
        ))
        .insert_resource(NetworkHandle::connected(network, "unused-endpoint".into()));
    (app, controls)
}

/// Queues one world event behind whatever controls the session already holds.
fn queue_world_event(app: &mut App, sequence: u64) {
    let (sender, receiver) = tokio::sync::mpsc::channel(1);
    sender
        .try_send(WorldIngress::Event(SequencedWorldEvent {
            session_generation: simulation_clock::identity::SessionGeneration::new(1),
            sequence: protocol::identity::FifoSequence::new(sequence),
            event: WorldEvent::ChunkRadiusUpdated(8),
        }))
        .unwrap();
    *app.world_mut()
        .resource_mut::<NetworkHandle<PackApplication>>()
        .world_events_mut() = receiver;
}

fn receive(app: &mut App) -> Option<String> {
    app.world_mut()
        .run_system_cached(receive_network_events)
        .unwrap();
    app.world().resource::<FatalError>().0.clone()
}

/// World data still queued behind a kick must not replace the server's reason.
#[test]
fn queued_world_data_keeps_the_disconnect_reason() {
    let (mut app, controls) = joined_app();
    app.world_mut().resource_mut::<ClientWorld>().session = None;
    controls
        .try_send(NetworkControlEvent::Failed {
            message: "closed".into(),
            decode_error_count: 0,
            server_disconnect: Some(ServerDisconnectEvent {
                reason: "Kicked".into(),
                message: Some("Banned until Friday".into()),
                filtered_message: None,
            }),
            origin: NetworkFailureOrigin::Receive,
        })
        .unwrap();
    queue_world_event(&mut app, 1);
    assert_eq!(
        receive(&mut app).as_deref(),
        Some("server disconnected: Banned until Friday (closed)")
    );
    assert_eq!(
        app.world()
            .resource::<NetworkHandle<PackApplication>>()
            .pending_event_count(),
        1,
        "an ended session admits no more world data"
    );
}

/// Rejected world data is a consequence of an earlier failure, not a new cause.
#[test]
fn rejected_world_data_keeps_the_first_failure() {
    for bootstrapped in [false, true] {
        let (mut app, _controls) = joined_app();
        if !bootstrapped {
            app.world_mut().resource_mut::<ClientWorld>().session = None;
        }
        // Sequence zero is always older than the stream's next one.
        queue_world_event(&mut app, 0);
        let rejected = receive(&mut app).expect("the event alone ends the session");
        app.world_mut().resource_mut::<FatalError>().0 = Some("first failure".into());
        queue_world_event(&mut app, 0);
        assert_eq!(
            receive(&mut app).as_deref(),
            Some("first failure"),
            "replaced by {rejected}"
        );
    }
}

/// A worker that panics during login sends no terminal control, only a closed channel.
#[test]
fn a_dead_worker_ends_the_join_instead_of_connecting_forever() {
    let (mut app, controls) = joined_app();
    app.world_mut().resource_mut::<ClientWorld>().session = None;
    let controller = SessionController::default().with_login_in_progress();
    let mut menu = MenuRuntime::new(true, 2, "Player".to_owned());
    client_shell::menu::test_support::suppress_catalog(&mut menu);
    menu.show_connecting();
    menu.observe_session(controller.status());
    app.insert_resource(menu).insert_resource(controller);

    assert_eq!(receive(&mut app), None, "a live worker is still logging in");
    drop(controls);
    receive(&mut app);
    app.world_mut()
        .run_system_cached(recover_session_failure)
        .unwrap();
    let menu = app.world().resource::<MenuRuntime>();
    assert!(!menu.is_connecting());
    assert_eq!(
        menu.view().disconnect_message.as_deref(),
        Some("network session stopped unexpectedly")
    );
    // The retired handle's channels are closed too, and the menu must not fail on them.
    assert_eq!(receive(&mut app), None);
}

/// Joining clears the player's packs from the UI, so a login that fails before its session
/// begins must publish them again.
#[test]
fn a_login_failing_before_bootstrap_restores_the_menu_packs() {
    fn publish_packs(app: &mut App) {
        test_time::eventually("the menu's packs", || {
            app.world_mut()
                .run_system_cached(reload_resource_packs)
                .unwrap();
            app.world().resource::<PackReload>().progress().is_none()
        });
    }
    fn stick(app: &App) -> String {
        app.world()
            .resource::<UiRuntimeResource>()
            .localized_item_name("minecraft:stick")
    }

    let _sounds = client_audio::audio::SERVER_SOUNDS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut app, controls) = joined_app();
    app.world_mut().resource_mut::<ClientWorld>().session = None;
    let mut menu = MenuRuntime::new(true, 2, "Player".to_owned());
    client_shell::menu::test_support::suppress_catalog(&mut menu);
    menu.show_connecting();
    app.insert_resource(menu);
    app.world_mut()
        .resource_mut::<PackReload>()
        .request_globals(pack_reload_tests::stack(&[(
            "texts/en_US.lang",
            b"item.stick.name=Own stick",
        )]));
    publish_packs(&mut app);
    assert_eq!(stick(&app), "Own stick");

    app.world_mut()
        .run_system_cached(|mut session: SessionWorld| session.end(&EndCause::Replaced, 2))
        .unwrap();
    assert_ne!(stick(&app), "Own stick", "joining clears the session UI");

    controls
        .try_send(NetworkControlEvent::Failed {
            message: "login refused".into(),
            decode_error_count: 0,
            server_disconnect: None,
            origin: NetworkFailureOrigin::Startup,
        })
        .unwrap();
    assert!(receive(&mut app).is_some());
    app.world_mut()
        .run_system_cached(recover_session_failure)
        .unwrap();
    publish_packs(&mut app);
    assert_eq!(stick(&app), "Own stick");
}
