use super::*;
use render_scene::VisibilityDiagnostics;
use render_scene::{
    ChunkRenderInstance, ChunkRenderQueue, ChunkRenderQueueLimits, ChunkUploadAcknowledgements,
    ChunkUploadPriority, ChunkUploadToken, PresentedFrameGate, TargetRenderExpectation,
};

#[path = "publication_tests/empty.rs"]
mod empty;
#[path = "publication_tests/full_arena.rs"]
mod full_arena;
#[path = "publication_tests/oversized.rs"]
mod oversized;
#[path = "publication_removal_tests.rs"]
mod removal_pressure;

/// Creates isolated upload and publication resources on a noop device without running a frame.
pub(in crate::chunk) fn noop_gpu_publication_app(
    acknowledgements: ChunkUploadAcknowledgements,
    gpu_removals: ChunkGpuRemovalQueue,
) -> App {
    use bevy::{
        ecs::system::RunSystemOnce,
        render::renderer::{RenderDevice, RenderQueue},
    };

    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let mut app = App::new();
    app.insert_resource(RenderDevice::from(device))
        .insert_resource(RenderQueue::new(queue))
        .insert_resource(ChunkUploadBudget::new(0, 0))
        .insert_resource(ChunkGpuUploadStats::default())
        .insert_resource(ChunkBiomeTints::default())
        .insert_resource(ChunkTextureAssets::default())
        .insert_resource(acknowledgements)
        .insert_resource(gpu_removals)
        .insert_resource(PresentedFrameGate::default())
        .insert_resource(ActiveFrameProbe::default())
        .insert_resource(ActiveVisibilityFrameProbe::default())
        .insert_resource(VisibilityCompletionFence::default())
        .insert_resource(VisibilityDiagnostics::default())
        .insert_resource(TransparentSortMetrics::default())
        .insert_resource(TransparentPresentationFence::default())
        .insert_resource(TransparentRetirementFence::default())
        .insert_resource(TransparentSortRuntime::default())
        .insert_resource(GpuUpdateFairness::default())
        .init_resource::<render_scene::ChunkInstanceChanges>();
    app.world_mut()
        .run_system_once(init_chunk_gpu_arena)
        .unwrap();
    app
}

#[test]
fn shared_publication_allowance_limits_payload_and_zero_byte_work_independently() {
    let now = Instant::now();
    let acknowledgements = ChunkUploadAcknowledgements::default();
    let budget = ChunkUploadBudget::new(2, u64::MAX);
    let zero_byte_operations = DEFAULT_ZERO_BYTE_OPERATIONS_PER_FRAME;
    let total = zero_byte_operations + 2;
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(ChunkRenderQueue::with_limits(ChunkRenderQueueLimits {
            max_items: total,
            max_bytes: DEFAULT_RENDER_QUEUE_BYTES,
        }))
        .insert_resource(acknowledgements.clone())
        .add_plugins(ChunkRenderPlugin::with_budget(budget));

    {
        let mut queue = app.world_mut().resource_mut::<ChunkRenderQueue>();
        for index in 0..zero_byte_operations {
            queue
                .try_remove_tracked(
                    SubChunkKey::new(0, index as i32, 0, 0),
                    ChunkUploadPriority::new(index as f32),
                    ChunkUploadToken {
                        generation: index as u64 + 1,
                        dirty_since: now,
                    },
                )
                .unwrap();
        }
        for index in 0..2 {
            queue
                .try_update_tracked(
                    SubChunkKey::new(0, index + 300, 0, 0),
                    solid_test_mesh(),
                    ChunkUploadPriority::new((index + 10) as f32),
                    ChunkUploadToken {
                        generation: index as u64 + 10,
                        dirty_since: now,
                    },
                )
                .unwrap();
        }
    }

    app.update();

    assert_eq!(acknowledgements.drain().len(), zero_byte_operations);
    let world = app.world_mut();
    assert_eq!(
        world.query::<&ChunkRenderInstance>().iter(world).count(),
        2,
        "zero-byte removals consumed the non-empty item allowance"
    );
    assert_eq!(world.resource::<ChunkRenderQueue>().retained_len(), 0);
}

