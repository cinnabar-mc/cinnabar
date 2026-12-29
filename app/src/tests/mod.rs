#[cfg(not(feature = "acceptance"))]
use crate::acceptance::AcceptanceRun;
#[cfg(feature = "acceptance")]
use ::acceptance::AcceptanceRun;
use assets::RuntimeAssets;
use bevy::prelude::{
    App, AppExit, IntoScheduleConfigs, MinimalPlugins, Quat, Transform, Update, Vec3,
};
use bevy::window::WindowCloseRequested;
use bridge::{bridge_endpoint_exists, session_endpoint_path as bridge_endpoint_path};
use client_state::PlayerRuntime;
use meshing::{
    ChunkMesh, DiagnosticGeometryCount, DiagnosticGeometrySummary, FaceConnectivity,
    PackedModelDrawRef, PackedModelRef, PackedQuadLighting,
};
use protocol::{
    BiomeDefinitionEvent, BiomeDefinitionsEvent, BlockUpdateEvent, LevelChunkEvent, LevelChunkMode,
    PlayerMovementCorrectionEvent, SubChunkBatchEvent, SubChunkEntryEvent, SubChunkResult,
    WorldBootstrap, WorldEvent,
};
use render_model::VisibilityKeyDigest;
use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use world::{LightSolveError, SubChunkKey};
use {
    render::ChunkRenderPlugin,
    render_scene::{
        ChunkBiomeTints, ChunkRenderApplySet, ChunkRenderQueue, ChunkUploadPriority,
        PresentedFrameAck, RenderViewCohort, TargetRenderExpectation, VisibilityDiagnosticsInput,
    },
};

fn actor_snapshot(spawn: protocol::ActorSpawnEvent) -> client_world::ActorSnapshot {
    let runtime = spawn.runtime_id;
    let position = spawn.position;
    let mut stream = chunk_pipeline::WorldStream::new_with_assets(
        WorldBootstrap {
            dimension: spawn.dimension,
            local_player_runtime_id: 0,
            local_player_unique_id: 0,
            player_position: spawn.position,
            world_spawn_position: [0; 3],
            air_network_id: protocol::air_network_id(false),
            block_network_ids_are_hashes: false,
        },
        Arc::new(RuntimeAssets::diagnostic()),
        spawn.position,
        None,
    );
    stream
        .submit(1, WorldEvent::Actor(protocol::ActorEvent::Spawn(spawn)))
        .unwrap();
    stream.poll(position, 0);
    stream
        .authority()
        .actor(runtime)
        .expect("spawn committed")
        .clone()
}

use acceptance::committed_control::refresh_mutation_anchor_from_committed_control;
use chunk_pipeline::{ViewCohortStatus, WorldMeshChange, WorldStream, WorldStreamFatalError};
use client_world::{CommittedControlEvent, PublisherViewGeometry, ViewCohort};
use diagnostics::markers::{ACCEPTANCE_RUNTIME_METADATA, MUTATION_COORDINATE, WORLD_READY};
use diagnostics::metrics::{
    DiagnosticQuadTracker, MetricsCollector, TransparentSortMetricsSnapshot,
};
use {
    crate::runtime::network::session::NetworkControlEvent,
    client_session::{SequencedWorldEvent, WorldIngress},
};
use {
    crate::runtime::{
        shutdown::{exit_on_window_close_requested, fatal_runtime_exit, window_close_exit},
        telemetry::{refresh_diagnostic_attribution, update_visibility_diagnostics},
        world::{apply_committed_control, flush_sub_chunk_requests, startup_biome_tints},
    },
    client_runtime::{
        endpoint::{preflight_bridge_endpoint, resolve_socket_dir_from},
        ingress::{
            OUTBOUND_SEND_BUDGET_PER_FRAME, WORLD_INGRESS_DRAIN_BUDGET, WorldIngressDrain,
            drain_network_controls, drain_network_ingress,
        },
        shutdown::{ShutdownWatchdog, TeardownWatchdog, arm_shutdown_watchdog},
    },
    session_world::{
        bedrock_camera_rotation, camera_sub_chunk_key, record_fatal_error, synchronize_biome_tints,
        visibility::{CaveVisibilityCache, apply_added_chunk_visibility, remove_chunk_visibility},
        world_stream_fatal_message,
    },
};
use {
    acceptance::mutation::{
        MutationTracker, deterministic_mutation_coordinate, world_ready_markers,
    },
    acceptance::world_ready::{
        WORLD_READY_QUIET_INTERVAL, WorldReadySettler, WorldReadySnapshot, WorldReadyWork,
        mutation_look_target, orient_acceptance_camera, orient_mutation_camera,
    },
    acceptance::{AcceptanceExitDecision, TRANSPARENT_PRESENTATION_EXIT_GRACE},
};

const DESTINATION_COHORT: ViewCohort = ViewCohort {
    dimension: 0,
    center: [65, 65],
    radius: 16,
    publisher_geometry: Some(PublisherViewGeometry {
        center_blocks: [1_040, 1_040],
        radius_blocks: 256,
    }),
};

const SOURCE_COHORT: ViewCohort = ViewCohort {
    dimension: 0,
    center: [0, 0],
    radius: 16,
    publisher_geometry: Some(PublisherViewGeometry {
        center_blocks: [0, 0],
        radius_blocks: 256,
    }),
};

