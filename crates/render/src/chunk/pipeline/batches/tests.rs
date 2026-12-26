use super::*;
use crate::chunk::gpu_cull::app_tests::{
    KEYS, camera_transform, chunk_app, frame, insert_meshes, noop_render_plugin, spawn_camera,
};

/// Builds a visible class in the main-entity order required by Bevy's lookup.
fn class(entities: &[Entity]) -> RenderVisibleEntitiesClass {
    let mut entities = entities
        .iter()
        .map(|&entity| (entity, MainEntity::from(entity)))
        .collect::<Vec<_>>();
    entities.sort_unstable_by_key(|(_, main)| *main);
    RenderVisibleEntitiesClass {
        entities_cpu_culling: entities,
        ..default()
    }
}

/// Runs one queue of `view` over `visible` after `changed` allocations; returns how many
/// sub-chunks the view admitted again.
fn queue(
    retained: &mut RetainedTerrainBatches,
    view: Entity,
    visible: &RenderVisibleEntitiesClass,
    changed: &[Entity],
    reusable: bool,
) -> usize {
    for &entity in changed {
        retained
            .changes
            .record(entity, Some(MainEntity::from(entity)));
    }
    let changes = retained.begin_frame();
    let mut admitted = 0;
    retained
        .refresh_view(view, Some(visible), &changes, reusable)
        .0
        .drawable(&changes, |_, _| {
            admitted += 1;
            None
        });
    admitted
}

#[test]
fn a_still_view_reuses_its_lists_until_its_visible_terrain_changes() {
    let mut world = World::new();
    let [a, b, outside, view] = [(); 4].map(|_| world.spawn_empty().id());
    let mut retained = RetainedTerrainBatches::default();
    let visible = class(&[a, b]);
    assert_eq!(queue(&mut retained, view, &visible, &[], true), 2);
    assert_eq!(queue(&mut retained, view, &visible, &[], true), 0);
    assert_eq!(
        queue(&mut retained, view, &visible, &[outside], true),
        0,
        "an allocation the view does not see leaves its lists alone"
    );
    assert_eq!(queue(&mut retained, view, &visible, &[a], true), 2);
    let grown = class(&[a, b, outside]);
    assert_eq!(queue(&mut retained, view, &grown, &[], true), 3);
    retained.changes.invalidate_all();
    assert_eq!(queue(&mut retained, view, &grown, &[], true), 3);
    assert_eq!(
        retained.stats,
        TerrainBatchStats {
            lists_rebuilt: 4,
            lists_retained: 2,
            ..default()
        }
    );
}

/// Queues a view that draws every sub-chunk; returns the ones it had to admit.
fn admitted(
    retained: &mut RetainedTerrainBatches,
    view: Entity,
    visible: &[Entity],
    changed: &[Entity],
) -> Vec<Entity> {
    for &entity in changed {
        retained
            .changes
            .record(entity, Some(MainEntity::from(entity)));
    }
    let changes = retained.begin_frame();
    let mut admitted = Vec::new();
    let drawable = retained
        .refresh_view(view, Some(&class(visible)), &changes, true)
        .0
        .drawable(&changes, |entity, main| {
            admitted.push(entity);
            Some(DrawableTerrain {
                entity,
                main,
                key: KEYS[0],
                solid: true,
                cutout: false,
                model: false,
                depth_liquid: false,
            })
        })
        .iter()
        .map(|terrain| terrain.entity)
        .collect::<Vec<_>>();
    let expected = class(visible).entities_cpu_culling;
    assert!(
        drawable
            .iter()
            .eq(expected.iter().map(|(entity, _)| entity))
    );
    admitted
}