#[test]
fn permitted_zero_byte_work_waits_for_gpu_apply_and_is_bounded_at_256_outstanding() {
    let now = Instant::now();
    let config = render_api::PublicationServiceConfig::DEFAULT;
    let allowance = render_api::PublicationAllowance::new(config);
    allowance.begin_frame(1, 256, 0, 512, config.maximum_frame_items);
    let acknowledgements = ChunkUploadAcknowledgements::default();
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(ChunkRenderQueue::default())
        .insert_resource(acknowledgements.clone())
        .add_plugins(ChunkRenderPlugin::with_budget(
            ChunkUploadBudget::new(0, 0).with_zero_byte_operations_per_frame(512),
        ));

    for index in 0..256 {
        let permit = allowance
            .try_admit_zero_byte()
            .expect("the literal zero-byte outstanding allowance is 256");
        app.world_mut()
            .resource_mut::<ChunkRenderQueue>()
            .try_remove_tracked_permitted(
                SubChunkKey::new(0, index, 0, 0),
                ChunkUploadPriority::new(index as f32),
                ChunkUploadToken {
                    generation: index as u64 + 1,
                    dirty_since: now,
                },
                render_api::TerrainRemovalKind::Withdrawn,
                permit,
            )
            .unwrap();
    }
    assert!(allowance.try_admit_zero_byte().is_none());

    app.update();

    assert!(acknowledgements.drain().is_empty());
    assert_eq!(app.world().resource::<ChunkRenderQueue>().retained_len(), 0);
    assert_eq!(
        app.world().resource::<ChunkGpuRemovalQueue>().pending_len(),
        256
    );
    assert_eq!(allowance.live_permits(), 256);
    allowance.begin_frame(2, 1, 0, 512, config.maximum_frame_items);
    assert!(allowance.try_admit_zero_byte().is_none());

    drop(app);
    assert_eq!(allowance.live_permits(), 0);
}

#[test]
fn failed_gpu_removal_ack_reservation_requeues_without_retiring_or_leaking_an_ack() {
    use bevy::ecs::system::RunSystemOnce;

    let key = SubChunkKey::new(0, 8, 0, 9);
    let token = ChunkUploadToken {
        generation: 42,
        dirty_since: Instant::now(),
    };
    let allowance =
        render_api::PublicationAllowance::new(render_api::PublicationServiceConfig::DEFAULT);
    allowance.begin_frame(
        1,
        1,
        0,
        1,
        render_api::PublicationServiceConfig::DEFAULT.maximum_frame_items,
    );
    let permit = allowance
        .try_admit_zero_byte()
        .unwrap()
        .into_handoff()
        .unwrap()
        .into_render_entity()
        .unwrap();
    let acknowledgements = ChunkUploadAcknowledgements::with_capacity(0);
    let gpu_removals = ChunkGpuRemovalQueue::default();
    assert!(
        gpu_removals
            .push(PendingGpuRemoval {
                publications: None,
                kind: render_api::TerrainRemovalKind::Empty,
                key,
                token: Some(token),
                priority: ChunkUploadPriority::new(0.0),
                permit,
            })
            .is_ok()
    );
    let mut app = noop_gpu_publication_app(acknowledgements.clone(), gpu_removals.clone());

    app.world_mut().run_system_once(prepare_gpu_chunks).unwrap();

    assert!(acknowledgements.is_empty());
    assert!(acknowledgements.drain().is_empty());
    assert_eq!(gpu_removals.pending_len(), 1);
    assert_eq!(allowance.live_permits(), 1);
    drop(app);
    drop(gpu_removals);
    assert_eq!(allowance.live_permits(), 0);
}

#[test]
fn a_newer_gpu_removal_supersedes_and_retires_the_same_key_carrier() {
    let key = SubChunkKey::new(0, 9, 0, 9);
    let allowance =
        render_api::PublicationAllowance::new(render_api::PublicationServiceConfig::DEFAULT);
    allowance.begin_frame(
        1,
        2,
        0,
        2,
        render_api::PublicationServiceConfig::DEFAULT.maximum_frame_items,
    );
    let first = allowance
        .try_admit_zero_byte()
        .unwrap()
        .into_handoff()
        .unwrap()
        .into_render_entity()
        .unwrap();
    let second = allowance
        .try_admit_zero_byte()
        .unwrap()
        .into_handoff()
        .unwrap()
        .into_render_entity()
        .unwrap();
    let gpu_removals = ChunkGpuRemovalQueue::default();
    assert!(
        gpu_removals
            .push(PendingGpuRemoval {
                publications: None,
                kind: render_api::TerrainRemovalKind::Empty,
                key,
                token: None,
                priority: ChunkUploadPriority::new(0.0),
                permit: first,
            })
            .is_ok()
    );
    assert_eq!(allowance.live_permits(), 2);

    assert!(
        gpu_removals
            .push(PendingGpuRemoval {
                publications: None,
                kind: render_api::TerrainRemovalKind::Empty,
                key,
                token: None,
                priority: ChunkUploadPriority::new(0.0),
                permit: second,
            })
            .is_ok()
    );
    assert_eq!(gpu_removals.pending_len(), 1);
    assert_eq!(allowance.live_permits(), 1);

    gpu_removals.cancel(key);
    assert_eq!(gpu_removals.pending_len(), 0);
    assert_eq!(allowance.live_permits(), 0);
}

