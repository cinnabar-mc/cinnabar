use super::*;
use crate::particles::{ParticleInbox, drain_committed_particles};
use bevy::{
    ecs::{
        schedule::ScheduleConfigs,
        system::{RunSystemOnce, ScheduleSystem},
    },
    prelude::{App, IntoScheduleConfigs, Resource, Transform, Update},
};
use client_packs::resource_packs::PackApplication;
use client_presentation::{
    camera::{ServerCameraView, ViewContext},
    server_camera::ServerCameraInstructions,
};
use client_runtime::network::NetworkHandle;
use gameplay::movement::{MovementOutboxReconciliation, MovementSource};
use protocol::BlobCacheStats;
use resource_pack::PackAdmission;
use session_scope::{SessionScopeExt, SessionScoped};
use session_world::{ConnectionFacts, digger_registry::PendingRegistry};
use std::{
    sync::{Arc, LazyLock, Weak, mpsc},
    thread::{self, ThreadId},
};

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
        loopback: false,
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

/// A server pack over the smallest compiled entity assets.
fn entity_pack() -> Arc<assets::SessionEntityPack> {
    static ENTITIES: LazyLock<Arc<assets::RuntimeEntityAssets>> = LazyLock::new(|| {
        let (_pack, _, entities) = crate::tests::actor_rest_presentation::compiled_fixture(
            "1.0",
            1,
            assets::ActorPoseMode::CompiledLiteral,
        );
        entities
    });
    Arc::new(assets::SessionEntityPack {
        assets: Arc::clone(&ENTITIES),
        textures: Arc::from([]),
        bindings: Arc::from([]),
        equipment: None,
        material_report: None,
    })
}

/// A session resource that counts its restarts and can watch how its ended value is freed.
#[derive(Resource, Default)]
struct Probe {
    restarts: u32,
    started: bool,
    residue: Option<Residue>,
}

impl SessionScoped for Probe {
    fn next_session(&mut self) -> Self {
        Self {
            restarts: self.restarts + 1,
            ..Self::default()
        }
    }
}

/// Reports the thread that frees it, and whether the ended world's pack went first.
struct Residue {
    freed: mpsc::Sender<(ThreadId, bool)>,
    pack: Weak<assets::SessionEntityPack>,
}

impl Drop for Residue {
    fn drop(&mut self) {
        let pack_freed = self.pack.upgrade().is_none();
        let _ = self.freed.send((thread::current().id(), pack_freed));
    }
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
    let mut client_world = ClientWorld::with_stream(stream);
    let session = client_world.session_mut();
    session.pending_surface_spawn = Some([0, 0]);
    session.level_identity = Some(42);
    client_world.connection = ConnectionFacts {
        decode_errors: 5,
        blob_cache_enabled: true,
        blob_cache: BlobCacheStats {
            hits: 9,
            ..BlobCacheStats::default()
        },
        pack_entities: Some(entity_pack()),
        ..ConnectionFacts::default()
    };
    let mut app = App::new();
    app.insert_resource(client_world)
        .insert_resource(packs)
        .insert_resource(UiRuntimeResource(UiRuntime::new(SESSION)))
        .insert_resource(player)
        .insert_resource(movement)
        .insert_resource(physics)
        .insert_session_resource(inbox)
        .init_session_resource::<Probe>()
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
        let client_world = world.resource::<ClientWorld>();
        let session = client_world.session.as_ref().unwrap();
        let mining = Arc::downgrade(&session.mining_filters);
        let digger = Arc::downgrade(&session.digger_filters);
        let pack = Arc::downgrade(client_world.connection.pack_entities.as_ref().unwrap());
        end(world, cause, SESSION + 1);