#[test]
fn only_terrain_that_entered_the_view_or_changed_is_admitted_again() {
    let mut world = World::new();
    let [a, b, c, view] = [(); 4].map(|_| world.spawn_empty().id());
    let mut retained = RetainedTerrainBatches::default();
    let sorted = |entities: &[Entity]| {
        class(entities)
            .iter_visible()
            .map(|(&entity, _)| entity)
            .collect::<Vec<_>>()
    };
    let queue = &mut |visible: &[Entity], changed: &[Entity]| {
        admitted(&mut retained, view, visible, changed)
    };
    assert_eq!(queue(&[a, b], &[]), sorted(&[a, b]));
    assert_eq!(queue(&[b, c], &[]), [c]);
    assert_eq!(queue(&[b, c], &[b]), [b]);
    assert_eq!(queue(&[a, b, c], &[c]), sorted(&[a, c]));
    assert_eq!(queue(&[b], &[a]), []);
    assert_eq!(queue(&[a, b], &[]), [a], "a change while hidden is read");
    retained.changes.record(c, None);
    let before = retained.stats.lists_rebuilt;
    assert_eq!(admitted(&mut retained, view, &[a, b], &[]), []);
    assert_eq!(retained.stats.lists_rebuilt, before + 1);
    retained.changes.record(a, Some(MainEntity::from(a)));
    retained.changes.record(a, None);
    assert_eq!(admitted(&mut retained, view, &[a, b], &[]), [a]);
    retained.changes.invalidate_all();
    assert_eq!(admitted(&mut retained, view, &[a, b], &[]), sorted(&[a, b]));
}

#[test]
fn lists_left_unbuilt_after_going_stale_are_admitted_in_full() {
    let mut world = World::new();
    let [a, b, view] = [(); 3].map(|_| world.spawn_empty().id());
    let mut retained = RetainedTerrainBatches::default();
    admitted(&mut retained, view, &[a, b], &[]);
    retained.changes.record(a, Some(MainEntity::from(a)));
    let changes = retained.begin_frame();
    retained.refresh_view(view, Some(&class(&[b])), &changes, true);
    assert_eq!(admitted(&mut retained, view, &[a, b], &[]).len(), 2);
}

#[test]
fn probe_frames_and_their_successors_admit_every_sub_chunk_again() {
    let mut world = World::new();
    let [a, b, view] = [(); 3].map(|_| world.spawn_empty().id());
    let mut retained = RetainedTerrainBatches::default();
    let visible = class(&[a, b]);
    assert_eq!(queue(&mut retained, view, &visible, &[], true), 2);
    assert_eq!(queue(&mut retained, view, &visible, &[], false), 2);
    assert_eq!(queue(&mut retained, view, &visible, &[], true), 2);
    assert_eq!(queue(&mut retained, view, &visible, &[], true), 0);
}

#[test]
fn views_not_queued_in_the_latest_run_are_forgotten() {
    let mut world = World::new();
    let [a, first, second] = [(); 3].map(|_| world.spawn_empty().id());
    let mut retained = RetainedTerrainBatches::default();
    let visible = class(&[a]);
    assert_eq!(queue(&mut retained, first, &visible, &[], true), 1);
    assert_eq!(queue(&mut retained, second, &visible, &[], true), 1);
    assert_eq!(
        queue(&mut retained, first, &visible, &[], true),
        1,
        "a skipped view may have missed changes"
    );
}

