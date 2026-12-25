use super::failures::compiling;
use super::*;
use crate::runtime::network::pack_reload_tests::{app_with_assets, stack};
use bevy::prelude::App;
use render_scene::ChunkTextureReload;

fn prepared(ticket: Ticket) -> Box<Prepared> {
    Box::new(Prepared {
        ticket,
        application: PackApplication::default(),
        assets: Arc::new(assets::RuntimeAssets::diagnostic()),
        environment: None,
        elapsed: Duration::ZERO,
    })
}

fn app() -> App {
    let mut app = app_with_assets(Arc::new(assets::RuntimeAssets::diagnostic()));
    app.init_resource::<ChunkTextureReload>();
    app
}

/// The failed request is over: its error shows, nothing is pending and no cover stays up.
fn assert_failed(reload: &PackReload, error: &str) {
    assert!(matches!(&reload.phase, ReloadPhase::Failed(failure) if failure == error));
    assert_eq!(reload.error(), Some(error));
    assert_eq!(reload.completed_revision(), reload.revision);
    assert!(reload.progress().is_none());
    assert!(!reload.loading_screen());
}

#[test]
fn failing_settles_the_request_from_every_phase() {
    let ticket = Ticket {
        revision: 1,
        generation: 0,
    };
    for phase in [
        ReloadPhase::Idle,
        compiling(ticket, mpsc::sync_channel(1).1),
        ReloadPhase::AwaitingGpu {
            prepared: prepared(ticket),
            prior_failure: Some("older".into()),
        },
        ReloadPhase::Failed("older".into()),
    ] {
        let mut reload = PackReload::default();
        reload.request_globals(stack(&[]));
        assert!(reload.loading_screen());
        reload.phase = phase;
        reload.fail("broken".into(), None, None);
        assert_failed(&reload, "broken");
    }
}

/// A worker that reports an error and one that dies both release the renderer's staged work.
#[test]
fn worker_failures_settle_the_request_and_release_staged_work() {
    for (sent, error) in [
        (Some("broken"), "broken"),
        (None, "Resource pack worker stopped"),
    ] {
        let mut app = app();
        let gpu = app.world().resource::<ChunkTextureReload>().clone();
        gpu.hold_geometry(gpu.geometry_epoch());
        let (tx, rx) = mpsc::sync_channel(1);
        let mut reload = app.world_mut().resource_mut::<PackReload>();
        reload.request_globals(stack(&[]));
        let ticket = reload.ticket();
        reload.phase = compiling(ticket, rx);
        if let Some(sent) = sent {
            tx.send(Err(sent.into())).unwrap();
        }
        drop(tx);
        app.update();
        assert_failed(app.world().resource::<PackReload>(), error);
        assert!(!gpu.geometry_pending());
    }
}

/// An atlas the GPU rejects fails its request after waiting for the renderer.
#[test]
fn a_gpu_failure_settles_the_request_and_releases_staged_work() {
    let mut app = app();
    let gpu = app.world().resource::<ChunkTextureReload>().clone();
    let mut reload = app.world_mut().resource_mut::<PackReload>();
    reload.request_globals(stack(&[]));
    let ticket = reload.ticket();
    reload.await_gpu(prepared(ticket));
    app.update();
    let reload = app.world().resource::<PackReload>();
    assert!(matches!(reload.phase, ReloadPhase::AwaitingGpu { .. }));
    assert!(reload.progress().is_some());

    let preparation = gpu.preparation().expect("the replacement is staged");
    assert!(gpu.finish(&preparation, false));
    let error = gpu
        .status(preparation.assets().binding_identity())
        .expect("the renderer finished")
        .expect_err("the renderer rejected the atlas");
    app.update();
    assert_failed(app.world().resource::<PackReload>(), &error);
    assert!(gpu.requested().is_none());
    assert!(!gpu.geometry_pending());
}

#[test]
fn an_unfinished_compile_stays_in_flight() {
    let mut reload = PackReload::default();
    reload.request_globals(stack(&[]));
    let ticket = reload.ticket();
    let (tx, rx) = mpsc::sync_channel(1);
    reload.phase = compiling(ticket, rx);
    assert!(reload.take_result().is_none());
    assert!(matches!(reload.phase, ReloadPhase::Compiling { .. }));

    tx.send(Ok(*prepared(ticket))).unwrap();
    let Some(Finished::Ready(compiled)) = reload.take_result() else {
        panic!("the compile answers the current request");
    };
    assert_eq!(compiled.ticket, ticket);
    reload.await_gpu(compiled);
    assert!(matches!(reload.phase, ReloadPhase::AwaitingGpu { .. }));
    assert!(matches!(reload.take_result(), Some(Finished::Ready(_))));
    assert!(matches!(reload.phase, ReloadPhase::Idle));
    assert!(reload.take_result().is_none());
}