#[test]
fn ordinary_gpu_removals_cannot_consume_the_urgent_reserve() {
    let config = render_api::PublicationServiceConfig::DEFAULT;
    let allowance = render_api::PublicationAllowance::new(config);
    let gpu_removals = ChunkGpuRemovalQueue::default();
    allowance.begin_frame(
        1,
        config.maximum_zero_byte_operations_per_frame,
        0,
        config.maximum_zero_byte_operations_per_frame,
        config.maximum_frame_items,
    );
    for index in 0..config.maximum_zero_byte_operations_per_frame {
        let permit = allowance
            .try_admit_zero_byte()
            .unwrap()
            .into_handoff()
            .unwrap()
            .into_render_entity()
            .unwrap();
        assert!(
            gpu_removals
                .push(PendingGpuRemoval {
                    publications: None,
                    kind: render_api::TerrainRemovalKind::Empty,
                    key: SubChunkKey::new(0, index as i32, 0, 0),
                    token: None,
                    priority: ChunkUploadPriority::new(0.0),
                    permit,
                })
                .is_ok()
        );
    }

    allowance.begin_frame(2, 2, 0, 2, config.maximum_frame_items);
    let ordinary_overflow = allowance
        .try_admit_zero_byte_with_priority(true)
        .unwrap()
        .into_handoff()
        .unwrap()
        .into_render_entity()
        .unwrap();
    assert!(
        gpu_removals
            .push(PendingGpuRemoval {
                publications: None,
                kind: render_api::TerrainRemovalKind::Empty,
                key: SubChunkKey::new(0, 256, 0, 0),
                token: None,
                priority: ChunkUploadPriority::new(0.0),
                permit: ordinary_overflow,
            })
            .is_err()
    );
    let urgent = allowance
        .try_admit_zero_byte_with_priority(true)
        .unwrap()
        .into_handoff()
        .unwrap()
        .into_render_entity()
        .unwrap();
    assert!(
        gpu_removals
            .push(PendingGpuRemoval {
                publications: None,
                kind: render_api::TerrainRemovalKind::Empty,
                key: SubChunkKey::new(0, 257, 0, 0),
                token: None,
                priority: ChunkUploadPriority::urgent(),
                permit: urgent,
            })
            .is_ok()
    );
    assert_eq!(
        gpu_removals.pending_len(),
        config.maximum_zero_byte_operations_per_frame + 1
    );

    drop(gpu_removals);
    assert_eq!(allowance.live_permits(), 0);
}

#[test]
fn older_urgent_gpu_removals_stay_ahead_of_new_urgent_work() {
    let config = render_api::PublicationServiceConfig::DEFAULT;
    let allowance = render_api::PublicationAllowance::new(config);
    let gpu_removals = ChunkGpuRemovalQueue::default();
    allowance.begin_frame(
        1,
        config.urgent_zero_byte_reserve,
        0,
        config.urgent_zero_byte_reserve,
        config.maximum_frame_items,
    );
    for index in 0..config.urgent_zero_byte_reserve {
        let permit = allowance
            .try_admit_zero_byte_with_priority(true)
            .unwrap()
            .into_handoff()
            .unwrap()
            .into_render_entity()
            .unwrap();
        assert!(
            gpu_removals
                .push(PendingGpuRemoval {
                    publications: None,
                    kind: render_api::TerrainRemovalKind::Empty,
                    key: SubChunkKey::new(0, index as i32, 0, 0),
                    token: None,
                    priority: ChunkUploadPriority::urgent(),
                    permit,
                })
                .is_ok()
        );
    }

    allowance.begin_frame(
        2,
        config.maximum_zero_byte_operations_per_frame,
        0,
        config.maximum_zero_byte_operations_per_frame,
        config.maximum_frame_items,
    );
    for index in config.urgent_zero_byte_reserve
        ..config.maximum_zero_byte_operations_per_frame + config.urgent_zero_byte_reserve
    {
        let permit = allowance
            .try_admit_zero_byte_with_priority(true)
            .unwrap()
            .into_handoff()
            .unwrap()
            .into_render_entity()
            .unwrap();
        assert!(
            gpu_removals
                .push(PendingGpuRemoval {
                    publications: None,
                    kind: render_api::TerrainRemovalKind::Empty,
                    key: SubChunkKey::new(0, index as i32, 0, 0),
                    token: None,
                    priority: ChunkUploadPriority::urgent(),
                    permit,
                })
                .is_ok()
        );
    }

    let completed =
        gpu_removals.take_ready(config.maximum_zero_byte_operations_per_frame, |_| true);
    assert_eq!(
        completed
            .iter()
            .take(config.urgent_zero_byte_reserve)
            .map(|removal| removal.key.x)
            .collect::<Vec<_>>(),
        (0..config.urgent_zero_byte_reserve as i32).collect::<Vec<_>>()
    );
    assert_eq!(gpu_removals.pending_len(), config.urgent_zero_byte_reserve);

    drop(completed);
    drop(gpu_removals);
    assert_eq!(allowance.live_permits(), 0);
}