#[test]
fn indirect_cubes_sort_only_for_new_cells_or_new_drawables() {
    let mut world = World::new();
    let [near, far] = [(); 2].map(|_| world.spawn_empty().id());
    let terrain = |entity, x| DrawableTerrain {
        entity,
        main: MainEntity::from(entity),
        key: SubChunkKey::new(0, x, 0, 0),
        solid: false,
        cutout: false,
        model: false,
        depth_liquid: false,
    };
    let mut lists = ViewTerrainLists::default();
    lists
        .source
        .extend([near, far].map(|entity| (entity, MainEntity::from(entity))));
    lists.drawable(&TerrainBatchChanges::default(), |entity, _| {
        Some(terrain(entity, if entity == near { 0 } else { 2 }))
    });
    let eye = Vec3::new(-16.0, 8.0, 8.0);
    let first = lists.indirect_lists(eye, false);
    let mut entity_order = [near, far];
    entity_order.sort();
    assert_eq!(first.visible.as_deref(), Some(&entity_order[..]));
    assert_eq!(first.cubes.as_deref(), Some(&[near, far][..]));
    let still = lists.indirect_lists(eye, false);
    assert!(still.visible.is_none() && still.cubes.is_none() && !still.sorted);
    let moved = lists.indirect_lists(eye + Vec3::X, false);
    assert!(!moved.sorted && moved.cubes.is_none());
    let crossed = lists.indirect_lists(Vec3::ZERO, false);
    assert!(crossed.sorted && crossed.cubes.is_none());
    let far_eye = Vec3::new(64.0, 8.0, 8.0);
    let turned = lists.indirect_lists(far_eye, false);
    assert_eq!(turned.cubes.as_deref(), Some(&[far, near][..]));
    assert!(turned.visible.is_none());

    let requeued = lists.indirect_lists(far_eye, true);
    assert!(!requeued.sorted);
    assert!(requeued.visible.is_some() && requeued.cubes.is_some());
}

#[test]
fn gpu_only_frame_cannot_hide_a_changed_allocation_from_the_next_cpu_frame() {
    let mut world = World::new();
    let [a, view] = [(); 2].map(|_| world.spawn_empty().id());
    let mut retained = RetainedTerrainBatches::default();
    admitted(&mut retained, view, &[a], &[]);
    retained.changes.record(a, Some(MainEntity::from(a)));
    let changes = retained.begin_frame();
    retained.refresh_view(view, Some(&class(&[a])), &changes, true);
    assert_eq!(admitted(&mut retained, view, &[a], &[]), [a]);
}

#[test]
fn remeshing_requeues_commands_but_only_changed_keys_force_a_resort() {
    let mut world = World::new();
    let [a, b, view] = [(); 3].map(|_| world.spawn_empty().id());
    let mut retained = RetainedTerrainBatches::default();
    let mut queue = |key| {
        retained.changes.record(a, Some(MainEntity::from(a)));
        let changes = retained.begin_frame();
        let (lists, _) = retained.refresh_view(view, Some(&class(&[a, b])), &changes, true);
        lists.drawable(&changes, |entity, main| {
            let mut allocation = mixed_allocation();
            if entity == a {
                allocation.key = key;
            }
            Some(DrawableTerrain::new(entity, main, &allocation, false))
        });
        lists.indirect_lists(Vec3::ZERO, false)
    };
    let first = queue(KEYS[0]);
    let replacement = queue(KEYS[0]);
    assert!(first.sorted && !replacement.sorted);
    assert!(Arc::ptr_eq(
        &first.cubes.unwrap(),
        &replacement.cubes.unwrap()
    ));
    assert!(Arc::ptr_eq(
        &first.visible.unwrap(),
        &replacement.visible.unwrap()
    ));
    assert!(queue(KEYS[1]).sorted);
}

/// A solid run, a cutout suffix, both model streams and a depth liquid.
fn mixed_allocation() -> GpuChunkAllocation {
    let mut allocation = crate::chunk::tests::retirement_test_allocation().gpu;
    allocation.cube_layout = CubeQuadLayout::from_solid_counts([1, 0, 0, 0, 0, 0]);
    allocation.model_range = Some(24..28);
    allocation.model_lighting_range = Some(28..30);
    allocation.model_draw_range = Some(30..34);
    allocation.transparent_model_draw_range = Some(34..36);
    allocation.has_depth_liquid = true;
    allocation.depth_liquid_range = Some(3..4);
    allocation
}