        let ended = world.resource::<ClientWorld>();
        assert!(ended.session.is_none(), "{name}");
        assert_eq!(ended.connection.transfer_notice, None, "{name}");
        assert_eq!(ended.connection.decode_errors, 0, "{name}");
        assert!(!ended.connection.blob_cache_enabled, "{name}");
        assert_eq!(
            ended.connection.blob_cache,
            BlobCacheStats::default(),
            "{name}"
        );
        assert!(ended.connection.pack_entities.is_none(), "{name}");
        test_time::eventually("the ended session's tag programs and pack released", || {
            mining.upgrade().is_none() && digger.upgrade().is_none() && pack.upgrade().is_none()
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

/// Ending hands back the whole world, forgets its connection and keeps what outlives both.
#[test]
fn ending_returns_the_whole_world_and_keeps_process_assets() {
    let mut app = live_session();
    let mut world = app.world_mut().resource_mut::<ClientWorld>();
    let runtime_assets = Arc::clone(&world.runtime_assets);
    let entity_assets = Arc::clone(&entity_pack().assets);
    world.entity_assets = Some(Arc::clone(&entity_assets));
    world.terrain_resource_identity = [7; 32];
    world.connection.resume.enter_world(0);
    world.connection.transfer_notice = Some(TransferNotice {
        host: "next.example.net".to_owned(),
        port: 19132,
        loopback: false,
    });
    let actors = world.stream().unwrap().authority().actor_session_id();

    let ended = world.end_session().expect("the played world comes back");
    assert_eq!(ended.stream.authority().actor_session_id(), actors);
    assert_eq!(ended.level_identity, Some(42));
    assert_eq!(ended.pending_surface_spawn, Some([0, 0]));

    let ClientWorld {
        runtime_assets: kept_runtime,
        entity_assets: kept_entities,
        terrain_resource_identity,
        connection:
            ConnectionFacts {
                resume,
                transfer_notice,
                decode_errors,
                blob_cache_enabled,
                blob_cache,
                pack_entities,
            },
        session,
    } = &*world;
    assert!(Arc::ptr_eq(kept_runtime, &runtime_assets));
    assert!(Arc::ptr_eq(kept_entities.as_ref().unwrap(), &entity_assets));
    assert_eq!(*terrain_resource_identity, [7; 32]);
    assert!(!resume.returning(2));
    assert_eq!(*transfer_notice, None);
    assert_eq!(*decode_errors, 0);
    assert!(!blob_cache_enabled);
    assert_eq!(*blob_cache, BlobCacheStats::default());
    assert!(pack_entities.is_none());
    assert!(session.is_none());
    assert!(world.end_session().is_none(), "a second end finds no world");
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
        assert_eq!(
            ended.connection.transfer_notice.is_some(),
            transfer,
            "{name}"
        );
        assert_eq!(ended.connection.decode_errors, 3, "{name}");
        assert!(ended.session.is_some(), "{name}");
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

/// The browser returns to generation zero, so a restart must not depend on a fresh generation.
#[test]
fn every_cause_restarts_session_resources_once() {
    for generation in [SESSION + 1, 0] {
        for cause in every_cause() {
            let name = format!("{cause:?} to {generation}");
            let mut app = live_session();
            let world = app.world_mut();
            world.resource_mut::<Probe>().started = true;
            end(world, cause, generation);
            let probe = world.resource::<Probe>();
            assert_eq!((probe.restarts, probe.started), (1, false), "{name}");
        }
    }
}

/// Committed drains still read the ended world, so its session resources wait for the host.
#[test]
fn a_recorded_end_restarts_session_resources_only_when_the_host_ends_it() {
    for cause in every_cause() {
        let name = format!("{cause:?}");
        let mut app = live_session();
        let world = app.world_mut();
        record(world, cause);
        assert_eq!(world.resource::<Probe>().restarts, 0, "{name}");
        end(world, failed(false), SESSION + 1);
        assert_eq!(world.resource::<Probe>().restarts, 1, "{name}");
    }
}

/// The browser frees a third retired batch on the frame, so one end must not spend two.
#[test]
fn an_end_frees_the_world_and_its_resources_in_one_batch_off_the_frame() {
    let (freed, reports) = mpsc::channel();
    let mut app = live_session();
    let world = app.world_mut();
    let connection = &world.resource::<ClientWorld>().connection;
    let pack = Arc::downgrade(connection.pack_entities.as_ref().unwrap());
    world.resource_mut::<Probe>().residue = Some(Residue { freed, pack });
    end(world, EndCause::UserLeft, SESSION + 1);
    assert!(world.resource::<Probe>().residue.is_none());

    let mut report = None;
    test_time::eventually("the ended resource released", || {
        report = report.or_else(|| reports.try_recv().ok());
        report.is_some()
    });
    let (thread, pack_freed) = report.unwrap();
    assert_ne!(thread, thread::current().id());
    assert!(pack_freed, "the world leads the batch its resources join");
}

/// A start queued by the system that ended the old session must outlive that end's restart.
#[test]
fn a_replacement_started_by_the_ending_system_survives_the_restart() {
    let mut app = live_session();
    let world = app.world_mut();
    world
        .run_system_once(|mut state: SessionWorld| {
            state.end(&EndCause::Replaced, SESSION + 1);
            let experiences = &mut state.runtime.session.experiences;
            experiences.select_destination("next.example.net:19132");
            let mut movement = MovementTicker::default();
            movement.reset(SESSION + 1, 0, [0.0; 3]);
            state.commands.insert_resource(movement);
            state
                .commands
                .insert_resource(NetworkHandle::<PackApplication>::connected(
                    client_session::NetworkHandle::disconnected(),
                    "next-session".into(),
                ));
            state.commands.insert_resource(Probe {
                started: true,
                ..Probe::default()
            });
        })
        .unwrap();

    let ui = world.resource::<UiRuntimeResource>();
    assert_eq!(
        ui.session.experiences.audience.as_deref(),
        Some("next.example.net:19132")
    );
    assert_eq!(
        world.resource::<MovementTicker>().session_generation(),
        SESSION + 1
    );
    let network = world.resource::<NetworkHandle<PackApplication>>();
    assert_eq!(
        network.core_socket_dir(),
        Some(std::path::Path::new("next-session"))
    );
    assert!(world.resource::<Probe>().started);
}

/// The page can hand over a network that already holds StartGame, which ingress then reads in the
/// frame that ended the old session.
#[test]
fn a_join_restarts_session_resources_before_the_same_frames_ingress() {
    fn replace(mut state: SessionWorld) {
        state.end(&EndCause::Replaced, SESSION + 1);
    }
    fn start(mut probe: ResMut<Probe>) {
        probe.started = true;
    }
    fn run(systems: ScheduleConfigs<ScheduleSystem>) -> (u32, bool) {
        let mut app = live_session();
        app.add_systems(Update, systems);
        app.update();
        let probe = app.world().resource::<Probe>();
        (probe.restarts, probe.started)
    }
    assert_eq!(run(end_before_ingress(replace, start)), (1, true));
    assert_eq!(
        run((replace, start).chain_ignore_deferred()),
        (1, false),
        "without the barrier the restart erases the new session"
    );
}

/// Gives the session a server camera holding a pose and a fade, its instructions still retained.
fn hold_server_camera(world: &mut World) {
    let events = [
        protocol::CameraEvent::Presets(
            vec![protocol::CameraPreset {
                name: "minecraft:free".into(),
                ..Default::default()
            }]
            .into(),
        ),
        protocol::CameraEvent::Instruction(Box::new(protocol::CameraInstructionEvent {
            set: Some(protocol::CameraSetInstruction {
                preset_id: 0,
                ease: None,
                position: Some([10.0, 20.0, 30.0]),
                rotation_degrees: None,
                facing_position: None,
                view_offset: None,
                entity_offset: None,
                default_preset: None,
                remove_ignore_starting_values: false,
            }),
            fade: Some(protocol::CameraFadeInstruction {
                time: Some(protocol::CameraFadeTimes {
                    fade_in_seconds: 0.0,
                    hold_seconds: 60.0,
                    fade_out_seconds: 0.0,
                }),
                color: None,
            }),
            ..Default::default()
        })),
    ];
    let context = ViewContext {
        base: Transform::IDENTITY,
        subject: Transform::IDENTITY,
        base_fov: 90.0,
        actors: &|_| None,
    };
    let mut view = ServerCameraView::default();
    let mut instructions = ServerCameraInstructions::default();
    for (sequence, event) in (1..).zip(events) {
        view.apply(sequence, &event, &context);
        instructions.admit(
            SESSION,
            0,
            [client_world::CommittedCameraEvent { sequence, event }],
        );
    }
    world
        .insert_session_resource(view)
        .insert_session_resource(instructions);
}

/// The view followed a clock that only StartGame moves, so the menu and the next connecting screen
/// kept the ended server's camera and fade.
#[test]
fn an_end_drops_the_servers_camera_before_another_session_starts() {
    for cause in every_cause() {
        let name = format!("{cause:?}");
        let mut app = live_session();
        let world = app.world_mut();
        hold_server_camera(world);
        let held = world.resource::<ServerCameraView>();
        assert!(held.controls_view_pose() && held.fade_overlay().is_some());
        let epoch = held.camera_reanchor_epoch();

        end(world, cause, SESSION + 1);

        let view = world.resource::<ServerCameraView>();
        assert!(!view.controls_view_pose(), "{name}");
        assert_eq!(view.fade_overlay(), None, "{name}");
        assert_ne!(view.camera_reanchor_epoch(), epoch, "{name}");
        let instructions = world.resource::<ServerCameraInstructions>();
        assert!(instructions.is_empty(), "{name}");
        assert_eq!(instructions.session_generation(), None, "{name}");
        assert_eq!(instructions.admitted_total(), 2, "{name}");
        assert_eq!(instructions.resets(), 1, "{name}");
    }
}

/// A registry still compiling belongs to the session that received it.
#[test]
fn ending_a_session_discards_its_pending_registry_preparation() {
    let (release, wait) = mpsc::channel::<()>();
    let registry = client_session::SequencedWorldEvent {
        session_generation: simulation_clock::identity::SessionGeneration::new(SESSION),
        sequence: protocol::identity::FifoSequence::new(19),
        event: protocol::WorldEvent::ItemActor(protocol::ItemActorEvent::Registry(
            protocol::ItemRegistryEvent {
                entries: Arc::new([]),
            },
        )),
    };
    let pending = PendingRegistry::start(registry, Arc::default(), |compile| {
        thread::spawn(move || {
            let _ = wait.recv();
            compile();
        });
    });
    let mut app = live_session();
    let world = app.world_mut();
    let mut client_world = world.resource_mut::<ClientWorld>();
    client_world.session_mut().pending_digger_registry = Some(pending);

    end(world, EndCause::Replaced, SESSION + 1);

    release.send(()).unwrap();
    assert!(world.resource::<ClientWorld>().session.is_none());
    assert_eq!(
        world.resource::<UiRuntimeResource>().session_id(),
        SESSION + 1
    );
    assert!(world.resource::<FatalError>().0.is_none());
}