#[test]
fn admitted_payload_carries_one_permit_from_queue_handoff_to_render_entity() {
    let now = Instant::now();
    let key = SubChunkKey::new(0, 12, 0, 12);
    let mesh = solid_test_mesh();
    let biome = PackedBiomeRecord::fallback();
    let bytes = ChunkRenderQueue::upload_byte_len(&mesh, &biome);
    let allowance =
        render_api::PublicationAllowance::new(render_api::PublicationServiceConfig::DEFAULT);
    allowance.begin_frame(
        1,
        1,
        bytes,
        0,
        render_api::PublicationServiceConfig::DEFAULT.maximum_frame_items,
    );
    let permit = allowance.try_admit_payload(bytes).unwrap();

    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(ChunkRenderQueue::default())
        .insert_resource(ChunkUploadAcknowledgements::default())
        .add_plugins(ChunkRenderPlugin::with_budget(ChunkUploadBudget::new(0, 0)));
    app.world_mut()
        .resource_mut::<ChunkRenderQueue>()
        .try_update_tracked_with_biome_identity_permitted(
            key,
            mesh,
            biome,
            ChunkBiomeTintIdentity::default(),
            ChunkUploadPriority::new(0.0),
            ChunkUploadToken {
                generation: 1,
                dirty_since: now,
            },
            permit,
        )
        .unwrap();
    assert_eq!(
        app.world()
            .resource::<ChunkRenderQueue>()
            .pending
            .get(&key)
            .and_then(|pending| pending.publication_permit.as_ref())
            .and_then(render_api::PublicationPermit::stage),
        Some(render_api::PublicationPermitStage::Handoff),
    );

    app.update();

    let slot = {
        let world = app.world_mut();
        let mut query = world.query::<&ChunkRenderInstance>();
        query
            .single(world)
            .unwrap()
            .publication_permit
            .clone()
            .expect("render entity carries the linear permit slot")
    };
    assert_eq!(
        slot.stage(),
        Some(render_api::PublicationPermitStage::RenderEntity)
    );
    assert_eq!(allowance.live_permits(), 1);
    assert!(slot.take().unwrap().retire());
}

#[test]
fn admitted_payload_reaches_real_gpu_preparation_with_one_linear_permit_and_exact_ack() {
    use bevy::ecs::system::RunSystemOnce;

    let now = Instant::now();
    let key = SubChunkKey::new(0, 13, 0, 12);
    let mesh = solid_test_mesh();
    let biome = PackedBiomeRecord::fallback();
    let bytes = ChunkRenderQueue::upload_byte_len(&mesh, &biome);
    let allowance =
        render_api::PublicationAllowance::new(render_api::PublicationServiceConfig::DEFAULT);
    allowance.begin_frame(
        1,
        1,
        render_api::PublicationServiceConfig::DEFAULT.maximum_frame_bytes,
        0,
        render_api::PublicationServiceConfig::DEFAULT.maximum_frame_items,
    );
    let permit = allowance.try_admit_payload(bytes).unwrap();
    let acknowledgements = ChunkUploadAcknowledgements::default();
    let mut handoff_app = App::new();
    handoff_app
        .add_plugins(MinimalPlugins)
        .insert_resource(ChunkRenderQueue::default())
        .insert_resource(acknowledgements.clone())
        .add_plugins(ChunkRenderPlugin::with_budget(ChunkUploadBudget::new(0, 0)));
    handoff_app
        .world_mut()
        .resource_mut::<ChunkRenderQueue>()
        .try_update_tracked_with_biome_identity_permitted(
            key,
            mesh,
            biome,
            ChunkBiomeTintIdentity::default(),
            ChunkUploadPriority::new(0.0),
            ChunkUploadToken {
                generation: 1,
                dirty_since: now,
            },
            permit,
        )
        .unwrap();
    handoff_app.update();
    let instance = {
        let world = handoff_app.world_mut();
        let mut query = world.query::<&ChunkRenderInstance>();
        query.single(world).unwrap().clone()
    };
    drop(handoff_app);

    let gpu_removals = ChunkGpuRemovalQueue::default();
    let mut gpu_app = noop_gpu_publication_app(acknowledgements.clone(), gpu_removals.clone());
    gpu_app.world_mut().spawn(instance);
    gpu_app
        .world_mut()
        .run_system_once(prepare_gpu_chunks)
        .unwrap();

    let completed = acknowledgements.drain();
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].key, key);
    assert_eq!(completed[0].token.generation, 1);
    assert!(completed[0].uploaded_bytes >= bytes);
    assert_eq!(
        gpu_app
            .world()
            .resource::<ChunkGpuArena>()
            .allocations
            .len(),
        1
    );
    assert_eq!(allowance.live_permits(), 0);
}

