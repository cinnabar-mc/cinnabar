use super::*;
use bevy::prelude::MinimalPlugins;
use render_scene::{ChunkRenderInstance, ChunkRenderQueue, ChunkUploadPriority, ChunkUploadToken};

#[test]
fn cancelled_queued_withdrawal_keeps_the_existing_near_instance() {
    let key = SubChunkKey::new(0, 5, 0, 0);
    let assets = assets::RuntimeAssets::diagnostic();
    let source = world::SubChunk::decode(&[9, 1, 0, 1, 2], &world::RawBlockIds { air: 0 });
    let mesh = meshing::mesh_sub_chunk(
        &meshing::BlockClassifier::new(0),
        &assets,
        assets::NetworkIdMode::Sequential,
        &meshing::Neighbourhood::empty(),
        &source,
    );
    assert!(!mesh.is_empty());
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_plugins(ChunkRenderPlugin::default())
        .insert_resource(FarTerrainScene {
            target: Some(Arc::new(far_terrain::TerrainTarget {
                centre: key.chunk(),
                horizon: 32,
                near: std::sync::Arc::new(HashMap::from([(
                    key.chunk(),
                    HashMap::from([(key, 3)]),
                )])),
                empty_far: std::sync::Arc::new(HashSet::new()),
            })),
            ..Default::default()
        });
    let since = Instant::now();
    app.world_mut()
        .resource_mut::<ChunkRenderQueue>()
        .try_update_tracked(
            key,
            mesh,
            ChunkUploadPriority::new(0.0),
            ChunkUploadToken {
                generation: 1,
                dirty_since: since,
            },
        )
        .unwrap();
    app.update();
    app.world_mut()
        .resource_mut::<ChunkRenderQueue>()
        .try_remove_tracked(
            key,
            ChunkUploadPriority::new(0.0),
            ChunkUploadToken {
                generation: 2,
                dirty_since: since,
            },
        )
        .unwrap();
    app.update();
    let world = app.world_mut();
    let mut query = world.query::<&ChunkRenderInstance>();
    let remaining = query
        .single(world)
        .expect("cancelled withdrawal retains the old cover");
    assert_eq!((remaining.key, remaining.generation), (key, 1));
    assert_eq!(world.resource::<ChunkRenderQueue>().retained_len(), 0);
}

/// Without a far target nothing reads empty proofs, so receipts are not copied every frame;
/// a target that arrives later still replays the source's current proofs.
#[test]
fn targetless_frames_leave_empty_proofs_for_the_next_target_to_replay() {
    use bevy::ecs::system::RunSystemOnce;
    let key = SubChunkKey::new(0, 3, 0, 4);
    let source = render_scene::terrain_publication::TerrainPublications::default();
    source.retain(true, [(key.chunk(), vec![key])]);
    let mut app = crate::chunk::tests::gpu_publication::noop_gpu_publication_app(
        render_scene::ChunkUploadAcknowledgements::default(),
        ChunkGpuRemovalQueue::default(),
    );
    app.init_resource::<TerrainCoverage>()
        .insert_resource(FarTerrainScene {
            publications: Some(source.clone()),
            ..Default::default()
        });
    let frame = |app: &mut App| {
        let world = app.world_mut();
        world.run_system_once(begin_terrain_coverage).unwrap();
        world.run_system_once(publish_terrain_coverage).unwrap();
    };
    frame(&mut app);
    source.record(key, 2, true);
    frame(&mut app);
    assert_eq!(
        app.world().resource::<TerrainCoverage>().source_revision,
        None
    );

    app.world_mut().resource_mut::<FarTerrainScene>().target =
        Some(Arc::new(far_terrain::TerrainTarget {
            centre: key.chunk(),
            horizon: 32,
            near: Arc::new(HashMap::from([(key.chunk(), HashMap::from([(key, 2)]))])),
            empty_far: Arc::new(HashSet::new()),
        }));
    frame(&mut app);
    let (revision, empty) = source.changed_empty(None).unwrap();
    assert_eq!(
        empty,
        far_terrain::EmptyReceipts::All(HashMap::from([(key, 2)]))
    );
    assert_eq!(
        app.world().resource::<TerrainCoverage>().source_revision,
        Some(revision)
    );
}

