use protocol::identity::FifoSequence;
use simulation_clock::identity::SessionGeneration;
use {super::*, acceptance::committed_control::acceptance_surface_anchor};
#[test]
fn deterministic_mutation_coordinate_is_visible_above_the_surface_anchor() {
    assert_eq!(
        deterministic_mutation_coordinate([10.5, 72.62, -5.5], [10, -6]),
        [14, 71, -6]
    );
}

#[test]
fn remote_acceptance_anchors_the_mutation_to_the_live_player_not_world_spawn() {
    assert_eq!(
        acceptance_surface_anchor([-1351.25, 92.62, 1647.75]),
        [-1352, 1647]
    );
}

#[test]
fn mutation_look_target_centers_the_block_before_world_ready_visibility_sampling() {
    assert_eq!(
        mutation_look_target(Some([14, 71, -6])),
        Some(Vec3::new(14.5, 71.5, -5.5))
    );
    assert_eq!(mutation_look_target(None), None);
}

#[test]
fn acceptance_orients_a_normal_camera_toward_the_mutation_before_readiness() {
    let mut camera = Transform::from_xyz(10.5, 73.0, -5.5);
    assert!(orient_mutation_camera(&mut camera, Some([14, 71, -6])));
    let forward = camera.rotation * Vec3::NEG_Z;
    let expected = (Vec3::new(14.5, 71.5, -5.5) - camera.translation).normalize();
    assert!(forward.abs_diff_eq(expected, 0.0001));
}
#[test]
fn candidate_startup_capture_does_not_override_the_gameplay_camera() {
    let mut capture_only = client_presentation::camera::AutoFly::with_startup_capture(false, true);
    let mut camera = Transform::from_xyz(10.5, 73.0, -5.5);
    let original = camera;

    assert!(!orient_acceptance_camera(
        &mut capture_only,
        &mut camera,
        Some([14, 71, -6]),
    ));
    assert_eq!(camera, original);
}

#[test]
fn auto_fly_keeps_acceptance_camera_ownership_while_presentation_is_paused() {
    let mut auto_fly = client_presentation::camera::AutoFly::new(true);
    auto_fly.pause_for_stable_presentation();
    let mut camera = Transform::from_xyz(10.5, 73.0, -5.5);

    assert!(orient_acceptance_camera(
        &mut auto_fly,
        &mut camera,
        Some([14, 71, -6]),
    ));
    let forward = camera.rotation * Vec3::NEG_Z;
    let expected = (Vec3::new(14.5, 71.5, -5.5) - camera.translation).normalize();
    assert!(forward.abs_diff_eq(expected, 0.0001));
}

#[test]
fn world_ready_markers_require_radius_rendering_and_include_the_exact_coordinate() {
    let mut snapshot = settled_world_snapshot();
    snapshot.received_radius_chunks = Some(17);
    assert_eq!(world_ready_markers(snapshot), None);
    snapshot.received_radius_chunks = Some(16);
    snapshot.publisher_radius_chunks = Some(8);
    snapshot.rendered_sub_chunks = 0;
    assert_eq!(world_ready_markers(snapshot), None);
    snapshot.rendered_sub_chunks = 2;
    assert_eq!(
        world_ready_markers(snapshot),
        Some([
            format!("{MUTATION_COORDINATE}=14,71,-6"),
            format!("{WORLD_READY} radius=16 rendered=2 resident=3 visible=1"),
        ])
    );

    snapshot.publisher_radius_chunks = Some(17);
    assert!(world_ready_markers(snapshot).is_some());

    snapshot.cohort = None;
    assert_eq!(world_ready_markers(snapshot), None);
}

#[test]
fn world_ready_binds_to_all_177_members_of_a_raw_120_publisher_cohort() {
    let target = ViewCohort::from_publisher(0, [-1350, 80, 1634], 120);
    let mut status = ViewCohortStatus {
        target,
        committed: Some(target),
        publisher_epoch: 1,
        expected: 177,
        required_hash: 0x120,
        loaded_target: 177,
        missing_target: 0,
        foreign_loaded: 0,
        foreign_requested: 0,
        foreign_resident: 0,
        source_leftover: 0,
        resident_count: 3,
        resident_hash: 1,
        known_air_count: 0,
        known_air_hash: 0,
    };
    let mut snapshot = settled_world_snapshot();
    snapshot.received_radius_chunks = Some(16);
    snapshot.publisher_radius_chunks = Some(8);
    snapshot.cohort = Some(status);

    assert!(world_ready_markers(snapshot).is_some());

    status.loaded_target = 176;
    status.missing_target = 1;
    snapshot.cohort = Some(status);
    assert_eq!(world_ready_markers(snapshot), None);
}