/// A permit sized to its own payload publishes even when that upload grows the arena.
#[test]
fn arena_growth_is_charged_to_the_frame_not_to_an_exact_byte_permit() {
    use bevy::ecs::system::RunSystemOnce;

    let now = Instant::now();
    let key = SubChunkKey::new(0, 14, 0, 12);
    let mesh = solid_test_mesh();
    let biome = PackedBiomeRecord::fallback();
    let bytes = ChunkRenderQueue::upload_byte_len(&mesh, &biome);
    let allowance =
        render_api::PublicationAllowance::new(render_api::PublicationServiceConfig::DEFAULT);
    allowance.begin_frame(
        1,
        1,
        bytes,
        0,
        render_api::PublicationServiceConfig::DEFAULT.maximum_frame_items,
    );
    let permit = allowance.try_admit_payload(bytes).unwrap();
    assert_eq!(allowance.frame_remaining_bytes(), 0);

    let acknowledgements = ChunkUploadAcknowledgements::default();
    let mut handoff_app = App::new();
    handoff_app
        .add_plugins(MinimalPlugins)
        .insert_resource(ChunkRenderQueue::default())
        .insert_resource(acknowledgements.clone())
        .add_plugins(ChunkRenderPlugin::with_budget(ChunkUploadBudget::new(0, 0)));
    handoff_app
        .world_mut()
        .resource_mut::<ChunkRenderQueue>()
        .try_update_tracked_with_biome_identity_permitted(
            key,
            mesh,
            biome,
            ChunkBiomeTintIdentity::default(),
            ChunkUploadPriority::new(0.0),
            ChunkUploadToken {
                generation: 2,
                dirty_since: now,
            },
            permit,
        )
        .unwrap();
    handoff_app.update();
    let instance = {
        let world = handoff_app.world_mut();
        let mut query = world.query::<&ChunkRenderInstance>();
        query.single(world).unwrap().clone()
    };
    let slot = instance
        .publication_permit
        .clone()
        .expect("render entity carries the linear permit slot");
    drop(handoff_app);

    let gpu_removals = ChunkGpuRemovalQueue::default();
    let mut gpu_app = noop_gpu_publication_app(acknowledgements.clone(), gpu_removals);
    gpu_app.world_mut().spawn(instance);
    gpu_app
        .world_mut()
        .run_system_once(prepare_gpu_chunks)
        .unwrap();

    let completed = acknowledgements.drain();
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].key, key);
    assert_eq!(completed[0].token.generation, 2);
    assert!(completed[0].uploaded_bytes >= bytes);
    let stats = *gpu_app.world().resource::<ChunkGpuUploadStats>();
    assert_eq!(
        stats.gpu_copy_bytes, 0,
        "empty streams need no migration copy"
    );
    assert_eq!(slot.stage(), None);
    assert_eq!(allowance.live_permits(), 0);

    gpu_app
        .world_mut()
        .run_system_once(prepare_gpu_chunks)
        .unwrap();
    assert!(acknowledgements.is_empty());
    assert_eq!(allowance.live_permits(), 0);
}

#[test]
fn render_handoff_rejects_a_permit_with_the_wrong_class_or_exact_bytes() {
    let allowance =
        render_api::PublicationAllowance::new(render_api::PublicationServiceConfig::DEFAULT);
    allowance.begin_frame(
        1,
        2,
        64,
        1,
        render_api::PublicationServiceConfig::DEFAULT.maximum_frame_items,
    );
    let payload = allowance.try_admit_payload(64).unwrap();
    let zero = allowance.try_admit_zero_byte().unwrap();
    let mut queue = ChunkRenderQueue::default();
    let key = SubChunkKey::new(0, 1, 0, 1);
    let token = ChunkUploadToken {
        generation: 1,
        dirty_since: Instant::now(),
    };

    assert!(
        queue
            .try_remove_tracked_permitted(
                key,
                ChunkUploadPriority::new(0.0),
                token,
                render_api::TerrainRemovalKind::Withdrawn,
                payload,
            )
            .is_err()
    );
    assert!(
        queue
            .try_update_tracked_with_biome_identity_permitted(
                key,
                solid_test_mesh(),
                PackedBiomeRecord::fallback(),
                ChunkBiomeTintIdentity::default(),
                ChunkUploadPriority::new(0.0),
                token,
                zero,
            )
            .is_err()
    );
    assert_eq!(allowance.live_permits(), 0);
}

