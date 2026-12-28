//! A payload larger than a whole publication frame uploads alone, and its allocation can still be
//! replaced and removed.

use super::*;
use bevy::ecs::system::RunSystemOnce;

/// Prepares frames until the arena holds `entity` at `generation`, finishing GPU work between them.
fn prepare_until_resident(app: &mut App, entity: Entity, generation: u64) {
    for _ in 0..32 {
        app.world_mut().run_system_once(prepare_gpu_chunks).unwrap();
        finish_retirements(app);
        let arena = app.world().resource::<ChunkGpuArena>();
        if arena
            .allocations
            .get(&entity)
            .is_some_and(|allocation| allocation.generation == generation)
        {
            return;
        }
    }
    panic!("generation {generation} never uploaded");
}

/// Completes the GPU frame every retired allocation waits for.
fn finish_retirements(app: &mut App) {
    let fence = app.world().resource::<TransparentRetirementFence>().clone();
    let epoch = fence.try_reserve().unwrap();
    for retirement in &mut app
        .world_mut()
        .resource_mut::<ChunkGpuArena>()
        .retired_allocations
    {
        retirement.release_epoch = Some(epoch);
    }
    assert!(fence.complete(epoch));
}

#[test]
fn a_payload_larger_than_a_frame_uploads_replaces_and_retires() {
    let config = render_api::PublicationServiceConfig::DEFAULT;
    let cube = solid_test_mesh();
    let quads = (config.maximum_frame_bytes / (PACKED_QUAD_BYTES + PACKED_QUAD_LIGHTING_BYTES))
        as usize
        + 1;
    let mesh = ChunkMesh::from_streams(
        vec![cube.quads()[0]; quads],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        cube.connectivity(),
    );
    let biome = PackedBiomeRecord::fallback();
    let bytes = ChunkRenderQueue::upload_byte_len(&mesh, &biome);
    assert!(bytes > config.maximum_frame_bytes);
    let allowance = render_api::PublicationAllowance::new(config);
    allowance.begin_frame(
        1,
        2,
        config.maximum_burst_bytes,
        0,
        config.maximum_frame_items,
    );
    let permit = allowance
        .try_admit_payload(bytes)
        .expect("a full frame of credit admits one oversized payload");
    let acknowledgements = ChunkUploadAcknowledgements::default();
    let mut handoff_app = App::new();
    handoff_app
        .add_plugins(MinimalPlugins)
        .insert_resource(ChunkRenderQueue::default())
        .insert_resource(acknowledgements.clone())
        .add_plugins(ChunkRenderPlugin::with_budget(ChunkUploadBudget::new(0, 0)));
    let handed_off = handoff_app
        .world_mut()
        .resource_mut::<ChunkRenderQueue>()
        .try_update_tracked_with_biome_identity_permitted(
            SubChunkKey::new(0, 16, 0, 12),
            mesh,
            biome,
            ChunkBiomeTintIdentity::default(),
            ChunkUploadPriority::new(0.0),
            ChunkUploadToken {
                generation: 1,
                dirty_since: Instant::now(),
            },
            permit,
        );
    assert!(
        handed_off.is_ok(),
        "the render queue takes what a permit covers"
    );
    handoff_app.update();
    let instance = {
        let world = handoff_app.world_mut();
        let mut query = world.query::<&ChunkRenderInstance>();
        query.single(world).unwrap().clone()
    };
    drop(handoff_app);

    let mut app = noop_gpu_publication_app(acknowledgements.clone(), default());
    app.insert_resource(ChunkUploadBudget::new(
        config.maximum_frame_items,
        config.maximum_frame_bytes,
    ));
    let mut small = instance.clone();
    let entity = app.world_mut().spawn(instance).id();
    prepare_until_resident(&mut app, entity, 1);
    assert_eq!(acknowledgements.drain().len(), 1);
    assert_eq!(allowance.live_permits(), 0);

    app.world_mut()
        .get_mut::<ChunkRenderInstance>(entity)
        .unwrap()
        .generation = 2;
    app.world()
        .resource::<render_scene::ChunkInstanceChanges>()
        .mark(entity);
    prepare_until_resident(&mut app, entity, 2);

    app.world_mut()
        .entity_mut(entity)
        .remove::<ChunkRenderInstance>();
    small.key = SubChunkKey::new(0, 17, 0, 12);
    small.origin = chunk_origin(small.key);
    small.cube_quads = Arc::from(cube.quads());
    small.cube_lighting = Arc::from(cube.cube_lighting());
    small.token = None;
    small.publication_permit = None;
    let next = app.world_mut().spawn(small).id();
    prepare_until_resident(&mut app, next, 1);
    app.world_mut().run_system_once(prepare_gpu_chunks).unwrap();
    let arena = app.world().resource::<ChunkGpuArena>();
    assert!(!arena.allocations.contains_key(&entity));
    assert!(arena.pending_removals.is_empty());
}
