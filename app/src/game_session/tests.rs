use super::*;
use crate::particles::drain_committed_particles;
use bevy::{
    ecs::system::RunSystemOnce,
    prelude::{App, World},
};
use gameplay::movement::{MovementOutboxReconciliation, MovementSource};
use protocol::BlobCacheStats;
use resource_pack::PackAdmission;
use std::sync::Arc;

const SESSION: u64 = 7;

fn failed(remote_close: bool) -> EndCause {
    EndCause::Failed {
        failure: "closed".to_owned(),
        remote_close,
    }
}

fn transferred() -> EndCause {
    EndCause::Transferred(TransferNotice {
        host: "next.example.net".to_owned(),
        port: 19132,
    })
}

fn every_cause() -> [EndCause; 7] {
    [
        EndCause::UserLeft,
        EndCause::Exiting,
        EndCause::Replaced,
        EndCause::Stopped,
        failed(false),
        failed(true),
        transferred(),
    ]
}

/// A played session holding a value in everything its end must clear.
fn live_session() -> App {
    let mut movement = MovementTicker::default();
    movement.reset(SESSION, 40, [0.0; 3]);
    movement.set_source(MovementSource::Physics);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([1.0, 64.0, 2.0], 40, true);
    let mut player = PlayerRuntime(player_state::PlayerState::new(SESSION));
    player
        .facts
        .install_block_breaking_mode(SESSION, true, true);
    let mut packs = ResourcePackAdmissionState::default();
    packs.replace_for_generation(
        SESSION,
        PackAdmission::Validated(resource_pack::validate_handoff(Default::default())),
    );
    let mut stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0, 64.0, 0.0],
        world_spawn_position: [0, 64, 0],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    stream
        .submit(
            1,
            protocol::WorldEvent::Particle(protocol::ParticleEvent::Level(
                protocol::LevelParticleEvent {
                    event_id: protocol_ids::LevelEvent::ParticlesDestroyBlock.wire_value(),
                    position: [0.5, 64.5, 0.5],
                    data: 1,
                },
            )),
        )
        .unwrap();
    let mut inbox = ParticleInbox::default();
    drain_committed_particles(&mut stream, &mut inbox);
    let mut app = App::new();
    app.insert_resource(ClientWorld {
        stream: Some(stream),
        pending_surface_spawn: Some([0, 0]),
        level_identity: Some(42),
        network_decode_errors: 5,
        client_blob_cache_enabled: true,
        client_blob_cache: BlobCacheStats {
            hits: 9,
            ..BlobCacheStats::default()
        },
        ..ClientWorld::default()
    })
    .insert_resource(packs)
    .insert_resource(UiRuntimeResource(UiRuntime::new(SESSION)))
    .insert_resource(player)
    .insert_resource(movement)
    .insert_resource(physics)
    .insert_resource(inbox)
    .init_resource::<FatalError>()
    .init_resource::<LocalPlayerFrameCarrier>()
    .init_resource::<InteractionOriginSnapshot>();
    app
}

fn admits_packs(world: &World) -> bool {
    let packs = world.resource::<ResourcePackAdmissionState>();
    matches!(packs.admission(), PackAdmission::Validated(_))
}

/// Takes the level sounds audio would still play.
fn take_level_sounds(world: &mut World) -> usize {
    world
        .resource_mut::<ParticleInbox>()
        .take_level_audio()
        .len()
}

/// Records `cause` as the network drain does.
fn record(world: &mut World, cause: EndCause) {
    let mut cause = Some(cause);
    world
        .run_system_once(move |mut state: SessionWorld| {
            state.ending().record(cause.take().unwrap(), 3);
        })
        .unwrap();
}

fn end(world: &mut World, cause: EndCause, generation: u64) {
    world
        .run_system_once(move |mut state: SessionWorld| state.end(&cause, generation))
        .unwrap();
}