/// Both drawers stay admitted and unretirable for the whole fade, in both directions.
#[test]
fn near_and_far_handover_retain_allocations_and_publish_masks_together() {
    use bevy::ecs::system::RunSystemOnce;
    use render_scene::{ChunkUploadAcknowledgements, ChunkUploadBudget};
    let now = std::time::Duration::from_secs(10);
    let key = SubChunkKey::new(0, 0, 0, 0);
    let mut producer = App::new();
    producer
        .add_plugins(MinimalPlugins)
        .insert_resource(ChunkRenderQueue::default())
        .add_plugins(ChunkRenderPlugin::default());
    producer
        .world_mut()
        .resource_mut::<ChunkRenderQueue>()
        .try_update_tracked(
            key,
            crate::chunk::tests::solid_test_mesh(),
            ChunkUploadPriority::new(0.0),
            ChunkUploadToken {
                generation: 1,
                dirty_since: Instant::now(),
            },
        )
        .unwrap();
    producer.update();
    let instance = {
        let world = producer.world_mut();
        world
            .query::<&ChunkRenderInstance>()
            .single(world)
            .unwrap()
            .clone()
    };
    let mut app = crate::chunk::tests::gpu_publication::noop_gpu_publication_app(
        ChunkUploadAcknowledgements::default(),
        ChunkGpuRemovalQueue::default(),
    );
    let device = app.world().resource::<RenderDevice>().clone();
    app.insert_resource(crate::far_terrain::FarTerrainGpu::new(&device))
        .insert_resource(ChunkUploadBudget::new(8, u64::MAX))
        .init_resource::<TerrainCoverage>();
    let entity = app.world_mut().spawn(instance).id();
    app.world_mut().run_system_once(prepare_gpu_chunks).unwrap();
    let tile = far_terrain::TileKey {
        level: 0,
        x: 0,
        z: 0,
    };
    let surface = far_terrain::SurfaceColumn::flat(16, [80; 3]);
    let mesh = Arc::new(far_terrain::mesh_tile(&far_terrain::TileGrid::build(
        tile,
        &tile
            .columns()
            .map(|column| (column, surface.clone()))
            .collect::<Vec<_>>(),
    )));
    let target = |near| {
        Arc::new(far_terrain::TerrainTarget {
            centre: key.chunk(),
            horizon: 32,
            near: Arc::new(if near {
                HashMap::from([(key.chunk(), HashMap::from([(key, 1)]))])
            } else {
                HashMap::new()
            }),
            empty_far: Arc::new(HashSet::new()),
        })
    };
    app.insert_resource(FarTerrainScene {
        target: Some(target(true)),
        tiles: Arc::from([mesh]),
        ..Default::default()
    });
    app.world_mut()
        .run_system_once(begin_terrain_coverage)
        .unwrap();
    app.world_mut()
        .run_system_once(crate::far_terrain::gpu::prepare_far_terrain)
        .unwrap();
    app.insert_resource(Time::<()>::default());
    let publish = |app: &mut App, at| {
        app.world_mut().resource_mut::<Time>().advance_to(at);
        app.world_mut()
            .run_system_once(publish_terrain_coverage)
            .unwrap();
    };
    let column = ColumnPos::new(key.x, key.z);
    publish(&mut app, now);
    assert!(
        app.world()
            .resource::<TerrainCoverage>()
            .mask
            .as_ref()
            .unwrap()
            .contains(column)
    );
    app.world_mut().resource_mut::<FarTerrainScene>().target = Some(target(false));
    publish(&mut app, now);
    assert!(app.world().get::<GpuChunkAllocation>(entity).is_some());
    assert!(
        !app.world()
            .resource::<FarTerrainScene>()
            .residency
            .may_remove_near(column)
    );
    assert!(
        !app.world()
            .resource::<TerrainCoverage>()
            .mask
            .as_ref()
            .unwrap()
            .contains(column)
    );
    publish(&mut app, now + far_terrain::HANDOFF_DURATION / 2);
    assert!(app.world().get::<GpuChunkAllocation>(entity).is_some());
    publish(&mut app, now + far_terrain::HANDOFF_DURATION);
    assert!(app.world().get::<GpuChunkAllocation>(entity).is_none());
    assert!(
        app.world()
            .resource::<FarTerrainScene>()
            .residency
            .may_remove_near(column)
    );
    let back = now + far_terrain::HANDOFF_DURATION;
    app.world_mut().resource_mut::<FarTerrainScene>().target = Some(target(true));
    publish(&mut app, back);
    assert!(app.world().get::<GpuChunkAllocation>(entity).is_some());
    assert!(
        !app.world()
            .resource::<TerrainCoverage>()
            .mask
            .as_ref()
            .unwrap()
            .contains(column)
    );
    publish(&mut app, back + far_terrain::HANDOFF_DURATION);
    assert!(
        app.world()
            .resource::<TerrainCoverage>()
            .mask
            .as_ref()
            .unwrap()
            .contains(column)
    );
    assert!(app.world().get::<GpuChunkAllocation>(entity).is_some());

    // Chunk preparation reports the column of a mesh it withdraws.
    app.world_mut()
        .entity_mut(entity)
        .remove::<ChunkRenderInstance>();
    app.world_mut().run_system_once(prepare_gpu_chunks).unwrap();
    publish(&mut app, back + far_terrain::HANDOFF_DURATION);
    assert!(
        !app.world()
            .resource::<TerrainCoverage>()
            .state
            .owns_near(key.chunk())
    );
}