#[test]
fn manual_transfer_downstream_gpu_subgate_prepares_exact_6951_allocation_manifest() {
    use bevy::ecs::system::RunSystemOnce;

    const COHORT_ITEMS: usize = 6_951;
    const PAYLOADS_PER_FRAME: usize = 511;
    let config = render_api::PublicationServiceConfig::DEFAULT;
    let allowance = render_api::PublicationAllowance::new(config);
    let acknowledgements = ChunkUploadAcknowledgements::default();
    let gpu_removals = ChunkGpuRemovalQueue::default();
    let budget = ChunkUploadBudget::new(config.maximum_frame_items, config.maximum_frame_bytes)
        .with_zero_byte_operations_per_frame(config.maximum_zero_byte_operations_per_frame);
    let mut handoff_app = App::new();
    handoff_app
        .add_plugins(MinimalPlugins)
        .insert_resource(ChunkRenderQueue::default())
        .insert_resource(acknowledgements.clone())
        .insert_resource(gpu_removals.clone())
        .add_plugins(ChunkRenderPlugin::with_budget(budget));
    let mut gpu_app = noop_gpu_publication_app(acknowledgements.clone(), gpu_removals.clone());
    gpu_app.world_mut().insert_resource(budget);

    let mesh = solid_test_mesh();
    let biome = PackedBiomeRecord::fallback();
    let publication_bytes = ChunkRenderQueue::upload_byte_len(&mesh, &biome);
    let expected = (0..COHORT_ITEMS)
        .map(|index| {
            let x = 49 + (index % 33) as i32;
            let z = 49 + ((index / 33) % 33) as i32;
            let y = (index / (33 * 33)) as i32;
            (SubChunkKey::new(0, x, y, z), index as u64 + 1)
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(expected.len(), COHORT_ITEMS);
    let mut next_payload = 0_usize;
    let mut uploaded_keys = HashSet::new();
    let mut acknowledged = BTreeMap::new();
    let mut known_air_acknowledgements = 0_usize;
    let started = Instant::now();
    let mut completed_frames = 0_usize;

    while next_payload < COHORT_ITEMS {
        completed_frames += 1;
        assert!(completed_frames <= 16);
        allowance.begin_frame(
            completed_frames as u64,
            1_024,
            16 * 1024 * 1024,
            config.maximum_zero_byte_operations_per_frame,
            config.maximum_frame_items,
        );
        let frame_end = next_payload
            .saturating_add(PAYLOADS_PER_FRAME)
            .min(COHORT_ITEMS);
        {
            let mut queue = handoff_app.world_mut().resource_mut::<ChunkRenderQueue>();
            for index in next_payload..frame_end {
                let (&key, &generation) = expected
                    .get_key_value(&SubChunkKey::new(
                        0,
                        49 + (index % 33) as i32,
                        (index / (33 * 33)) as i32,
                        49 + ((index / 33) % 33) as i32,
                    ))
                    .unwrap();
                let permit = allowance
                    .try_admit_payload(publication_bytes)
                    .expect("the 125 ms controller allowance covers 511 payloads");
                queue
                    .try_update_tracked_with_biome_identity_permitted(
                        key,
                        mesh.clone(),
                        biome.clone(),
                        ChunkBiomeTintIdentity::default(),
                        ChunkUploadPriority::new(index as f32),
                        ChunkUploadToken {
                            generation,
                            dirty_since: started,
                        },
                        permit,
                    )
                    .unwrap();
            }
            let air_index = completed_frames as i32;
            let air_key = SubChunkKey::new(0, -20_000 - air_index, 0, 0);
            let permit = allowance
                .try_admit_zero_byte()
                .expect("one known-air operation is available each frame");
            queue
                .try_remove_tracked_permitted(
                    air_key,
                    ChunkUploadPriority::new(f32::MAX),
                    ChunkUploadToken {
                        generation: u64::MAX - completed_frames as u64,
                        dirty_since: started,
                    },
                    render_api::TerrainRemovalKind::Withdrawn,
                    permit,
                )
                .unwrap();
        }
        next_payload = frame_end;

        handoff_app.update();
        assert_eq!(
            handoff_app
                .world()
                .resource::<ChunkRenderQueue>()
                .retained_len(),
            0
        );
        let extracted = {
            let world = handoff_app.world_mut();
            let mut query = world.query::<&ChunkRenderInstance>();
            query
                .iter(world)
                .filter(|instance| !uploaded_keys.contains(&instance.key))
                .cloned()
                .collect::<Vec<_>>()
        };
        for instance in extracted {
            uploaded_keys.insert(instance.key);
            gpu_app.world_mut().spawn(instance);
        }
        gpu_app
            .world_mut()
            .run_system_once(prepare_gpu_chunks)
            .unwrap();

        for acknowledgement in acknowledgements.drain() {
            if let Some(&generation) = expected.get(&acknowledgement.key) {
                assert_eq!(acknowledgement.token.generation, generation);
                assert!(
                    acknowledged
                        .insert(acknowledgement.key, generation)
                        .is_none(),
                    "one logical payload produced a duplicate acknowledgement"
                );
            } else {
                known_air_acknowledgements += 1;
                assert_eq!(acknowledgement.uploaded_bytes, 0);
            }
        }
        assert!(allowance.remaining_items() <= config.maximum_burst_items);
        assert!(allowance.remaining_bytes() <= config.maximum_burst_bytes);
    }

    let arena_manifest = gpu_app
        .world()
        .resource::<ChunkGpuArena>()
        .allocations
        .values()
        .map(|allocation| (allocation.gpu.key, allocation.generation))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(completed_frames, 14);
    assert!(completed_frames * 125 <= 2_000);
    assert_eq!(acknowledged, expected);
    assert_eq!(arena_manifest, expected);
    assert_eq!(known_air_acknowledgements, completed_frames);
    assert_eq!(allowance.live_permits(), 0);
    assert!(acknowledgements.is_empty());
    assert_eq!(gpu_removals.pending_len(), 0);
    assert!(gpu_app.world().resource::<GpuUpdateFairness>().is_empty());
    assert_eq!(
        handoff_app
            .world()
            .resource::<ChunkRenderQueue>()
            .retained_len(),
        0
    );

    let expectation = TargetRenderExpectation {
        cohort: RenderViewCohort::new(0, [65, 65], 16),
        source_cohort: None,
        target_columns: None,
        manifest: Arc::from(
            expected
                .iter()
                .map(|(&key, &generation)| (key, generation))
                .collect::<Vec<_>>(),
        ),
        view_generation: 1,
        render_ready_at: Instant::now(),
    };
    let (instances, allocations) = {
        let world = gpu_app.world_mut();
        let mut query = world.query::<(Entity, &ChunkRenderInstance)>();
        let instances = query
            .iter(world)
            .map(|(entity, instance)| FrameInstanceIdentity {
                entity,
                key: instance.key,
                generation: instance.generation,
            })
            .collect::<Vec<_>>();
        let allocations = world
            .resource::<ChunkGpuArena>()
            .allocations
            .iter()
            .map(|(&entity, allocation)| FrameAllocationIdentity {
                entity,
                key: allocation.gpu.key,
                generation: allocation.generation,
            })
            .collect::<Vec<_>>();
        (instances, allocations)
    };
    let gate = gpu_app.world().resource::<PresentedFrameGate>().clone();
    gate.set_expectation(expectation.clone());
    for _ in 0..2 {
        let probe = FrameProbe::begin(
            expectation.clone(),
            instances.iter().copied(),
            allocations.iter().copied(),
        );
        let active = gpu_app.world().resource::<ActiveFrameProbe>();
        active.begin(probe);
        for &allocation in &allocations {
            assert!(active.record_visible(allocation.entity, allocation));
            assert!(active.record_direct_draw(allocation.entity, allocation));
        }
        gpu_app
            .world_mut()
            .run_system_once(submit_presented_frame_probe)
            .unwrap();
        gpu_app
            .world()
            .resource::<RenderDevice>()
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
    }
    let presented = gate.drain();
    assert_eq!(presented.len(), 2);
    assert!(presented[0].is_exact());
    assert!(presented[0].forms_stable_exact_pair_with(&presented[1]));
}

/// An unchanged visible set must not re-upload identical indirect commands.
#[test]
fn identical_indirect_commands_are_not_rewritten() {
    let mut app = noop_gpu_publication_app(
        ChunkUploadAcknowledgements::default(),
        ChunkGpuRemovalQueue::default(),
    );
    let device = app.world().resource::<RenderDevice>().clone();
    let queue = app.world().resource::<RenderQueue>().clone();
    let commands = [DrawIndexedIndirectArgs {
        index_count: 6,
        instance_count: 3,
        first_index: 0,
        base_vertex: 0,
        first_instance: 0,
    }; 4];
    let mut arena = app.world_mut().resource_mut::<ChunkGpuArena>();
    let stride = INDEXED_INDIRECT_BYTES + crate::chunk::gpu::arena::buffers::INDIRECT_OFFSET_BYTES;
    assert_eq!(
        upload_indirect_commands_if_changed(&mut arena, &device, &queue, None, &commands).unwrap(),
        4 * stride
    );
    assert_eq!(
        upload_indirect_commands_if_changed(&mut arena, &device, &queue, None, &commands).unwrap(),
        0
    );
    let mut changed = commands;
    changed[1].instance_count = 4;
    assert_eq!(
        upload_indirect_commands_if_changed(&mut arena, &device, &queue, None, &changed).unwrap(),
        stride
    );
    assert_eq!(
        upload_indirect_commands_if_changed(&mut arena, &device, &queue, None, &changed[..2])
            .unwrap(),
        0
    );
    assert_eq!(
        upload_indirect_commands_if_changed(&mut arena, &device, &queue, None, &commands).unwrap(),
        3 * stride
    );
    assert_eq!(
        arena.uploaded_indirect_bytes,
        bytemuck::cast_slice::<_, u8>(&commands)
    );
}

/// Uploaded commands leave the builtin first instance zero and name their own offset entries,
/// which carry the planned base vertex and first instance.
#[test]
fn uploaded_indirect_commands_carry_planned_draws_in_their_offsets() {
    use crate::chunk::gpu_cull::model::resolve_culled_args;
    use crate::render_test_support::read_buffer;

    let app = noop_gpu_publication_app(
        ChunkUploadAcknowledgements::default(),
        ChunkGpuRemovalQueue::default(),
    );
    let device = app.world().resource::<RenderDevice>();
    let queue = app.world().resource::<RenderQueue>();
    let mut arena = ChunkGpuArena::new(device);
    let planned = [
        [6, 3, 0, 28, 70],
        [6, 1, 0, 0, 0],
        [6, 9, 0, 4096, 1_000_000],
    ];
    let commands: Vec<DrawIndexedIndirectArgs> =
        planned.iter().map(|&words| bytemuck::cast(words)).collect();
    let mut initial = commands.clone();
    initial[1].base_vertex = 88;
    initial[1].first_instance = 32;
    let staging = crate::upload_staging::BufferUploadStaging::new(device);
    let written =
        upload_indirect_commands_if_changed(&mut arena, device, queue, Some(&staging), &initial)
            .unwrap();
    let patched =
        upload_indirect_commands_if_changed(&mut arena, device, queue, Some(&staging), &commands)
            .unwrap();
    assert_eq!(staging.stats().batches, 2);
    assert_eq!(staging.stats().staged_writes, 4);
    let mut encoder = device.create_command_encoder(&Default::default());
    staging.encode_pending(&mut encoder);
    queue.submit([encoder.finish()]);
    assert_eq!(patched * commands.len() as u64, written);
    let args = read_buffer(
        device,
        queue,
        &arena.indirect_buffer,
        0,
        planned.len() as u64 * INDEXED_INDIRECT_BYTES,
    );
    let offsets = read_buffer(
        device,
        queue,
        &arena.indirect_offset_buffer,
        0,
        written - args.len() as u64,
    );
    let args: &[[u32; 5]] = bytemuck::cast_slice(&args);
    let offsets: &[[u32; 2]] = bytemuck::cast_slice(&offsets);
    assert!(args.iter().all(|args| args[4] == 0));
    assert_eq!(
        args.iter()
            .map(|&args| resolve_culled_args(args, offsets))
            .collect::<Vec<_>>(),
        planned
    );
    for (&[.., base_vertex, first_instance], entries) in
        planned.iter().zip(offsets.as_chunks::<4>().0)
    {
        assert_eq!(
            *entries,
            std::array::from_fn(|corner| [base_vertex + corner as u32, first_instance])
        );
    }
}

/// Growth triggered after an earlier upload in the same frame still migrates and publishes.
#[test]
fn growth_after_a_committed_upload_migrates_and_publishes_next_frame() {
    use bevy::ecs::system::RunSystemOnce;

    let now = Instant::now();
    let acknowledgements = ChunkUploadAcknowledgements::default();
    let mut handoff_app = App::new();
    handoff_app
        .add_plugins(MinimalPlugins)
        .insert_resource(ChunkRenderQueue::default())
        .insert_resource(acknowledgements.clone())
        .add_plugins(ChunkRenderPlugin::with_budget(ChunkUploadBudget::new(
            2,
            u64::MAX,
        )));
    for (index, key) in [SubChunkKey::new(0, 0, 0, 0), SubChunkKey::new(0, 9, 0, 9)]
        .into_iter()
        .enumerate()
    {
        handoff_app
            .world_mut()
            .resource_mut::<ChunkRenderQueue>()
            .try_update_tracked(
                key,
                solid_test_mesh(),
                ChunkUploadPriority::new(index as f32),
                ChunkUploadToken {
                    generation: index as u64 + 1,
                    dirty_since: now,
                },
            )
            .unwrap();
    }
    handoff_app.update();
    let instances = {
        let world = handoff_app.world_mut();
        let mut query = world.query::<&ChunkRenderInstance>();
        query.iter(world).cloned().collect::<Vec<_>>()
    };
    assert_eq!(instances.len(), 2);
    assert!(acknowledgements.drain().is_empty());
    drop(handoff_app);

    let mut gpu_app =
        noop_gpu_publication_app(acknowledgements.clone(), ChunkGpuRemovalQueue::default());
    gpu_app.insert_resource(ChunkUploadBudget::new(8, u64::MAX));
    let quads = instances[0].cube_quads.len();
    let capacity = (32 * 1024 * 1024 / PACKED_QUAD_BYTES) as usize;
    let device = gpu_app.world().resource::<RenderDevice>().clone();
    gpu_app.insert_resource(crate::upload_staging::TerrainUploadStaging::new(&device));
    {
        let mut arena = gpu_app.world_mut().resource_mut::<ChunkGpuArena>();
        arena.quad_buffer = create_storage_buffer(&device, "quads", capacity as u64 * 8);
        arena.quad_capacity = capacity;
        arena.quad_len = capacity - quads;
        arena.geometry_stream_buffer = create_storage_buffer(&device, "streams", 1 << 20);
        arena.geometry_stream_capacity = (1 << 20) / 4;
        arena.origin_buffer = create_storage_buffer(&device, "origins", 64 * 32);
        arena.origin_capacity = 64;
    }
    for instance in instances {
        gpu_app.world_mut().spawn(instance);
    }

    gpu_app
        .world_mut()
        .run_system_once(prepare_gpu_chunks)
        .unwrap();
    assert!(!terrain_uploads_complete(&World::new()));
    assert!(!terrain_uploads_complete(gpu_app.world()));
    assert_eq!(acknowledgements.drain().len(), 1);
    let staged = gpu_app
        .world()
        .resource::<crate::upload_staging::TerrainUploadStaging>()
        .stats();
    assert_eq!(
        staged.staged_bytes + staged.fallback_bytes,
        gpu_app
            .world()
            .resource::<ChunkGpuUploadStats>()
            .incremental_bytes,
        "writes queued before growth must not acquire an uncharged mirror"
    );
    let arena = gpu_app.world().resource::<ChunkGpuArena>();
    let migration = arena
        .migration
        .as_ref()
        .expect("the second upload needs growth");
    assert_eq!(migration.copied_bytes, ARENA_MIGRATION_FRAME_BYTES);

    gpu_app
        .world_mut()
        .run_system_once(prepare_gpu_chunks)
        .unwrap();
    assert!(terrain_uploads_complete(gpu_app.world()));
    assert_eq!(acknowledgements.drain().len(), 1);
    let arena = gpu_app.world().resource::<ChunkGpuArena>();
    assert!(arena.migration.is_none());
    assert_eq!(arena.quad_capacity, capacity + capacity / 4);
    assert_eq!(arena.allocations.len(), 2);
}