#[test]
fn allocation_changes_update_model_counts_and_evict_cached_commands_even_on_overflow() {
    let mut app = App::new();
    app.init_resource::<RetainedTerrainBatches>()
        .init_resource::<ChunkBiomeTints>()
        .add_systems(Update, track_terrain_batch_changes);
    let mixed = mixed_allocation();
    let mut other = mixed.clone();
    other.tint_identity = ChunkBiomeTintIdentity::new(3, 1);
    let a = app.world_mut().spawn(mixed.clone()).id();
    let b = app.world_mut().spawn(other.clone()).id();
    let source = [a, b].map(|entity| (entity, MainEntity::from(entity)));
    let active = ActiveFrameProbe::default();
    let probe = active.scope();
    app.update();
    {
        let mut retained = app.world_mut().resource_mut::<RetainedTerrainBatches>();
        assert_eq!(
            retained.resident_models(),
            summarize_model_workload([&mixed, &other])
        );
        let visible = retained
            .models
            .visible(&source, &probe, mixed.tint_identity);
        assert_eq!(visible, summarize_model_workload([&mixed]));
        assert!(visible.model_ref_count > 0 && visible.model_draw_ref_count > 0);
        retained.indirect.section(a, || Some(&mixed)).unwrap();
        retained.indirect.section(b, || Some(&other)).unwrap();
        retained.begin_frame();
    }
    for _ in 0..=MAX_TRACKED_CHANGES {
        app.world_mut()
            .spawn(crate::chunk::tests::retirement_test_allocation().gpu);
    }
    // Removal and reinsertion in the same frame must use the new model ranges.
    let mut replacement = mixed.clone();
    replacement.generation += 1;
    replacement.transparent_model_draw_range = None;
    app.world_mut()
        .entity_mut(a)
        .remove::<GpuChunkAllocation>()
        .insert(replacement.clone());
    app.world_mut().despawn(b);
    app.update();
    let retained = app.world().resource::<RetainedTerrainBatches>();
    assert!(retained.changes.all);
    assert!(retained.indirect.sections.is_empty());
    assert_eq!(
        retained.resident_models(),
        summarize_model_workload([&replacement])
    );
    assert_eq!(
        retained
            .models
            .visible(&source, &probe, mixed.tint_identity),
        retained.resident_models()
    );
}

#[test]
fn paired_passes_match_independent_draws_across_eyes_and_tint_changes() {
    let mut world = World::new();
    let [a, b, c, missing] = [(); 4].map(|_| world.spawn_empty().id());
    let mixed = mixed_allocation();
    let mut invalid_cube = mixed.clone();
    invalid_cube.cube_lighting_range = None;
    let mut other = mixed.clone();
    other.tint_identity = ChunkBiomeTintIdentity::new(3, 1);
    let allocations = [(a, &mixed), (b, &invalid_cube), (c, &other)];
    let order: Arc<[Entity]> = Arc::from([a, missing, b, c]);
    let active = ActiveFrameProbe::default();
    let mut cache = IndirectInputs::default();
    for (tint, camera, probing) in [
        (mixed.tint_identity, None, false),
        (mixed.tint_identity, Some([32.0; 3]), false),
        (other.tint_identity, Some([-32.0; 3]), false),
        (mixed.tint_identity, None, true),
    ] {
        if probing {
            active.begin(FrameProbe::begin(
                crate::chunk::tests::target_expectation(Instant::now(), []),
                [],
                [mixed.frame_identity(a)],
            ));
        }
        let probe = active.scope();
        let [mut solid, mut cutout, mut model, mut liquid] = std::array::from_fn(|_| {
            let mut batch = ChunkIndirectBatch::default();
            batch.queue(Arc::clone(&order));
            batch
        });
        let mut inputs = BatchInputs {
            cache: &mut cache,
            allocation: |entity| {
                allocations
                    .iter()
                    .find(|(id, _)| *id == entity)
                    .map(|(_, value)| *value)
            },
            probe: &probe,
            tint,
            probing,
        };
        inputs.cubes(&mut solid, &mut cutout, camera);
        inputs.models_and_liquids(&mut model, &mut liquid);
        let expected = [
            pipeline::solid::prepare_solid_indirect_batch_draws(allocations, camera, &probe, tint),
            prepare_indirect_batch_draws(allocations, &probe, tint),
            prepare_model_indirect_batch_draws(allocations, &probe, tint),
            prepare_depth_liquid_indirect_batch_draws(allocations, &probe, tint),
        ];
        for (batch, (commands, drawn)) in [solid, cutout, model, liquid].into_iter().zip(expected) {
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&batch.commands),
                bytemuck::cast_slice::<_, u8>(&commands)
            );
            assert_eq!(batch.drawn_allocations, drawn);
            assert_eq!(batch.stale, probing);
        }
    }
}