/// Only changed columns are walked, yet every allocation keeps the component and every column the
/// mask bit that a walk over all of them would give it.
#[test]
fn changed_columns_leave_no_allocation_with_a_stale_drawer() {
    use bevy::ecs::system::RunSystemOnce;
    let mut app = crate::chunk::tests::gpu_publication::noop_gpu_publication_app(
        render_scene::ChunkUploadAcknowledgements::default(),
        ChunkGpuRemovalQueue::default(),
    );
    let device = app.world().resource::<RenderDevice>().clone();
    app.insert_resource(crate::far_terrain::FarTerrainGpu::new(&device))
        .init_resource::<TerrainCoverage>();
    let tile = far_terrain::TileKey {
        level: 0,
        x: 0,
        z: 0,
    };
    let columns: Vec<_> = tile
        .columns()
        .map(|column| ChunkKey::new(0, column.x, column.z))
        .collect();
    let surface = far_terrain::SurfaceColumn::flat(16, [80; 3]);
    let mesh = far_terrain::mesh_tile(&far_terrain::TileGrid::build(
        tile,
        &tile
            .columns()
            .map(|column| (column, surface.clone()))
            .collect::<Vec<_>>(),
    ));
    /// Uploads a section the way chunk preparation does, component included.
    fn upload(app: &mut App, key: SubChunkKey, generation: u64) -> Entity {
        let mut allocation = crate::chunk::tests::retirement_test_allocation();
        allocation.generation = generation;
        allocation.gpu.key = key;
        allocation.gpu.generation = generation;
        let world = app.world_mut();
        let entity = world.spawn(allocation.gpu.clone()).id();
        world
            .resource_mut::<ChunkGpuArena>()
            .allocations
            .insert(entity, allocation);
        world
            .resource_mut::<TerrainCoverage>()
            .publish_full(key, generation);
        entity
    }
    type Required = HashMap<ChunkKey, HashMap<SubChunkKey, u64>>;
    let target = |centre: ChunkKey, horizon: i32, near: &Required| {
        Some(Arc::new(far_terrain::TerrainTarget {
            centre,
            horizon,
            near: Arc::new(near.clone()),
            empty_far: Arc::new(HashSet::new()),
        }))
    };
    let publish = |app: &mut App| {
        let world = app.world_mut();
        world.run_system_once(begin_terrain_coverage).unwrap();
        world.run_system_once(publish_terrain_coverage).unwrap();
        let coverage = world.resource::<TerrainCoverage>();
        let arena = world.resource::<ChunkGpuArena>();
        for (entity, allocation) in arena.allocations.iter() {
            assert_eq!(
                world.get::<GpuChunkAllocation>(*entity).is_some(),
                !arena.pending_removals.contains(entity)
                    && coverage.state.draws_near(allocation.gpu.key.chunk()),
                "{:?}",
                allocation.gpu.key
            );
        }
        if let Some(mask) = &coverage.mask {
            for column in &columns {
                assert_eq!(
                    mask.contains(ColumnPos::new(column.x, column.z)),
                    coverage.state.owns_near(*column),
                    "{column:?}"
                );
            }
        }
    };
    let near_drawn = |app: &App, column| {
        let coverage = app.world().resource::<TerrainCoverage>();
        coverage.state.owns_near(column)
    };
    let near_count = |app: &App| {
        let coverage = app.world().resource::<TerrainCoverage>();
        coverage.state.near_columns().count()
    };

    let mut near = Required::new();
    let mut entities = HashMap::new();
    for &column in &columns {
        for y in 0..2 {
            let key = SubChunkKey::from_chunk(column, y);
            entities.insert(key, upload(&mut app, key, 1));
            near.entry(column).or_default().insert(key, 1);
        }
    }
    let (centre, horizon) = (columns[0], 32);
    app.insert_resource(FarTerrainScene {
        target: target(centre, horizon, &near),
        tiles: Arc::from([Arc::new(mesh)]),
        ..Default::default()
    });
    app.world_mut()
        .run_system_once(crate::far_terrain::gpu::prepare_far_terrain)
        .unwrap();
    publish(&mut app);
    assert_eq!(near_count(&app), columns.len());

    // Far terrain takes one column, and a late upload there stays hidden.
    let outgoing = near.remove(&columns[1]).unwrap();
    app.world_mut().resource_mut::<FarTerrainScene>().target = target(centre, horizon, &near);
    publish(&mut app);
    assert_eq!(near_count(&app), columns.len() - 1);
    let late = SubChunkKey::from_chunk(columns[1], 2);
    upload(&mut app, late, 1);
    publish(&mut app);

    // A block edit replaces the target, then the mesh; its column keeps the near drawer.
    let edited = SubChunkKey::from_chunk(columns[2], 0);
    near.get_mut(&columns[2]).unwrap().insert(edited, 2);
    app.world_mut().resource_mut::<FarTerrainScene>().target = target(centre, horizon, &near);
    publish(&mut app);
    let replaced = entities[&edited];
    let world = app.world_mut();
    let mut arena = world.resource_mut::<ChunkGpuArena>();
    let mut allocation = arena.allocations[&replaced].clone();
    allocation.gpu.generation = 2;
    arena.allocations.insert(replaced, allocation);
    world
        .resource_mut::<TerrainCoverage>()
        .publish_full(edited, 2);
    publish(&mut app);
    assert_eq!(near_count(&app), columns.len() - 1);

    // The far-owned column returns, late section included.
    near.insert(columns[1], outgoing);
    app.world_mut().resource_mut::<FarTerrainScene>().target = target(centre, horizon, &near);
    publish(&mut app);
    assert_eq!(near_count(&app), columns.len());

    // Withdrawing one section hides the rest of its column behind the far drawer.
    let withdrawn = SubChunkKey::from_chunk(columns[3], 1);
    let entity = entities[&withdrawn];
    let world = app.world_mut();
    world
        .resource_mut::<ChunkGpuArena>()
        .pending_removals
        .insert(entity);
    world.entity_mut(entity).remove::<GpuChunkAllocation>();
    world
        .resource_mut::<TerrainCoverage>()
        .invalidate_column(columns[3]);
    publish(&mut app);
    assert_eq!(near_count(&app), columns.len() - 1);

    // A moved or resized view decides the columns it gains or loses, however far it goes. Far
    // preparation running in between adds only columns that near terrain does not own.
    for (centre, horizon, crossed, count) in [
        (columns[0], 0, 15, 1),
        (columns[1], 0, 2, 1),
        (columns[2], 0, 2, 1),
        (columns[5], 1, 8, 9),
        (columns[6], 1, 6, 8),
        (ChunkKey::new(0, 500, 500), 1, 9, 0),
        (columns[0], 32, 16, 15),
    ] {
        let moved = target(centre, horizon, &near);
        app.world_mut().resource_mut::<FarTerrainScene>().target = moved.clone();
        let world = app.world_mut();
        world.run_system_once(begin_terrain_coverage).unwrap();
        world
            .run_system_once(crate::far_terrain::gpu::prepare_far_terrain)
            .unwrap();
        let coverage = world.resource::<TerrainCoverage>();
        let far = world.resource::<crate::far_terrain::FarTerrainGpu>();
        let mut undecided = FastHashSet::default();
        coverage.extend_undecided(
            &mut undecided,
            world.resource::<ChunkGpuArena>(),
            moved.as_deref().unwrap(),
            far.publication_revision(),
        );
        let applied = coverage.applied_target.as_deref().unwrap();
        let moved = moved.as_deref().unwrap();
        let (gained_or_lost, rest): (Vec<_>, Vec<_>) = undecided
            .into_iter()
            .partition(|column| applied.contains(*column) != moved.contains(*column));
        assert_eq!(gained_or_lost.len(), crossed, "{centre:?} at {horizon}");
        assert!(rest.iter().all(|column| !coverage.state.owns_near(*column)));
        publish(&mut app);
        assert_eq!(near_count(&app), count, "{centre:?} at {horizon}");
    }

    // Losing the far tile while the view moves reaches a staged column inside both views.
    assert!(!near_drawn(&app, columns[3]));
    let world = app.world_mut();
    let mut scene = world.resource_mut::<FarTerrainScene>();
    scene.target = target(columns[1], 32, &near);
    scene.tiles = Arc::default();
    world
        .resource_mut::<crate::far_terrain::FarTerrainGpu>()
        .invalidate_publication();
    world
        .run_system_once(crate::far_terrain::gpu::prepare_far_terrain)
        .unwrap();
    publish(&mut app);
    assert!(near_drawn(&app, columns[3]), "its near mesh is all it has");

    // Turning far terrain off admits every column.
    app.world_mut().resource_mut::<FarTerrainScene>().target = None;
    publish(&mut app);
}