fn exact_destination_status() -> ViewCohortStatus {
    ViewCohortStatus {
        target: DESTINATION_COHORT,
        committed: Some(DESTINATION_COHORT),
        publisher_epoch: 1,
        expected: 797,
        required_hash: 0x9abc,
        loaded_target: 797,
        missing_target: 0,
        foreign_loaded: 0,
        foreign_requested: 0,
        foreign_resident: 0,
        resident_count: 9_000,
        resident_hash: 0x1234,
        known_air_count: 1_000,
        known_air_hash: 0x5678,
    }
}

fn proposed_render_expectation(
    render_ready_at: Instant,
    manifest: impl IntoIterator<Item = (SubChunkKey, u64)>,
) -> TargetRenderExpectation {
    TargetRenderExpectation {
        cohort: RenderViewCohort::new(
            DESTINATION_COHORT.dimension,
            DESTINATION_COHORT.center,
            DESTINATION_COHORT.radius,
        ),
        source_cohort: Some(RenderViewCohort::new(
            SOURCE_COHORT.dimension,
            SOURCE_COHORT.center,
            SOURCE_COHORT.radius,
        )),
        target_columns: None,
        manifest: Arc::from(manifest.into_iter().collect::<Vec<_>>()),
        view_generation: 0,
        render_ready_at,
    }
}

fn presented_acknowledgement(
    expectation: &TargetRenderExpectation,
    frame_sequence: u64,
    present_after_ready: Duration,
    gpu_after_ready: Duration,
) -> PresentedFrameAck {
    PresentedFrameAck {
        cohort: expectation.cohort,
        frame_sequence,
        allocation_manifest: Arc::clone(&expectation.manifest),
        visible_allocation_manifest: Arc::clone(&expectation.manifest),
        drawn_manifest: Arc::clone(&expectation.manifest),
        view_generation: expectation.view_generation,
        render_ready_at: expectation.render_ready_at,
        present_returned_at: expectation.render_ready_at + present_after_ready,
        gpu_completed_at: expectation.render_ready_at + gpu_after_ready,
        missing_target_instances: 0,
        unexpected_target_instances: 0,
        source_instances: 0,
        foreign_instances: 0,
        stale_generation_instances: 0,
        orphan_allocations: 0,
        transparent_sort_generation: 17,
    }
}

pub(crate) mod actor_frame_allocations;
mod actor_pack_publication;
pub(crate) mod actor_rest_presentation;
mod allocation_stats;
mod armor_render_regression;
mod audio;
mod audio_camera;
mod camera;
mod camera_controls;
mod cohort_epoch;
mod core;
mod remote_equipment_path;

mod actor_presentation;
mod crafting_authority_schedule;
mod finish;
#[cfg(feature = "reports")]
mod frame_cost_bench;
pub(crate) mod gameplay_click;
mod input_publication;
mod inventory;
mod inventory_close_order;
mod inventory_publication_allocations;
mod inventory_reopen;
mod inventory_schedule;
mod inventory_secondary_input;
mod menu_scene;
mod pack_entity_metadata;
mod player_animation;
mod publication;
mod runtime_metrics;
mod shader_pack_inputs;

mod viewmodel_presentation;

use core::{complete_world_stream_decodes, overworld_biome_payload, settled_world_snapshot};

/// Receives `events`, numbered from `first`, through the real world ingress.
pub(crate) fn receive_world_events(
    world: &mut bevy::prelude::World,
    session: u64,
    first: u64,
    events: impl IntoIterator<Item = protocol::WorldEvent>,
) {
    use client_packs::resource_packs::PackApplication;
    use client_runtime::network::NetworkHandle;
    world.init_resource::<client_runtime::pack_admission::ResourcePackAdmissionState>();
    world.init_resource::<client_runtime::publication::PublicationController>();
    world.init_resource::<render_scene::ChunkUploadAcknowledgements>();
    world.init_resource::<client_presentation::local_player::LocalAvatarPresentation>();
    world.init_resource::<client_interaction::movement::PhysicsAuthorityGate>();
    let (sender, receiver) = tokio::sync::mpsc::channel(16);
    for (sequence, event) in (first..).zip(events) {
        sender
            .try_send(client_session::WorldIngress::Event(
                client_session::SequencedWorldEvent {
                    session_generation: simulation_clock::identity::SessionGeneration::new(session),
                    sequence: protocol::identity::FifoSequence::new(sequence),
                    event,
                },
            ))
            .unwrap();
    }
    *world
        .resource_mut::<NetworkHandle<PackApplication>>()
        .world_events_mut() = receiver;
    // A slow frame's time budget leaves events for the next one.
    while world
        .resource::<NetworkHandle<PackApplication>>()
        .pending_event_count()
        > 0
    {
        world
            .run_system_cached(crate::runtime::network::receive_network_events)
            .unwrap();
        assert_eq!(world.resource::<session_world::FatalError>().0, None);
    }
}

/// Runs a fixture command against the same player and UI resources used by scheduled systems.
pub(crate) fn with_ui_player<T>(
    app: &mut App,
    command: impl FnOnce(&mut client_ui::ui_runtime::UiRuntime, &mut PlayerRuntime) -> T,
) -> T {
    app.world_mut()
        .resource_scope(|world, mut player: bevy::prelude::Mut<PlayerRuntime>| {
            command(
                &mut world.resource_mut::<client_shell::ui_resources::UiRuntimeResource>(),
                &mut player,
            )
        })
}