#[test]
fn readiness_accepts_a_server_capped_radius_acknowledgement() {
    let mut snapshot = settled_world_snapshot();
    snapshot.received_radius_chunks = Some(8);
    snapshot.publisher_radius_chunks = Some(8);
    assert!(world_ready_markers(snapshot).is_some());
}

#[test]
fn world_ready_markers_are_withheld_for_every_pending_stage_and_an_unclean_target() {
    let pending_stages = [
        (
            "network commands",
            WorldReadyWork {
                network_commands: 1,
                ..Default::default()
            },
        ),
        (
            "admitted world events",
            WorldReadyWork {
                admitted_world_events: 1,
                ..Default::default()
            },
        ),
        (
            "queued decode",
            WorldReadyWork {
                queued_decode_jobs: 1,
                ..Default::default()
            },
        ),
        (
            "in-flight decode",
            WorldReadyWork {
                in_flight_decode_jobs: 1,
                ..Default::default()
            },
        ),
        (
            "completed decode",
            WorldReadyWork {
                completed_decode_results: 1,
                ..Default::default()
            },
        ),
        (
            "pending mesh",
            WorldReadyWork {
                pending_mesh_jobs: 1,
                ..Default::default()
            },
        ),
        (
            "pending light",
            WorldReadyWork {
                pending_light_jobs: 1,
                ..Default::default()
            },
        ),
        (
            "in-flight light",
            WorldReadyWork {
                in_flight_light_jobs: 1,
                ..Default::default()
            },
        ),
        (
            "terminal light failure",
            WorldReadyWork {
                terminal_light_failures: 1,
                ..Default::default()
            },
        ),
        (
            "in-flight mesh",
            WorldReadyWork {
                in_flight_mesh_jobs: 1,
                ..Default::default()
            },
        ),
        (
            "mesh changes",
            WorldReadyWork {
                pending_mesh_changes: 1,
                ..Default::default()
            },
        ),
        (
            "outbound requests",
            WorldReadyWork {
                outbound_requests: 1,
                ..Default::default()
            },
        ),
        (
            "outstanding sub-chunks",
            WorldReadyWork {
                outstanding_sub_chunks: 1,
                ..Default::default()
            },
        ),
        (
            "retry requests",
            WorldReadyWork {
                pending_retry_requests: 1,
                ..Default::default()
            },
        ),
        (
            "render queue",
            WorldReadyWork {
                render_queue_items: 1,
                ..Default::default()
            },
        ),
        (
            "GPU acknowledgements",
            WorldReadyWork {
                pending_gpu_acknowledgements: 1,
                ..Default::default()
            },
        ),
        (
            "unacknowledged meshes",
            WorldReadyWork {
                unacknowledged_meshes: 1,
                ..Default::default()
            },
        ),
    ];
    for (stage, work) in pending_stages {
        let mut snapshot = settled_world_snapshot();
        snapshot.work = work;
        assert_eq!(world_ready_markers(snapshot), None, "pending {stage}");
    }

    let mut transport_backlog = settled_world_snapshot();
    transport_backlog.work.network_events = client_session::WORLD_EVENT_CAPACITY;
    assert!(
        world_ready_markers(transport_backlog).is_some(),
        "a concurrently refilled socket FIFO is not admitted client-world work"
    );

    let mut target_not_rendered = settled_world_snapshot();
    target_not_rendered.mutation_target_rendered = false;
    assert_eq!(world_ready_markers(target_not_rendered), None);

    let mut target_not_visible = settled_world_snapshot();
    target_not_visible.mutation_target_visible = false;
    assert_eq!(world_ready_markers(target_not_visible), None);

    let mut target_not_clean = settled_world_snapshot();
    target_not_clean.mutation_target_clean = false;
    assert_eq!(world_ready_markers(target_not_clean), None);
}

