use super::*;
use crate::{
    game_session::{EndCause, SessionWorld},
    runtime::shutdown::FatalError,
    session::{SessionController, drive_session},
};
use bevy::prelude::{App, AppExit, IntoScheduleConfigs, Update};
use client_packs::resource_packs::reuse::CompiledStacks;
use client_shell::menu::MenuRuntime;
use launcher::menu::MenuAction;

/// The reload and everything a leaving session retires, with a world showing.
fn app() -> App {
    let mut menu = MenuRuntime::new(true, 2, "Player".to_owned());
    client_shell::menu::test_support::suppress_catalog(&mut menu);
    menu.show_world();
    let kept = Box::leak(Box::new(CompiledStacks::new()));
    let mut app = super::super::pack_reload_tests::app_with_assets(Arc::new(
        assets::RuntimeAssets::diagnostic(),
    ));
    app.add_message::<AppExit>()
        .insert_resource(menu)
        .insert_resource(SessionController::default().with_kept_packs(kept))
        .insert_resource(client_runtime::network::NetworkHandle::<PackApplication>::disconnected())
        .init_resource::<client_runtime::blob_cache::ClientBlobCacheOwner>()
        .init_resource::<client_runtime::pack_admission::ResourcePackAdmissionState>()
        .init_resource::<FatalError>()
        .init_resource::<client_interaction::movement::MovementTicker>()
        .init_resource::<client_interaction::movement::LocalPhysicsController>()
        .init_resource::<client_presentation::local_player::LocalPlayerFrameCarrier>()
        .init_resource::<client_presentation::local_player::InteractionOriginSnapshot>();
    app
}

/// A player leaving mid-reload must reach a menu holding only their own packs.
#[test]
fn leaving_discards_the_servers_reload_in_flight() {
    let _sounds = client_audio::audio::SERVER_SOUNDS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let stack = super::super::pack_reload_tests::stack;
    let joined = resource_packs::prepare_validated_application(
        stack(&[("texts/en_US.lang", b"item.stick.name=Server stick")]),
        Arc::default(),
    );
    let mut app = app();
    app.add_systems(Update, drive_session.before(reload_resource_packs));
    {
        let mut reload = app.world_mut().resource_mut::<PackReload>();
        reload.request_globals(stack(&[(
            "texts/en_US.lang",
            b"item.stick.name=Own stick".as_slice(),
        )]));
        reload.begin_session(1, &joined);
    }
    app.update();
    assert!(
        matches!(
            app.world().resource::<PackReload>().phase,
            ReloadPhase::Compiling { .. }
        ),
        "the join's reload must be in flight"
    );

    let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
    menu.open_pause();
    menu.activate(MenuAction::PauseDisconnect);
    test_time::eventually("the menu's packs", || {
        app.update();
        app.world().resource::<PackReload>().progress().is_none()
    });
    assert!(app.world().resource::<ClientWorld>().session.is_none());
    assert_eq!(
        app.world()
            .resource::<UiRuntimeResource>()
            .localized_item_name("minecraft:stick"),
        "Own stick"
    );
    let reload = app.world().resource::<PackReload>();
    assert!(reload.scope.server().packs().is_empty());
    assert!(matches!(reload.scope, ReloadScope::Menu));
}

/// Every join from the menu retires first, which must not recompile the player's packs.
#[test]
fn ending_without_a_session_leaves_the_menu_packs_applied() {
    let mut app = app();
    app.world_mut()
        .run_system_cached(|mut session: SessionWorld| session.end(&EndCause::Replaced, 1))
        .unwrap();
    assert!(app.world().resource::<PackReload>().progress().is_none());
}
