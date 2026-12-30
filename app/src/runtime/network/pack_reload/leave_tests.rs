use super::*;
use crate::{
    game_session::{EndCause, SessionWorld},
    session::{SessionController, drive_session},
};
use bevy::prelude::{App, AppExit, IntoScheduleConfigs, Update};
use client_packs::resource_packs::reuse::CompiledStacks;
use client_shell::menu::MenuRuntime;
use launcher::menu::MenuAction;
use session_world::FatalError;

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

#[test]
fn browser_transfer_without_a_replacement_restores_globals_once() {
    let transfer = EndCause::Transferred(session_world::TransferNotice {
        host: "next.example.net".into(),
        port: 19132,
        loopback: false,
    });
    for joined in [false, true] {
        let mut reload = PackReload::default();
        if joined {
            reload.begin_session(1, &PackApplication::default());
        }
        let previous = reload.revision;
        transfer.retire_packs(&mut reload, false, true);
        transfer.retire_packs(&mut reload, false, false);
        assert!(matches!(reload.scope, ReloadScope::Menu));
        assert_eq!(reload.revision, previous + 1);
        assert!(reload.progress().is_some());
    }
}

/// Retire a joined world before the receiving server has supplied its packs.
fn transferring() -> App {
    let mut app = app();
    app.world_mut()
        .resource_mut::<PackReload>()
        .begin_session(1, &PackApplication::default());
    app.world_mut()
        .run_system_cached(|mut session: SessionWorld| {
            session.end(
                &EndCause::Transferred(session_world::TransferNotice {
                    host: "next.example.net".into(),
                    port: 19132,
                    loopback: false,
                }),
                2,
            );
        })
        .unwrap();
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .show_connecting();
    app
}

#[test]
fn successful_transfer_supersedes_the_unseen_menu() {
    let mut app = transferring();
    app.update();
    let reload = app.world().resource::<PackReload>();
    assert!(matches!(reload.phase, ReloadPhase::Idle));
    assert!(reload.progress().is_some());
    app.world_mut()
        .resource_mut::<PackReload>()
        .begin_session(2, &PackApplication::default());
    app.update();
    let mut reload = app.world_mut().resource_mut::<PackReload>();
    assert_eq!(reload.finish_compile().ticket.generation, 2);
}

#[cfg(unix)]
#[test]
fn provisioning_failure_and_cancellation_restore_the_deferred_menu_once() {
    for cancel in [true, false] {
        let mut app = transferring();
        let (reply, ready) = crossbeam_channel::bounded(1);
        app.world_mut()
            .resource_mut::<SessionController>()
            .adopt_join(
                "local world",
                true,
                crate::session::JoinStage::Launcher(ready),
            );
        app.add_systems(Update, drive_session.before(reload_resource_packs));
        // A network failure may already have retired the login before the launcher sees it.
        if !cancel {
            app.world_mut().resource_mut::<PackReload>().end_session();
        }
        app.update();
        assert!(matches!(
            app.world().resource::<PackReload>().phase,
            ReloadPhase::Idle
        ));
        if cancel {
            client_shell::menu::test_support::request_disconnect(
                &mut app.world_mut().resource_mut::<MenuRuntime>(),
            );
        } else {
            reply.send(Err("provisioning failed".into())).unwrap();
        }
        app.update();
        let menu = app.world().resource::<MenuRuntime>();
        assert!(menu.is_visible() && !menu.is_connecting());
        let mut reload = app.world_mut().resource_mut::<PackReload>();
        assert!(matches!(reload.scope, ReloadScope::Menu));
        assert_eq!(reload.finish_compile().ticket.generation, 0);
    }
}