#[test]
fn large_indirect_rebuild_reads_only_evicted_allocations() {
    let mut world = World::new();
    let order: Arc<[Entity]> = (0..50_000).map(|_| world.spawn_empty().id()).collect();
    let active = ActiveFrameProbe::default();
    let probe = active.scope();
    let mut cache = IndirectInputs::default();
    let allocation = mixed_allocation();
    let mut batches = [(); 4].map(|_| ChunkIndirectBatch::default());
    for expected_reads in [order.len(), 1] {
        let mut reads = 0;
        for batch in &mut batches {
            batch.queue(Arc::clone(&order));
        }
        let [solid, cutout, model, liquid] = &mut batches;
        let mut inputs = BatchInputs {
            cache: &mut cache,
            allocation: |_| {
                reads += 1;
                Some(&allocation)
            },
            probe: &probe,
            tint: allocation.tint_identity,
            probing: false,
        };
        inputs.cubes(solid, cutout, None);
        inputs.models_and_liquids(model, liquid);
        assert_eq!(reads, expected_reads);
        for batch in &batches {
            assert_eq!(batch.commands.len(), order.len());
            assert_eq!(batch.drawn_allocations.len(), order.len());
        }
        cache.sections.remove(&order[0]);
    }
}

fn stats(app: &App) -> TerrainBatchStats {
    app.sub_app(RenderApp)
        .world()
        .resource::<RetainedTerrainBatches>()
        .stats
}

#[derive(Resource, Default)]
struct QueuedTerrain(usize);

/// Counts the terrain draws queued into every opaque phase this frame.
fn capture_queued_terrain(
    phases: Res<ViewBinnedRenderPhases<Opaque3d>>,
    draw_functions: Res<DrawFunctions<Opaque3d>>,
    mut queued: ResMut<QueuedTerrain>,
) {
    let functions = draw_functions.read();
    queued.0 = phases
        .0
        .values()
        .flat_map(|phase| phase.non_mesh_items.iter())
        .filter(|((batch, _), _)| {
            super::super::opaque::timing_category(&functions, batch.draw_function)
                != RuntimeStage::GpuOpaqueOther
        })
        .map(|(_, items)| items.entities.len())
        .sum();
}

fn queued_terrain(app: &App) -> usize {
    app.sub_app(RenderApp).world().resource::<QueuedTerrain>().0
}