/// The menu must never receive the ended server's packs, or its late failure.
#[test]
fn ending_a_session_makes_its_finished_work_stale() {
    let (compiled, compiled_rx) = mpsc::sync_channel(1);
    let (failed, failed_rx) = mpsc::sync_channel(1);
    let joined = Ticket {
        revision: 1,
        generation: 3,
    };
    compiled.send(Ok(*prepared(joined))).unwrap();
    failed.send(Err("broken".into())).unwrap();
    for phase in [
        compiling(joined, compiled_rx),
        compiling(joined, failed_rx),
        ReloadPhase::AwaitingGpu {
            prepared: prepared(joined),
            prior_failure: None,
        },
    ] {
        let mut reload = PackReload::default();
        reload.begin_session(3, &PackApplication::default());
        assert_eq!(reload.ticket(), joined);
        reload.phase = phase;
        reload.end_session();
        assert!(matches!(reload.take_result(), Some(Finished::Stale)));
        assert!(matches!(reload.phase, ReloadPhase::Idle));
        assert!(reload.error().is_none());
        assert!(reload.progress().is_some(), "the menu's packs still follow");
    }
}

/// Item facts kept past the session would compile into the menu's packs.
#[test]
fn a_scope_holds_server_facts_only_while_its_session_lasts() {
    let packs = PackApplication {
        item_components: Some(Arc::default()),
        ..PackApplication::default()
    };
    let mut reload = PackReload::default();
    reload.begin_session(3, &packs);
    assert!(Arc::ptr_eq(&reload.scope.inputs(), &packs.inputs));
    assert!(same_optional(&reload.scope.items(), &packs.item_components));
    reload.end_session();
    assert!(!Arc::ptr_eq(&reload.scope.inputs(), &packs.inputs));
    assert!(reload.scope.items().is_none());
}

/// The menu commits a pack selection once no error shows, so a join's reload must not hide the
/// failure of the selection before it.
#[test]
fn a_failure_stays_reported_until_a_publication_or_a_new_stack() {
    for publishes in [false, true] {
        let mut reload = PackReload::default();
        reload.request_globals(stack(&[]));
        reload.fail("broken".into(), None, None);
        reload.begin_session(1, &PackApplication::default());
        assert_eq!(reload.error(), Some("broken"));
        reload.start(
            Arc::new(assets::RuntimeAssets::diagnostic()),
            None,
            None,
            None,
            None,
        );
        assert!(matches!(reload.phase, ReloadPhase::Compiling { .. }));
        assert_eq!(reload.error(), Some("broken"));
        let compiled = reload.finish_compile();
        reload.await_gpu(Box::new(compiled));
        assert_eq!(reload.error(), Some("broken"));
        assert!(reload.progress().is_some());
        if publishes {
            assert!(matches!(reload.take_result(), Some(Finished::Ready(_))));
            reload.complete(Duration::ZERO);
            assert!(matches!(reload.phase, ReloadPhase::Idle));
            assert!(reload.progress().is_none());
        } else {
            reload.request_globals(stack(&[]));
            assert!(matches!(reload.phase, ReloadPhase::AwaitingGpu { .. }));
        }
        assert!(reload.error().is_none());
    }
}

/// Entering and leaving a world retires both the results in flight and the menu's cover.
#[test]
fn a_scope_change_makes_earlier_work_stale() {
    let mut reload = PackReload::default();
    reload.request_globals(stack(&[]));
    assert!(reload.loading_screen());
    let menu = reload.ticket();
    reload.begin_session(3, &PackApplication::default());
    assert!(reload.has_active_session());
    assert!(!reload.loading_screen());
    let joined = reload.ticket();
    assert_ne!(joined, menu);
    assert_eq!(joined.generation, 3);

    reload.request_globals(stack(&[]));
    assert!(reload.loading_screen());
    reload.end_session();
    assert!(!reload.has_active_session());
    assert!(!reload.loading_screen());
    assert!(reload.progress().is_some());
    assert_eq!(reload.ticket().generation, 0);
}
