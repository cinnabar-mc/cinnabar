use super::*;
use crate::movement::teleport_ack_wiring_tests::{authorized_ticker, wiring_app};
use bevy::ecs::system::RunSystemOnce;
use protocol::{LevelChunkEvent, LevelChunkMode, WorldEvent};
use session_world::ClientWorld;

/// A column at `x` whose lowest section is solid and the rest air.
fn mixed_column(x: i32) -> WorldEvent {
    let range = protocol::vanilla_dimension_range(0).unwrap();
    let lowest = i8::try_from(range.base_sub_chunk_y).unwrap() as u8;
    let mut payload = vec![9, 1, lowest, 1, 14, 1, 0];
    payload.extend(std::iter::repeat_n(0xff, range.sub_chunk_count - 1));
    payload.push(0);
    WorldEvent::LevelChunk(LevelChunkEvent {
        dimension: 0,
        x,
        z: 0,
        mode: LevelChunkMode::Inline { count: 1 },
        payload,
    })
}

/// Installs the resources used by world publication with a live fixture stream.
fn publication_app() -> bevy::prelude::App {
    let mut app = wiring_app(authorized_ticker(false), Default::default());
    app.insert_resource(NetworkHandle::<PackApplication>::disconnected())
        .init_resource::<ChunkRenderQueue>()
        .init_resource::<ChunkBiomeTints>()
        .init_resource::<ChunkUploadAcknowledgements>()
        .init_resource::<DiagnosticQuads>()
        .init_resource::<PublicationController>()
        .init_resource::<CaveVisibilityCache>()
        .init_resource::<bevy::diagnostic::FrameCount>()
        .init_resource::<client_interaction::block_use::BlockUseRuntime>()
        .init_resource::<Time<Virtual>>();
    #[cfg(feature = "acceptance")]
    app.insert_resource(AppMetrics(diagnostics::metrics::MetricsCollector::new()));
    app
}

#[test]
fn disconnect_retires_terrain_and_cracks_then_leaves_idle_resources_unchanged() {
    use bevy::prelude::DetectChanges;

    let mut app = publication_app();
    let world = app.world_mut();
    let drive = world.register_system(drive_world_stream);
    world.run_system(drive).unwrap();
    let snapshot = world
        .resource::<UiRuntimeResource>()
        .block_crack_snapshot()
        .unwrap()
        .clone();
    world
        .resource_mut::<ChunkRenderQueue>()
        .session_reset_pending = false;
    world.resource_mut::<ClientWorld>().session = None;
    world.clear_trackers();
    world.run_system(drive).unwrap();
    assert!(world.resource::<ChunkRenderQueue>().session_reset_pending);
    assert!(
        world
            .resource::<UiRuntimeResource>()
            .block_crack_snapshot()
            .is_none()
    );

    world.clear_trackers();
    world.run_system(drive).unwrap();
    assert!(!world.resource_ref::<UiRuntimeResource>().is_changed());
    assert!(!world.resource_ref::<ChunkRenderQueue>().is_changed());
    assert!(!world.resource_ref::<ClientWorld>().is_changed());

    // A snapshot can outlive the system's local terrain history.
    world
        .resource_mut::<UiRuntimeResource>()
        .project_block_cracks(snapshot);
    world.run_system(drive).unwrap();
    assert!(
        world
            .resource::<UiRuntimeResource>()
            .block_crack_snapshot()
            .is_none()
    );
}

/// A near column's highest air is queued for the renderer ahead of low far air.
#[test]
fn near_air_reaches_the_renderer_ahead_of_far_air_at_any_height() {
    const FAR: i32 = 7;
    let mut app = publication_app();
    let mut controller = app.world_mut().resource_mut::<PublicationController>();
    controller.begin_frame(std::time::Duration::from_secs(1));
    let allowance = controller.allowance();
    let mut client = app.world_mut().resource_mut::<ClientWorld>();
    let stream = client.stream_mut().unwrap();
    stream.set_far_terrain_enabled(true);
    stream.set_full_detail_radius(Some(2));
    stream.set_publication_allowance(allowance);
    stream.submit(1, mixed_column(0)).unwrap();
    stream.submit(2, mixed_column(FAR)).unwrap();
    let air = 2
        * (protocol::vanilla_dimension_range(0)
            .unwrap()
            .sub_chunk_count
            - 1);
    test_time::eventually("both columns' air is ready", || {
        stream.begin_frame_work();
        stream.poll([0.0; 3], 0);
        stream.pending_mesh_change_count() >= air
    });

    app.world_mut().run_system_once(drive_world_stream).unwrap();

    let queue = app.world().resource::<ChunkRenderQueue>();
    let distances = |x| {
        queue
            .removals
            .iter()
            .filter(move |(key, _)| key.x == x)
            .map(|(_, removal)| removal.priority.distance_squared())
    };
    assert_eq!(distances(0).count() + distances(FAR).count(), air);
    let last_near = distances(0).fold(0.0, f32::max);
    let first_far = distances(FAR).fold(f32::INFINITY, f32::min);
    assert!(last_near < first_far, "{last_near} follows {first_far}");
}