#[test]
fn world_ready_requires_a_stable_quiet_interval_and_resets_when_work_reappears() {
    let started = Instant::now();
    let snapshot = settled_world_snapshot();
    let mut settler = WorldReadySettler::default();

    assert_eq!(settler.observe(snapshot, started), None);
    assert_eq!(
        settler.observe(
            snapshot,
            started + WORLD_READY_QUIET_INTERVAL - Duration::from_millis(1)
        ),
        None
    );

    let mut busy = snapshot;
    busy.work.pending_mesh_jobs = 1;
    assert_eq!(
        settler.observe(busy, started + WORLD_READY_QUIET_INTERVAL),
        None
    );

    let restarted = started + WORLD_READY_QUIET_INTERVAL + Duration::from_millis(1);
    assert_eq!(settler.observe(snapshot, restarted), None);
    let mut changed = snapshot;
    changed.rendered_sub_chunks += 1;
    assert_eq!(
        settler.observe(changed, restarted + WORLD_READY_QUIET_INTERVAL),
        None,
        "a changing candidate is not yet stable"
    );
    assert_eq!(
        settler.observe(changed, restarted + WORLD_READY_QUIET_INTERVAL * 2),
        world_ready_markers(changed)
    );
}

#[test]
fn world_ready_quiet_interval_ignores_transport_and_readiness_ingress_depth() {
    let started = Instant::now();
    let mut snapshot = settled_world_snapshot();
    snapshot.work.network_events = 31;
    let mut settler = WorldReadySettler::default();

    assert_eq!(settler.observe(snapshot, started), None);
    snapshot.work.network_events = 32;
    assert_eq!(
        settler.observe(snapshot, started + WORLD_READY_QUIET_INTERVAL),
        world_ready_markers(snapshot)
    );

    snapshot.work.readiness_events = 1;
    assert_eq!(
        settler.observe(snapshot, started + WORLD_READY_QUIET_INTERVAL * 2),
        world_ready_markers(snapshot)
    );
}

#[test]
fn mutation_tracker_closes_latency_only_on_the_target_gpu_acknowledgement() {
    let coordinate = [14, 71, -6];
    let observed_at = Instant::now();
    let mut tracker = MutationTracker::armed(coordinate, observed_at);
    let target_update = WorldEvent::BlockUpdates(vec![BlockUpdateEvent {
        dimension: 0,
        position: coordinate,
        layer: 0,
        network_id: 7,
    }]);
    assert!(tracker.observe(&target_update, observed_at));

    let target_key = SubChunkKey::new(0, 0, 4, -1);
    assert_eq!(
        tracker.acknowledge(
            SubChunkKey::new(0, 1, 4, -1),
            observed_at,
            observed_at + Duration::from_millis(25),
        ),
        None
    );
    assert_eq!(
        tracker.acknowledge(
            target_key,
            observed_at - Duration::from_millis(1),
            observed_at + Duration::from_millis(25),
        ),
        None
    );
    assert_eq!(
        tracker.acknowledge(
            target_key,
            observed_at + Duration::from_millis(1),
            observed_at + Duration::from_millis(75),
        ),
        Some(Duration::from_millis(75))
    );
    assert_eq!(tracker.visible_count(), 1);
}

#[test]
fn exact_light_fatal_message_is_stage_independent() {
    let fatal = WorldStreamFatalError::LightSolve {
        key: SubChunkKey::new(0, -3, 12, 9),
        error: LightSolveError::QueueLimitExceeded { max: 1_000_000 },
    };
    let expected = "world stream fatal: light solve failed for SubChunkKey { dimension: 0, x: -3, y: 12, z: 9 }: light solve queue exceeded limit 1000000";

    for _world_ready in [false, true] {
        let mut fatal_error = None;
        record_fatal_error(&mut fatal_error, world_stream_fatal_message(fatal));
        assert_eq!(fatal_error.as_deref(), Some(expected));
    }
}