/// A mesh withdraws the empty proof it replaces, so once that mesh leaves, the older proof cannot
/// keep a column near.
#[test]
fn a_replaced_empty_proof_does_not_outlive_its_mesh() {
    use bevy::ecs::system::RunSystemOnce;
    let key = SubChunkKey::new(0, 0, 0, 0);
    let source = render_scene::terrain_publication::TerrainPublications::default();
    source.retain(true, [(key.chunk(), vec![key])]);
    source.record(key, 1, true);
    let mut app = crate::chunk::tests::gpu_publication::noop_gpu_publication_app(
        render_scene::ChunkUploadAcknowledgements::default(),
        ChunkGpuRemovalQueue::default(),
    );
    let device = app.world().resource::<RenderDevice>().clone();
    app.insert_resource(crate::far_terrain::FarTerrainGpu::new(&device))
        .init_resource::<TerrainCoverage>();
    let tile = far_terrain::TileKey {
        level: 0,
        x: 0,
        z: 0,
    };
    let surface = far_terrain::SurfaceColumn::flat(16, [80; 3]);
    let columns: Vec<_> = tile.columns().map(|pos| (pos, surface.clone())).collect();
    let mesh = far_terrain::mesh_tile(&far_terrain::TileGrid::build(tile, &columns));
    app.insert_resource(FarTerrainScene {
        publications: Some(source),
        tiles: Arc::from([Arc::new(mesh)]),
        ..Default::default()
    });
    let frame = |app: &mut App, generation| {
        let world = app.world_mut();
        world.resource_mut::<FarTerrainScene>().target =
            Some(Arc::new(far_terrain::TerrainTarget {
                centre: key.chunk(),
                horizon: 32,
                near: Arc::new(HashMap::from([(
                    key.chunk(),
                    HashMap::from([(key, generation)]),
                )])),
                empty_far: Arc::new(HashSet::new()),
            }));
        world.run_system_once(begin_terrain_coverage).unwrap();
        world
            .run_system_once(crate::far_terrain::gpu::prepare_far_terrain)
            .unwrap();
        world.run_system_once(publish_terrain_coverage).unwrap();
        let coverage = world.resource::<TerrainCoverage>();
        coverage.state.owns_near(key.chunk())
    };
    assert!(frame(&mut app, 1), "air needs only its proof");

    let mut allocation = crate::chunk::tests::retirement_test_allocation();
    allocation.generation = 2;
    allocation.gpu.key = key;
    allocation.gpu.generation = 2;
    let world = app.world_mut();
    let entity = world.spawn(allocation.gpu.clone()).id();
    let mut arena = world.resource_mut::<ChunkGpuArena>();
    arena.allocations.insert(entity, allocation);
    let mut coverage = world.resource_mut::<TerrainCoverage>();
    coverage.publish_full(key, 2);
    assert!(frame(&mut app, 2), "the mesh draws");

    let world = app.world_mut();
    let mut arena = world.resource_mut::<ChunkGpuArena>();
    arena.pending_removals.insert(entity);
    world.entity_mut(entity).remove::<GpuChunkAllocation>();
    let mut coverage = world.resource_mut::<TerrainCoverage>();
    coverage.invalidate_column(key.chunk());
    assert!(!frame(&mut app, 3), "nothing near is left to draw");
}
