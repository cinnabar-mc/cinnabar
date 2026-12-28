use crate::runtime::shutdown::{exit_on_fatal_runtime_error, world_startup_failed};
use crate::session::{SessionController, drive_session};
use bevy::prelude::{App, AppExit, IntoScheduleConfigs, Last, Update, Window, WindowPlugin};
use client_packs::resource_packs::PackApplication;
use client_runtime::{
    blob_cache::ClientBlobCacheOwner,
    network::NetworkHandle,
    pack_admission::ResourcePackAdmissionState,
    shutdown::{
        SHUTDOWN_WATCHDOG_IDLE, SHUTDOWN_WATCHDOG_TIMEOUT, ShutdownWatchdog, arm_shutdown_watchdog,
        hide_windows_on_exit,
    },
};
use client_shell::menu::{MenuRuntime, test_support as menu_fixture};
use client_shell::ui_resources::UiRuntimeResource;
use client_ui::ui_runtime::UiRuntime;
use launcher::menu::{MenuAction, MenuDialog, MenuScreen};
use session_world::{ClientWorld, FatalError};
use std::sync::atomic::Ordering;

/// Runs the launcher without a real core or a connected network.
fn launcher_app(network: NetworkHandle<PackApplication>) -> App {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu_fixture::suppress_catalog(&mut menu);
    menu_fixture::use_missing_core(&mut menu);
    let mut app = App::new();
    app.add_message::<AppExit>()
        .insert_resource(menu)
        .insert_resource(SessionController::default())
        .insert_resource(network)
        .insert_resource(ClientBlobCacheOwner::default())
        .insert_resource(ResourcePackAdmissionState::default())
        .insert_resource(UiRuntimeResource(UiRuntime::new(1)))
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .insert_resource(ClientWorld::default())
        .init_resource::<FatalError>()
        .insert_resource(client_interaction::movement::MovementTicker::default())
        .insert_resource(client_interaction::movement::LocalPhysicsController::default())
        .insert_resource(client_presentation::local_player::LocalPlayerFrameCarrier::default())
        .insert_resource(client_presentation::local_player::InteractionOriginSnapshot::default())
        .add_systems(Update, drive_session);
    app
}

#[test]
fn resume_timeout_retries_once_unless_the_player_cancels() {
    use crate::session::{SessionResources, recover_session_failure, resume};
    use bevy::prelude::ResMut;
    use std::time::{Duration, Instant};

    let address = "fixture.invalid:19132";
    for cancel in [false, true] {
        let mut app = launcher_app(NetworkHandle::disconnected());
        app.insert_resource(SessionController::default().with_address(Some(address)));
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.request_connect(address.into());
        menu.take_join_intent().unwrap();
        menu.show_world();
        app.world_mut()
            .resource_mut::<ClientWorld>()
            .connection
            .resume
            .enter_world(0);

        // Simulate a complete background round trip between frames on a silent connection.
        let mut now = Instant::now();
        let poll = move |mut session: SessionResources, mut menu: ResMut<MenuRuntime>| {
            resume::poll_session(&mut session, &mut menu, 2, now);
            now += Duration::from_secs(10);
        };
        app.add_systems(
            Update,
            (poll, recover_session_failure).chain().after(drive_session),
        );
        app.update();
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        assert!(menu.view().checking_connection);
        if cancel {
            menu.activate(MenuAction::AddBack);
        }
        app.update();
        let menu = app.world().resource::<MenuRuntime>();
        assert!(!menu.view().checking_connection);
        assert_eq!(menu.view().can_reconnect, !cancel);
        app.update();
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        assert_eq!(
            menu.take_join_intent().map(|join| join.address),
            (!cancel).then(|| address.to_owned())
        );
        app.update();
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        assert!(menu.take_join_intent().is_none());
    }
}

#[test]
fn reconnect_drives_two_fresh_production_attempts_and_retires_old_controls() {
    let mut network = NetworkHandle::<PackApplication>::disconnected();
    let (old_controls, receiver) = tokio::sync::mpsc::channel(1);
    *network.control_events_mut() = receiver;
    let mut app = launcher_app(network);
    app.insert_resource(crate::runtime::network::registry_test_support::collision_resource());
    let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
    menu.activate(MenuAction::Navigate(MenuScreen::Servers));
    menu.request_connect("127.0.0.1:19132".into());
    for attempt in 0..2 {
        let previous = app.world().resource::<UiRuntimeResource>().session_id();
        app.update();
        assert!(app.world().resource::<UiRuntimeResource>().session_id() > previous);
        assert!(old_controls.is_closed());
        let menu = app.world().resource::<MenuRuntime>();
        assert!(!menu.is_connecting());
        assert!(menu.view().can_reconnect);
        assert!(
            menu.view()
                .disconnect_message
                .as_ref()
                .unwrap()
                .contains("127.0.0.1:19132")
        );
        assert!(app.world().resource::<ClientWorld>().session.is_none());
        if attempt == 0 {
            app.world_mut()
                .resource_mut::<MenuRuntime>()
                .activate_focused();
        }
    }
}