#[test]
fn world_ingress_drain_stops_at_transfer_barrier_without_consuming_replacement_events() {
    let (sender, mut receiver) = tokio::sync::mpsc::channel(4);
    sender
        .try_send(WorldIngress::Event(SequencedWorldEvent {
            session_generation: SessionGeneration::new(7),
            sequence: FifoSequence::new(1),
            event: WorldEvent::ChunkRadiusUpdated(16),
        }))
        .unwrap();
    sender
        .try_send(WorldIngress::FastTransferBarrier {
            session_generation: SessionGeneration::new(7),
            sequence: FifoSequence::new(2),
            action_sequence: 11,
        })
        .unwrap();
    sender
        .try_send(WorldIngress::Event(SequencedWorldEvent {
            session_generation: SessionGeneration::new(7),
            sequence: FifoSequence::new(3),
            event: WorldEvent::ChunkRadiusUpdated(8),
        }))
        .unwrap();

    let now = Instant::now();
    let mut drain = WorldIngressDrain::new(now + WORLD_INGRESS_DRAIN_BUDGET);
    let mut pending = std::collections::VecDeque::new();
    let drained: Vec<_> = std::iter::from_fn(|| {
        drain
            .next(&mut receiver, &mut pending, None, || now)
            .unwrap()
    })
    .collect();

    assert!(matches!(
            drained.as_slice(),
            [
                WorldIngress::Event(SequencedWorldEvent {
                    sequence: event_sequence,
                    ..
                }),
                WorldIngress::FastTransferBarrier { sequence: barrier_sequence, .. }
            ] if event_sequence.get() == 1 && barrier_sequence.get() == 2
    ));
    assert!(matches!(
            receiver.try_recv(),
            Ok(WorldIngress::Event(SequencedWorldEvent {
                sequence,
                event: WorldEvent::ChunkRadiusUpdated(8),
                ..
            })) if sequence.get() == 3
    ));
}

#[test]
fn control_ingress_is_bounded_to_outbound_budget_and_preserves_fifo() {
    assert_eq!(OUTBOUND_SEND_BUDGET_PER_FRAME, 16);
    let (sender, mut receiver) = tokio::sync::mpsc::channel(OUTBOUND_SEND_BUDGET_PER_FRAME + 2);
    for value in 0..OUTBOUND_SEND_BUDGET_PER_FRAME + 2 {
        sender.try_send(value).unwrap();
    }

    let drained = drain_network_controls(&mut receiver, OUTBOUND_SEND_BUDGET_PER_FRAME);

    assert_eq!(
        drained,
        (0..OUTBOUND_SEND_BUDGET_PER_FRAME).collect::<Vec<_>>()
    );
    assert_eq!(receiver.try_recv(), Ok(OUTBOUND_SEND_BUDGET_PER_FRAME));
    assert_eq!(receiver.try_recv(), Ok(OUTBOUND_SEND_BUDGET_PER_FRAME + 1));
}

#[test]
fn camera_sub_chunk_key_uses_floor_and_euclidean_chunks() {
    assert_eq!(
        camera_sub_chunk_key(2, Vec3::new(-0.1, -64.1, 16.0)),
        SubChunkKey::new(2, -1, -5, 1)
    );
}

#[test]
fn biome_blend_marker_is_acceptance_only_render_committed_and_deduplicated() {
    let disabled = AcceptanceRun::new(None, None, false);
    let enabled = AcceptanceRun::new(Some(60), None, false);
    assert!(!biome_blend_diagnostics_enabled(&disabled));
    assert!(biome_blend_diagnostics_enabled(&enabled));

    let key = SubChunkKey::new(0, 4, -4, 9);
    let tint_identity = ChunkBiomeTintIdentity::new(7, 11);
    let record = PackedBiomeRecord::fallback();
    let snapshot =
        CommittedBiomeBlendSnapshot::from_record(key, 17, tint_identity, [15, 0, 15], &record)
            .unwrap();
    let mut last_emitted = None;
    let marker = biome_blend_diagnostic_marker_if_changed(&mut last_emitted, snapshot)
        .expect("first committed identity emits");
    assert!(marker.starts_with(
        "BIOME_BLEND_COMMITTED stage=app_committed key=0,4,-4,9 generation=17 tint_stream=7 tint_revision=11 record_hash="
    ));
    assert!(marker.contains(&format!(
        " local=15,0,15 radius={} samples=",
        meshing::biome_lattice::BIOME_BLEND_RADIUS
    )));
    assert!(marker.contains("samples=0:1.00000000;0:0.00000000"));
    assert!(biome_blend_diagnostic_marker_if_changed(&mut last_emitted, snapshot).is_none());

    let moved =
        CommittedBiomeBlendSnapshot::from_record(key, 17, tint_identity, [14, 0, 15], &record)
            .unwrap();
    assert!(biome_blend_diagnostic_marker_if_changed(&mut last_emitted, moved).is_some());

    let replaced =
        CommittedBiomeBlendSnapshot::from_record(key, 18, tint_identity, [14, 0, 15], &record)
            .unwrap();
    assert!(biome_blend_diagnostic_marker_if_changed(&mut last_emitted, replaced).is_some());
}

include!("finish/camera_mapping.rs");
include!("finish/completion.rs");
mod sub_chunk_batching;