#[test]
fn exhausted_transfer_chain_restores_the_menu_without_another_join() {
    let mut app = transferring();
    let mut controller = app.world_mut().resource_mut::<SessionController>();
    for _ in 0..client_session::MAX_TRANSFER_CHAIN_HOPS {
        assert!(controller.consume_transfer_chain_hop());
    }
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .connection
        .transfer_notice = Some(session_world::TransferNotice {
        host: "loop.example.net".into(),
        port: 19132,
        loopback: false,
    });
    app.world_mut()
        .run_system_cached(crate::session::follow_server_transfer)
        .unwrap();
    app.update();
    let mut reload = app.world_mut().resource_mut::<PackReload>();
    assert!(matches!(reload.scope, ReloadScope::Menu));
    assert_eq!(reload.finish_compile().ticket.generation, 0);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn nested_reload_jobs_stay_off_the_frame_pool() {
    let frame = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let probe =
        || frame.current_thread_index().is_none() && rayon::current_thread_index().is_some();
    let jobs = frame
        .install(|| on_reload_workers(|| rayon::join(probe, probe)))
        .unwrap();
    assert_eq!(jobs, (true, true));
}

#[test]
fn retiring_a_world_restores_particle_and_fog_definitions_before_the_next_reload() {
    use super::super::pack_reload_tests::{settle, stack};
    use render_scene::{AtmosphereTextureAssets, ParticleSimulation};
    let _sounds = client_audio::audio::SERVER_SOUNDS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let atmosphere = assets::RuntimeAtmosphereAssets::decode(
        &assets::carriers::startup::test_carriers::synthetic_atmosphere_blob(),
    )
    .unwrap();
    let base = AtmosphereTextureAssets::new(Arc::new(atmosphere), [7; 32]);
    let effect = br#"{"particle_effect":{"description":{"identifier":"test:addon","basic_render_parameters":{"material":"particles_alpha","texture":"textures/particle/test"}},"components":{"minecraft:emitter_lifetime_once":{"active_time":1},"minecraft:emitter_rate_instant":{"num_particles":1},"minecraft:particle_lifetime_expression":{"max_lifetime":1},"minecraft:particle_appearance_billboard":{"size":[1,1]}}}}"#;
    let fog = br##"{"format_version":"1.16.100","minecraft:fog_settings":{"description":{"identifier":"test:addon"},"distance":{"air":{"fog_start":1,"fog_end":24,"fog_color":"#ff0000","render_distance_type":"fixed"}}}}"##;
    let joined = resource_packs::prepare_validated_application(
        stack(&[("particles/addon.json", effect), ("fogs/addon.json", fog)]),
        Arc::default(),
    );
    let original = std::str::from_utf8(effect)
        .unwrap()
        .replace("test:addon", "test:base");
    let carrier = Arc::new(
        assets::RuntimeParticleAssets::from_parts(
            [3; 32],
            vec![],
            vec![assets::ParticleEffectFile {
                identifier: "test:base".into(),
                bytes: Arc::from(original.as_bytes()),
            }],
        )
        .unwrap(),
    );
    for transfer in [true, false] {
        let mut app = app();
        app.insert_resource(ParticleSimulation(particles::ParticleSystem::from_assets(
            &carrier,
        )))
        .insert_resource(base.clone())
        .insert_resource(EnvironmentBase::new(
            base.clone(),
            Some(carrier.clone()),
            Default::default(),
        ));
        app.world_mut()
            .resource_mut::<PackReload>()
            .begin_session(1, &joined);
        settle(&mut app, 1);
        let has_fog = |app: &App| {
            app.world()
                .resource::<AtmosphereTextureAssets>()
                .runtime()
                .unwrap()
                .fog_profiles()
                .iter()
                .any(|fog| &*fog.identifier == "test:addon")
        };
        assert!(has_fog(&app));
        assert!(
            app.world()
                .resource::<ParticleSimulation>()
                .has_effect("test:addon")
        );
        let mut reload = app.world_mut().resource_mut::<PackReload>();
        if transfer {
            reload.transfer();
        } else {
            reload.begin_session(2, &PackApplication::default());
        }
        let assert_restored = |app: &App| {
            let particles = app.world().resource::<ParticleSimulation>();
            assert!(!particles.has_effect("test:addon"));
            assert!(particles.has_effect("test:base"));
            assert!(!has_fog(app));
        };
        app.update();
        assert_restored(&app);
        if transfer {
            app.world_mut()
                .resource_mut::<PackReload>()
                .begin_session(2, &PackApplication::default());
        }
        let revision = app.world().resource::<PackReload>().revision;
        settle(&mut app, revision);
        assert_restored(&app);
    }
}