/// Injects a failed worker result after the menu opens, before the next exit check.
fn failed_world_app(ios: bool) -> App {
    let mut app = launcher_app(NetworkHandle::disconnected());
    app.add_plugins(WindowPlugin::default())
        .insert_resource(ShutdownWatchdog::new(SHUTDOWN_WATCHDOG_TIMEOUT, |_| {}))
        .add_systems(Update, exit_on_fatal_runtime_error.after(drive_session))
        .add_systems(Last, (hide_windows_on_exit, arm_shutdown_watchdog).chain());
    app.update();
    world_startup_failed(app.world_mut(), anyhow::anyhow!("invalid item facts"), ios);
    app
}

#[test]
fn ios_world_failure_keeps_the_menu_alive_and_rejects_joins_until_restart() {
    let mut app = failed_world_app(true);
    let watchdog = app.world().resource::<ShutdownWatchdog>().clone();
    let initial_session = app.world().resource::<UiRuntimeResource>().session_id();
    let mut windows = app.world_mut().query::<&Window>();
    app.update();
    assert_eq!(app.should_exit(), None);
    assert!(
        !app.world()
            .resource::<NetworkHandle<PackApplication>>()
            .shutdown_requested()
    );
    let menu = app.world().resource::<MenuRuntime>();
    assert_eq!(menu.view().dialog, Some(MenuDialog::Notice));
    assert!(menu.view().message.unwrap().contains("client.log"));
    for _ in 0..2 {
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .activate(MenuAction::DismissDialog);
        app.update();
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        assert!(!menu.dialog_open());
        menu.request_connect("fixture.invalid".into());
        app.update();
        let menu = app.world().resource::<MenuRuntime>();
        assert!(!menu.is_connecting());
        assert_eq!(menu.view().dialog, Some(MenuDialog::Notice));
        assert_eq!(
            app.world().resource::<UiRuntimeResource>().session_id(),
            initial_session
        );
        assert_eq!(app.should_exit(), None);
        assert_eq!(
            watchdog.state.load(Ordering::Acquire),
            SHUTDOWN_WATCHDOG_IDLE
        );
        assert!(windows.single(app.world()).unwrap().visible);
    }
    let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
    menu.activate(MenuAction::DismissDialog);
    menu.activate(MenuAction::ConfirmExit);
    app.update();
    assert_eq!(app.should_exit(), Some(AppExit::Success));
    assert_ne!(
        watchdog.state.load(Ordering::Acquire),
        SHUTDOWN_WATCHDOG_IDLE
    );
    watchdog.complete();
}

#[test]
fn ios_world_failure_retires_a_join_waiting_for_world_data() {
    let mut app = failed_world_app(true);
    let controller = SessionController::default()
        .with_startup_endpoint(Some("fixture-endpoint".into()), Some("fixture.invalid"));
    assert!(controller.status().connecting);
    app.insert_resource(controller);
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .show_connecting();
    app.update();
    assert!(
        !app.world()
            .resource::<SessionController>()
            .status()
            .connecting
    );
    let menu = app.world().resource::<MenuRuntime>();
    assert!(!menu.is_connecting());
    assert_eq!(menu.view().dialog, Some(MenuDialog::Notice));
    assert_eq!(app.should_exit(), None);
}

#[test]
fn ios_world_failure_waits_for_an_open_dialog_and_preserves_other_errors() {
    let mut app = failed_world_app(true);
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .show_notice("Earlier notice");
    app.update();
    let menu = app.world().resource::<MenuRuntime>();
    assert_eq!(menu.view().message.as_deref(), Some("Earlier notice"));
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .activate(MenuAction::DismissDialog);
    app.update();
    let menu = app.world().resource::<MenuRuntime>();
    assert!(menu.view().message.unwrap().contains("client.log"));
    app.world_mut().resource_mut::<FatalError>().0 = Some("unrelated failure".into());
    app.update();
    assert_eq!(app.should_exit(), Some(AppExit::error()));
    app.world().resource::<ShutdownWatchdog>().complete();
}

#[test]
fn other_platforms_still_exit_on_world_startup_failure() {
    let mut app = failed_world_app(false);
    app.update();
    assert_eq!(app.should_exit(), Some(AppExit::error()));
    let failure = app.world().resource::<FatalError>();
    assert!(failure.0.as_deref().unwrap().contains("invalid item facts"));
    app.world().resource::<ShutdownWatchdog>().complete();
}