/// The direct-draw path of Apple GPUs: a settled still view queues its retained lists without
/// admitting a sub-chunk again, and only a change it can see rebuilds them.
#[test]
fn a_still_direct_view_rebuilds_its_lists_only_for_visible_changes() {
    let (mut app, _) = chunk_app(
        noop_render_plugin(WgpuFeatures::empty()),
        Msaa::Sample4,
        camera_transform(),
    );
    app.sub_app_mut(RenderApp)
        .world_mut()
        .resource_mut::<super::super::units::TerrainUnitBatches>()
        .disabled = true;
    app.sub_app_mut(RenderApp)
        .init_resource::<QueuedTerrain>()
        .add_systems(
            Render,
            capture_queued_terrain
                .in_set(RenderSystems::Queue)
                .after(crate::chunk::draw::queue_chunks),
        );
    insert_meshes(&mut app, &KEYS);
    for _ in 0..16 {
        frame(&mut app);
    }
    let settled = stats(&app);
    let queued = queued_terrain(&app);
    assert!(queued > 0);
    for _ in 0..4 {
        frame(&mut app);
        assert_eq!(
            queued_terrain(&app),
            queued,
            "retained lists queue the same draws"
        );
    }
    let still = stats(&app);
    assert_eq!(still.lists_rebuilt, settled.lists_rebuilt, "{still:?}");
    assert_eq!(still.lists_retained - settled.lists_retained, 4);

    // Behind the camera: it uploads, but the view never sees it.
    insert_meshes(&mut app, &[SubChunkKey::new(0, -4, 0, -4)]);
    for _ in 0..4 {
        frame(&mut app);
    }
    assert_eq!(stats(&app).lists_rebuilt, still.lists_rebuilt);

    insert_meshes(&mut app, &[SubChunkKey::new(0, 0, 0, 1)]);
    for _ in 0..16 {
        frame(&mut app);
    }
    assert!(stats(&app).lists_rebuilt > still.lists_rebuilt);
    assert!(queued_terrain(&app) > queued);
}

/// Moving inside a cell keeps all commands. Crossing a face plane rebuilds only solid runs.
#[test]
fn a_still_indirect_view_keeps_its_commands_and_a_plane_crossing_rebuilds_only_solid_runs() {
    let (mut app, _) = chunk_app(
        noop_render_plugin(
            WgpuFeatures::MULTI_DRAW_INDIRECT_COUNT | WgpuFeatures::INDIRECT_FIRST_INSTANCE,
        ),
        Msaa::Off,
        camera_transform(),
    );
    app.sub_app_mut(RenderApp)
        .world_mut()
        .resource_mut::<super::super::units::TerrainUnitBatches>()
        .disabled = true;
    spawn_camera(&mut app, camera_transform(), 1);
    insert_meshes(&mut app, &KEYS);
    for _ in 0..8 {
        frame(&mut app);
    }
    let render_world = app.sub_app(RenderApp).world();
    let solid = render_world.resource::<pipeline::solid::ChunkSolidIndirectBatches>();
    let cutout = render_world.resource::<ChunkIndirectBatches>();
    assert_eq!((solid.0.len(), cutout.0.len()), (1, 1));
    let cpu_view = *solid.0.keys().next().unwrap();
    let cpu_camera = render_world.get::<MainEntity>(cpu_view).unwrap().id();
    let commands = solid
        .0
        .values()
        .map(|batch| batch.cubes.command_count)
        .sum::<u32>()
        + cutout
            .0
            .values()
            .map(|batch| batch.command_count)
            .sum::<u32>();
    assert!(
        commands > 0,
        "the CPU-planned view draws through its batches"
    );

    let settled = stats(&app);
    for _ in 0..4 {
        frame(&mut app);
    }
    let still = stats(&app);
    assert_eq!(still.batches_rebuilt, settled.batches_rebuilt, "{still:?}");
    assert_eq!(still.batches_retained - settled.batches_retained, 16);

    let translate = |app: &mut App, x: f32| {
        app.world_mut()
            .get_mut::<Transform>(cpu_camera)
            .unwrap()
            .translation
            .x = x;
        frame(app);
        stats(app)
    };
    let inside = translate(&mut app, -5.5);
    assert_eq!(inside.batches_rebuilt, still.batches_rebuilt, "{inside:?}");
    assert_eq!(inside.cube_sorts, still.cube_sorts);
    let crossed = translate(&mut app, 1.0);
    assert_eq!(
        crossed.batches_rebuilt - inside.batches_rebuilt,
        1,
        "{crossed:?}"
    );
    assert_eq!(crossed.lists_rebuilt, inside.lists_rebuilt);
}