/// A path that skipped one of these left the old session's data to the menu or the next world.
#[test]
fn every_cause_clears_the_same_session_state() {
    assert_eq!(take_level_sounds(live_session().world_mut()), 1);
    for cause in every_cause() {
        let name = format!("{cause:?}");
        let mut app = live_session();
        let world = app.world_mut();
        let mining = Arc::downgrade(&world.resource::<ClientWorld>().mining_filters);
        let digger = Arc::downgrade(&world.resource::<ClientWorld>().digger_filters);
        end(world, cause, SESSION + 1);

        let ended = world.resource::<ClientWorld>();
        assert!(ended.stream.is_none(), "{name}");
        assert_eq!(ended.level_identity, None, "{name}");
        assert_eq!(ended.pending_surface_spawn, None, "{name}");
        assert_eq!(ended.transfer_notice, None, "{name}");
        assert_eq!(ended.network_decode_errors, 0, "{name}");
        assert!(!ended.client_blob_cache_enabled, "{name}");
        assert_eq!(ended.client_blob_cache, BlobCacheStats::default(), "{name}");
        test_time::eventually("the ended session's tag programs released", || {
            mining.upgrade().is_none() && digger.upgrade().is_none()
        });
        assert_eq!(world.resource::<FatalError>().0, None, "{name}");
        assert!(!admits_packs(world), "{name}");
        assert_eq!(
            world.resource::<UiRuntimeResource>().session_id(),
            SESSION + 1,
            "{name}"
        );
        let facts = &world.resource::<PlayerRuntime>().facts;
        assert_eq!(facts.session_id(), SESSION + 1, "{name}");
        assert_eq!(facts.server_authoritative_block_breaking(), None, "{name}");
        assert!(
            !world.resource::<MovementTicker>().physics_is_authorized(),
            "{name}"
        );
        assert!(
            !world.resource::<LocalPhysicsController>().is_active(),
            "{name}"
        );
        assert_eq!(take_level_sounds(world), 0, "{name}");
    }
}

/// The browser returns to generation zero, which pack admission alone would treat as stale.
#[test]
fn returning_to_no_session_releases_the_servers_packs() {
    let mut app = live_session();
    let world = app.world_mut();
    assert!(admits_packs(world));
    end(world, EndCause::UserLeft, 0);
    assert!(!admits_packs(world));
    assert_eq!(world.resource::<UiRuntimeResource>().session_id(), 0);
}

/// The rest of the frame still drains commits against the world the network ended.
#[test]
fn a_recorded_end_quiesces_the_player_and_keeps_the_world() {
    for (cause, failure, transfer) in [
        (failed(true), Some("closed"), false),
        (
            EndCause::Stopped,
            Some("network session stopped unexpectedly"),
            false,
        ),
        (transferred(), None, true),
    ] {
        let name = format!("{cause:?}");
        let mut app = live_session();
        let world = app.world_mut();
        record(world, cause);
        assert_eq!(
            world.resource::<FatalError>().0.as_deref(),
            failure,
            "{name}"
        );
        let ended = world.resource::<ClientWorld>();
        assert_eq!(ended.transfer_notice.is_some(), transfer, "{name}");
        assert_eq!(ended.network_decode_errors, 3, "{name}");
        assert!(ended.stream.is_some(), "{name}");
        assert!(
            !world.resource::<MovementTicker>().physics_is_authorized(),
            "{name}"
        );
    }
}

/// Deactivating the ticker first would hide the server's close, and ending the recorded
/// session must not lose it.
#[test]
fn only_a_server_close_reaches_the_movement_outbox() {
    for cause in every_cause() {
        let name = format!("{cause:?}");
        let expected = if matches!(
            cause,
            EndCause::Failed {
                remote_close: true,
                ..
            }
        ) {
            MovementOutboxReconciliation::RemoteClosed
        } else {
            MovementOutboxReconciliation::NotAuthoritative
        };
        let mut app = live_session();
        let world = app.world_mut();
        record(world, cause);
        end(world, failed(false), SESSION + 1);
        assert_eq!(
            world.resource::<MovementTicker>().outbox_reconciliation(),
            expected,
            "{name}"
        );
    }
}
