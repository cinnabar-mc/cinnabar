use super::*;
use crate::chunk::gpu_cull::app_tests::{
    KEYS, camera_transform, chunk_app, frame, insert_meshes, noop_render_plugin,
};

#[derive(Resource, Default)]
struct LegacyDraws {
    quads: [Vec<(u32, u32)>; 4],
    items: usize,
    draws: usize,
}

/// Expands the actual per-section phase order into origin/quad addresses for comparison.
fn capture_legacy(
    phases: Res<ViewBinnedRenderPhases<Opaque3d>>,
    functions: Res<DrawFunctions<Opaque3d>>,
    allocations: Query<&GpuChunkAllocation>,
    views: Query<&ExtractedView>,
    mut capture: ResMut<LegacyDraws>,
) {
    *capture = default();
    let functions = functions.read();
    let view = views.iter().next().unwrap();
    let camera = pipeline::solid::solid_cull_camera(view);
    for phase in phases.0.values() {
        for ((key, _), bin) in &phase.non_mesh_items {
            let stream = match pipeline::opaque::timing_category(&functions, key.draw_function) {
                RuntimeStage::GpuTerrainSolid => 0,
                RuntimeStage::GpuTerrainCutout => 1,
                RuntimeStage::GpuTerrainModel => 2,
                RuntimeStage::GpuTerrainDepthLiquid => 3,
                _ => continue,
            };
            for entity in bin.entities.values() {
                let Ok(allocation) = allocations.get(*entity) else {
                    continue;
                };
                capture.items += 1;
                let commands = match stream {
                    0 => solid_indirect_commands(allocation, camera)
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>(),
                    1 => cutout_indirect_command(allocation).into_iter().collect(),
                    2 => model_direct_draw_command(allocation).into_iter().collect(),
                    _ => depth_liquid_direct_draw_command(allocation)
                        .into_iter()
                        .collect(),
                };
                capture.draws += commands.len();
                for command in commands {
                    capture.quads[stream].extend(
                        (command.first_instance..command.first_instance + command.instance_count)
                            .map(move |quad| (allocation.metadata_index, quad)),
                    );
                }
            }
        }
    }
}

#[test]
fn direct_batches_collapse_section_draws_and_keep_each_sections_quad_order() {
    let (mut app, _) = chunk_app(
        noop_render_plugin(WgpuFeatures::empty()),
        Msaa::Off,
        camera_transform(),
    );
    app.sub_app_mut(RenderApp)
        .world_mut()
        .resource_mut::<gpu_cull::DirectOcclusionSupport>()
        .0 = false;
    app.sub_app_mut(RenderApp)
        .world_mut()
        .resource_mut::<TerrainUnitBatches>()
        .disabled = true;
    app.sub_app_mut(RenderApp)
        .init_resource::<LegacyDraws>()
        .add_systems(
            Render,
            capture_legacy
                .in_set(RenderSystems::Queue)
                .after(crate::chunk::draw::queue_chunks),
        );
    insert_meshes(&mut app, &KEYS);
    for _ in 0..8 {
        frame(&mut app);
    }
    let legacy = app.sub_app(RenderApp).world().resource::<LegacyDraws>();
    let (expected, items, draws) = (legacy.quads.clone(), legacy.items, legacy.draws);
    assert!(draws >= KEYS.len());
    app.sub_app_mut(RenderApp)
        .world_mut()
        .resource_mut::<TerrainUnitBatches>()
        .disabled = false;
    frame(&mut app);
    let batches = app
        .sub_app(RenderApp)
        .world()
        .resource::<TerrainUnitBatches>();
    assert!(
        batches.stats.phase_items < items as u64,
        "{:?}",
        batches.stats
    );
    assert!(batches.stats.draws < draws as u64, "{:?}", batches.stats);
    assert!(batches.stats.list_bytes_uploaded > 0);
    assert_eq!(batches.views.len(), 1);
    let view = batches.views.values().next().unwrap();
    // Batches may order sections differently; each section's quads keep their exact order.
    let by_section = |mut quads: Vec<(u32, u32)>| {
        quads.sort_by_key(|&(origin, _)| origin);
        quads
    };
    for (stream, expected) in view.streams.iter().zip(&expected) {
        let actual = stream
            .visible_units()
            .flat_map(|unit| {
                (0..unit.quad_count).map(move |quad| (unit.origin_slot, unit.stream_start + quad))
            })
            .collect::<Vec<_>>();
        assert_eq!(by_section(actual), by_section(expected.clone()));
    }
    frame(&mut app);
    assert_eq!(
        app.sub_app(RenderApp)
            .world()
            .resource::<TerrainUnitBatches>()
            .stats
            .list_bytes_uploaded,
        0
    );
    insert_meshes(&mut app, &KEYS[..1]);
    for _ in 0..4 {
        frame(&mut app);
    }
    let world = app.sub_app_mut(RenderApp).world_mut();
    let current = world
        .query::<&GpuChunkAllocation>()
        .iter(world)
        .map(|allocation| (allocation.key, allocation.generation))
        .collect::<HashMap<_, _>>();
    let batches = world.resource::<TerrainUnitBatches>();
    for view in batches.views.values() {
        for section in view.sources.streams.iter().flatten() {
            assert!(
                section
                    .units
                    .iter()
                    .all(|unit| unit.allocation_generation == current[&section.key])
            );
        }
    }
}

#[test]
fn unit_indices_keep_the_quad_winding_and_fit_the_existing_storage_budget() {
    assert_eq!(indices().len(), index_count() as usize);
    let all = indices();
    let (quads, rest) = all.as_chunks::<{ STATIC_QUAD_INDICES.len() }>();
    assert!(rest.is_empty());
    for (quad, indices) in quads.iter().enumerate() {
        assert_eq!(
            *indices,
            STATIC_QUAD_INDICES.map(|index| quad as u32 * 4 + index)
        );
    }
    let storage_slots = pipeline::layouts::opaque_chunk_bind_group_layout()
        .entries
        .iter()
        .chain(bind_group_layout().entries.iter())
        .filter(|entry| {
            entry.visibility.contains(ShaderStages::VERTEX)
                && matches!(
                    entry.ty,
                    BindingType::Buffer {
                        ty: BufferBindingType::Storage { .. },
                        ..
                    }
                )
        })
        .count() as u32;
    assert_eq!(storage_slots, required_vertex_storage_buffers());
    let mut limits = wgpu::Limits {
        max_storage_buffers_per_shader_stage: storage_slots,
        ..default()
    };
    assert!(supported(ChunkDrawMode::Direct, &limits));
    assert!(!supported(ChunkDrawMode::MultiDrawIndirect, &limits));
    limits.max_storage_buffers_per_shader_stage -= 1;
    assert!(!supported(ChunkDrawMode::Direct, &limits));
}

#[derive(Resource, Default)]
struct PassOrderChecks {
    early: usize,
    ordinary: usize,
}

/// Checks selected solid quads against the current early-pass order before that plan is consumed.
fn check_solid_pass_order(
    batches: Res<TerrainUnitBatches>,
    occlusion: Res<gpu_cull::direct::DirectOcclusion>,
    allocations: Query<&GpuChunkAllocation>,
    mut checks: ResMut<PassOrderChecks>,
) {
    for (&entity, view) in &batches.views {
        let batch = &view.streams[0];
        let Some(order) = occlusion.solid_order(entity) else {
            checks.ordinary += 1;
            continue;
        };
        checks.early += 1;
        let expected = order
            .iter()
            .flat_map(|&(entity, _)| {
                let allocation = allocations.get(entity).unwrap();
                solid_indirect_commands(allocation, view.camera)
                    .into_iter()
                    .flatten()
                    .flat_map(|command| {
                        (command.first_instance..command.first_instance + command.instance_count)
                            .map(move |quad| (allocation.metadata_index, quad))
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let actual = batch
            .visible_units()
            .flat_map(|unit| {
                (0..unit.quad_count).map(move |quad| (unit.origin_slot, unit.stream_start + quad))
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }
}

#[test]
fn direct_occlusion_passes_keep_their_order_when_batched() {
    let (mut app, camera) = chunk_app(
        noop_render_plugin(WgpuFeatures::empty()),
        Msaa::Off,
        camera_transform(),
    );
    app.sub_app_mut(RenderApp)
        .init_resource::<PassOrderChecks>()
        .add_systems(
            Render,
            check_solid_pass_order
                .in_set(RenderSystems::PrepareResources)
                .after(super::prepare::prepare_units),
        );
    insert_meshes(&mut app, &KEYS);
    for _ in 0..8 {
        frame(&mut app);
    }
    app.world_mut()
        .get_mut::<Transform>(camera)
        .unwrap()
        .translation
        .x += 8.0;
    for _ in 0..8 {
        frame(&mut app);
    }
    let checks = app.sub_app(RenderApp).world().resource::<PassOrderChecks>();
    assert!(checks.early > 0);
    assert!(checks.ordinary > 0);
}

/// Provides valid, disjoint cube, model and liquid streams with tails across multiple units.
fn mixed_allocation() -> GpuChunkAllocation {
    GpuChunkAllocation {
        key: SubChunkKey::new(0, 0, 0, 0),
        generation: 17,
        tint_identity: ChunkBiomeTintIdentity::default(),
        quad_range: 100..290,
        model_layout: None,
        cube_layout: CubeQuadLayout::from_solid_counts([10, 30, 0, 1, 65, 0]),
        cube_lighting_range: Some(600..980),
        model_range: Some(1000..1040),
        model_lighting_range: Some(1040..1070),
        model_draw_range: Some(1070..1330),
        transparent_model_draw_range: None,
        liquid_range: Some(2000..2532),
        liquid_lighting_range: Some(2532..2798),
        has_depth_liquid: true,
        has_transparent_liquid: true,
        depth_liquid_range: Some(501..633),
        order_independent_liquid: false,
        eligible_water_sheet: false,
        metadata_index: 7,
    }
}

#[test]
fn descriptors_preserve_every_validated_stream_and_facing_class() {
    let allocation = mixed_allocation();
    for camera in [None, Some([-2.0; 3]), Some([20.0; 3]), Some([8.0; 3])] {
        let facing = camera.map_or(meshing::FaceMask::ALL, |eye| {
            meshing::sub_chunk_facing_faces([0; 3], eye)
        });
        let expected = [
            solid_indirect_commands(&allocation, camera)
                .unwrap()
                .collect::<Vec<_>>(),
            cutout_indirect_command(&allocation).into_iter().collect(),
            model_direct_draw_command(&allocation).into_iter().collect(),
            depth_liquid_direct_draw_command(&allocation)
                .into_iter()
                .collect(),
        ];
        for (stream, commands) in expected.into_iter().enumerate() {
            let descriptors =
                sources::allocation_units(&allocation, stream, &contacts::Demotions::None);
            assert!(
                descriptors
                    .iter()
                    .all(|unit| unit.origin_slot == allocation.metadata_index
                        && unit.allocation_generation == allocation.generation
                        && unit.quad_count <= QUADS_PER_UNIT)
            );
            let mut visible = Vec::new();
            render_model::terrain_units::TerrainUnit::compact(
                &descriptors,
                |unit| {
                    unit.facing
                        .is_none_or(|face| facing.contains(meshing::Face::ALL[face as usize]))
                },
                &mut visible,
            );
            let actual = visible
                .iter()
                .flat_map(|unit| unit.stream_start..unit.stream_start + unit.quad_count)
                .collect::<Vec<_>>();
            let expected = commands
                .iter()
                .flat_map(|command| {
                    command.first_instance..command.first_instance + command.instance_count
                })
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "stream {stream}, camera {camera:?}");
        }
    }
}

/// Builds source publications through the production allocation query and validation.
fn source_snapshot(
    world: &mut World,
    entities: &[Entity],
    previous: Option<&UnitSources>,
    changed: &[Entity],
) -> UnitSources {
    snapshot_with_contacts(world, entities, previous, changed, &mut default())
}

/// Keeps a view's spatial index alive across publications.
fn snapshot_with_contacts(
    world: &mut World,
    entities: &[Entity],
    previous: Option<&UnitSources>,
    changed: &[Entity],
    contacts: &mut contacts::ModelContacts,
) -> UnitSources {
    let mut changes = crate::chunk::pipeline::batches::TerrainBatchChanges::default();
    for &entity in changed {
        changes.record(entity, Some(MainEntity::from(entity)));
    }
    let mut state = bevy::ecs::system::SystemState::<Query<&GpuChunkAllocation>>::new(world);
    let allocations = state.get(world).unwrap();
    let drawable = entities
        .iter()
        .map(|&entity| {
            crate::chunk::pipeline::batches::DrawableTerrain::new(
                entity,
                MainEntity::from(entity),
                allocations.get(entity).unwrap(),
                true,
            )
        })
        .collect::<Vec<_>>();
    UnitSources::build(&drawable, &allocations, previous, &changes, contacts)
}

#[test]
fn source_refresh_reuses_unchanged_descriptors_and_invalidates_reused_addresses() {
    let mut world = World::new();
    let [a, b] = [(); 2].map(|_| world.spawn(mixed_allocation()).id());
    let first = source_snapshot(&mut world, &[a, b], None, &[]);
    world.get_mut::<GpuChunkAllocation>(a).unwrap().generation += 1;
    let changed = source_snapshot(&mut world, &[a, b], Some(&first), &[a]);
    for stream in 0..4 {
        let old_a = first.section(stream, a).unwrap();
        let new_a = changed.section(stream, a).unwrap();
        let old_b = first.section(stream, b).unwrap();
        let new_b = changed.section(stream, b).unwrap();
        assert!(!Arc::ptr_eq(old_a, new_a));
        assert!(Arc::ptr_eq(old_b, new_b));
        assert!(
            new_a
                .units
                .iter()
                .all(|unit| unit.allocation_generation == 18)
        );
    }
    // Metadata relocation must refresh even if the mesh generation is unchanged.
    world
        .get_mut::<GpuChunkAllocation>(a)
        .unwrap()
        .metadata_index = 21;
    let relocated = source_snapshot(&mut world, &[a, b], Some(&changed), &[a]);
    for stream in 0..4 {
        let source = relocated.section(stream, a).unwrap();
        assert!(source.units.iter().all(|unit| unit.origin_slot == 21));
    }
    // A removed source cannot remain reachable through the cached section lookup.
    let removed = source_snapshot(&mut world, &[b], Some(&relocated), &[]);
    assert!((0..4).all(|stream| removed.section(stream, a).is_none()));
}

impl TerrainUnitBatches {
    /// Reads what each direct-draw page submits: its reference count and the descriptors its
    /// references resolve to, in draw order. Descriptor slots are stable across frames, so
    /// their order and any unreferenced slot or tail depend on history rather than on the
    /// publication the shader draws.
    pub(in crate::chunk) fn publication_snapshot(
        &self,
        device: &RenderDevice,
        queue: &RenderQueue,
    ) -> Vec<Vec<u8>> {
        let mut views = self.views.iter().collect::<Vec<_>>();
        views.sort_unstable_by_key(|(entity, _)| **entity);
        views
            .into_iter()
            .flat_map(|(_, view)| view.streams.iter().chain(std::iter::once(&view.occluders)))
            .flat_map(|stream| &stream.pages)
            .map(|page| {
                let bytes = crate::render_test_support::read_buffer(
                    device,
                    queue,
                    &page.buffer,
                    0,
                    page.buffer.size(),
                );
                let records: &[VisibleTerrainUnit] = bytemuck::cast_slice(&bytes);
                let [references, count, ..] = bytemuck::cast::<_, [u32; 4]>(records[0]);
                let references: &[u32] = bytemuck::cast_slice(&records[references as usize..]);
                let mut submitted = count.to_le_bytes().to_vec();
                for &slot in &references[..count as usize] {
                    submitted.extend_from_slice(bytemuck::bytes_of(&records[1 + slot as usize]));
                }
                submitted
            })
            .collect()
    }
}

#[test]
fn opaque_streams_draw_solid_before_cutout_whichever_section_comes_first() {
    let mut world = World::new();
    let [cutout_only, mixed] = [(); 2].map(|_| world.spawn(mixed_allocation()).id());
    let mut state = bevy::ecs::system::SystemState::<Query<&GpuChunkAllocation>>::new(&mut world);
    let allocations = state.get(&world).unwrap();
    let drawable = [cutout_only, mixed].map(|entity| {
        crate::chunk::pipeline::batches::DrawableTerrain::new(
            entity,
            MainEntity::from(entity),
            allocations.get(entity).unwrap(),
            true,
        )
    });
    let mut drawable = drawable.to_vec();
    drawable[0].solid = false;
    drawable[0].model = false;
    drawable[0].depth_liquid = false;
    assert!(drawable[0].cutout && drawable[1].solid);
    let sources = UnitSources::build(&drawable, &allocations, None, &default(), &mut default());
    assert_eq!(sources.order, [0, 1, 2, 3]);
}

#[test]
fn sections_are_ordered_nearest_first_from_the_eye() {
    let mut world = World::new();
    let sections = [3, 0, 5, 1, 4, 2].map(|x| {
        super::sources::SectionUnits::fixture_at(
            world.spawn_empty().id(),
            SubChunkKey::new(0, x, 0, 0),
            Vec::new(),
        )
    });
    let order = super::sources::near_first(&sections, [-4.0, 8.0, 8.0]);
    let xs = order
        .iter()
        .map(|entity| {
            let section = sections.iter().find(|s| s.entity == *entity).unwrap();
            section.key.x
        })
        .collect::<Vec<_>>();
    assert_eq!(xs, [0, 1, 2, 3, 4, 5]);
}

#[test]
fn equidistant_sections_keep_entity_order_when_the_visible_list_changes() {
    let mut world = World::new();
    let mut sections = [0, 1].map(|x| {
        sources::SectionUnits::fixture_at(
            world.spawn_empty().id(),
            SubChunkKey::new(0, x, 0, 0),
            Vec::new(),
        )
    });
    let mut expected = sections.each_ref().map(|section| section.entity);
    expected.sort_unstable();
    let eye = [16.0, 8.0, 8.0];
    assert_eq!(sources::near_first(&sections, eye), expected);
    sections.reverse();
    assert_eq!(sources::near_first(&sections, eye), expected);
}

#[test]
fn prepared_solid_sections_are_submitted_nearest_first() {
    let (mut app, _) = chunk_app(
        noop_render_plugin(WgpuFeatures::empty()),
        Msaa::Off,
        camera_transform(),
    );
    // Without the occlusion terrain pass, the solid stream uses the ordinary section order.
    app.sub_app_mut(RenderApp)
        .world_mut()
        .resource_mut::<gpu_cull::DirectOcclusionSupport>()
        .0 = false;
    let keys = (0..3)
        .flat_map(|x| (0..3).map(move |z| SubChunkKey::new(0, x, 0, z)))
        .collect::<Vec<_>>();
    insert_meshes(&mut app, &keys);
    for _ in 0..8 {
        frame(&mut app);
    }
    let batches = app
        .sub_app(RenderApp)
        .world()
        .resource::<TerrainUnitBatches>();
    let view = batches.views.values().next().unwrap();
    let eye = view.camera.unwrap();
    let distance = |entity: &Entity| {
        let section = view.sources.section(0, *entity).unwrap();
        let origin = chunk_origin(section.key);
        (0..3)
            .map(|axis| f64::from(origin[axis]) + 8.0 - eye[axis])
            .map(|delta| delta * delta)
            .sum::<f64>()
    };
    let selected = &view.streams[0].selected;
    assert!(selected.len() >= 3, "{}", selected.len());
    assert!(
        selected
            .windows(2)
            .all(|pair| distance(&pair[0]) <= distance(&pair[1])),
        "{:?}",
        selected.iter().map(distance).collect::<Vec<_>>()
    );
}

#[test]
fn nearest_first_order_includes_sections_published_while_it_was_unused() {
    let (mut app, camera) = chunk_app(
        noop_render_plugin(WgpuFeatures::empty()),
        Msaa::Off,
        camera_transform(),
    );
    app.sub_app_mut(RenderApp)
        .world_mut()
        .resource_mut::<gpu_cull::DirectOcclusionSupport>()
        .0 = false;
    insert_meshes(&mut app, &KEYS[..1]);
    for _ in 0..8 {
        frame(&mut app);
    }
    // An orthographic view has no culling camera, so its streams keep source order.
    app.world_mut()
        .entity_mut(camera)
        .insert(bevy::camera::Projection::Orthographic(
            bevy::camera::OrthographicProjection::default_3d(),
        ));
    for _ in 0..2 {
        frame(&mut app);
    }
    insert_meshes(&mut app, &KEYS[1..]);
    for _ in 0..8 {
        frame(&mut app);
    }
    // Back in the same eye block, the order must cover the section published meanwhile.
    app.world_mut()
        .entity_mut(camera)
        .insert(bevy::camera::Projection::default());
    for _ in 0..2 {
        frame(&mut app);
    }
    let batches = app
        .sub_app(RenderApp)
        .world()
        .resource::<TerrainUnitBatches>();
    let view = batches.views.values().next().unwrap();
    assert!(view.camera.is_some());
    let mut published = view.sources.streams[0]
        .iter()
        .map(|section| section.entity)
        .collect::<Vec<_>>();
    assert_eq!(published.len(), KEYS.len());
    let mut selected = view.streams[0].selected.clone();
    published.sort();
    selected.sort();
    assert_eq!(selected, published);
}

/// Five units with one solid prefix and disjoint cutout units.
fn split_allocation() -> GpuChunkAllocation {
    let mut allocation = mixed_allocation();
    allocation.model_layout = Some(Arc::new(gpu::model_layout::ModelLayout {
        solid: QUADS_PER_UNIT,
        bounds: [vec![[[0; 3], [1; 3]]], vec![[[3; 3], [4; 3]]; 4]],
    }));
    allocation
}

#[test]
fn model_runs_follow_cutout_cubes_and_precede_liquid_without_losing_a_tail() {
    let mut world = World::new();
    let allocation = split_allocation();
    let command = model_direct_draw_command(&allocation).unwrap();
    let entity = world.spawn(allocation).id();
    let sources = source_snapshot(&mut world, &[entity], None, &[]);
    assert_eq!(sources.order, [0, 1, MODEL_SOLID, MODEL_CUTOUT, LIQUID]);
    let draws = [MODEL_SOLID, MODEL_CUTOUT]
        .into_iter()
        .flat_map(|stream| {
            sources
                .section(stream, entity)
                .unwrap()
                .units
                .iter()
                .flat_map(|unit| unit.stream_start..unit.stream_start + unit.quad_count)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        draws,
        (command.first_instance..command.first_instance + command.instance_count)
            .collect::<Vec<_>>()
    );
    assert_eq!(sources.section(MODEL_SOLID, entity).unwrap().units.len(), 1);
}

#[test]
fn touching_sections_rejoin_the_cutout_pass_until_the_neighbour_leaves() {
    let mut world = World::new();
    let mut other = split_allocation();
    other.key = SubChunkKey::new(0, -1, 0, 0);
    let layout = Arc::get_mut(other.model_layout.as_mut().unwrap()).unwrap();
    layout.bounds[1][0] = [[15, 0, 0], [16, 1, 1]];
    let a = world.spawn(split_allocation()).id();
    let b = world.spawn(other).id();
    let single = source_snapshot(&mut world, &[a], None, &[]);
    let both = source_snapshot(&mut world, &[a, b], Some(&single), &[]);
    assert!(both.section(MODEL_SOLID, a).is_none());
    assert_eq!(both.section(MODEL_CUTOUT, a).unwrap().units.len(), 5);
    assert_eq!(both.section(MODEL_SOLID, b).unwrap().units.len(), 1);
    let again = source_snapshot(&mut world, &[a], Some(&both), &[]);
    assert_eq!(again.order, single.order);
    assert_eq!(again.section(MODEL_CUTOUT, a).unwrap().units.len(), 4);
}

#[test]
fn only_a_cutout_can_start_a_chain_of_boundary_ties() {
    let mut world = World::new();
    let sections = [-1, 0, 1].map(|x| {
        let mut allocation = split_allocation();
        allocation.key = SubChunkKey::new(0, x, 0, 0);
        let layout = Arc::get_mut(allocation.model_layout.as_mut().unwrap()).unwrap();
        if x == -1 {
            layout.bounds[1][0] = [[15, 0, 0], [16, 1, 1]];
        } else {
            layout.bounds[0][0] = [[0, 0, 0], [16, 1, 1]];
        }
        world.spawn(allocation).id()
    });
    let pair = source_snapshot(&mut world, &sections[1..], None, &[]);
    assert_eq!(pair.streams[MODEL_SOLID].len(), 2);
    let all = source_snapshot(&mut world, &sections, Some(&pair), &[]);
    assert_eq!(all.streams[MODEL_SOLID].len(), 1);
    assert!(all.section(MODEL_SOLID, sections[0]).is_some());
}

#[test]
fn near_order_reuses_four_block_cells_across_small_camera_steps() {
    let cell = prepare::near_cell;
    assert_eq!(cell([0.1, -3.9, 4.0]), cell([3.9, -0.1, 7.99]));
    assert_ne!(cell([-0.1; 3]), cell([0.0; 3]));
    assert_ne!(cell([3.99; 3]), cell([4.0; 3]));
    assert_ne!(
        meshing::facing_cell([0.0; 3]),
        meshing::facing_cell([0.1; 3])
    );
    assert_eq!(cell([0.0; 3]), cell([0.1; 3]));
}

#[test]
fn rewriting_a_single_stream_keeps_its_order_and_the_other_streams_clean() {
    let mut world = World::new();
    let entity = world.spawn_empty().id();
    let view = world.spawn_empty().id();
    let sections = || UnitSources::fixture(&[sources::SectionUnits::fixture(entity, Vec::new())]);
    let mut batches = TerrainUnitBatches::default();
    let eye = [1.0; 3];
    batches.queue(view, sections(), Some(eye));
    let first = batches.views.get_mut(&view).unwrap();
    first.stale.fill(false);
    first.streams[0].near_eye = Some(prepare::near_cell(eye));
    batches.queue(view, sections(), Some(eye));
    let refreshed = &batches.views[&view];
    assert!(refreshed.stale[0]);
    assert!(refreshed.stale[1..].iter().all(|&stale| !stale));
    assert_eq!(refreshed.streams[0].near_eye, Some(prepare::near_cell(eye)));
    batches.queue(view, UnitSources::fixture(&[]), Some(eye));
    assert!(batches.views[&view].streams[0].near_eye.is_none());
}

#[test]
fn a_cutout_cannot_bridge_disjoint_solid_units_in_one_section() {
    let mut world = World::new();
    let mut centre = split_allocation();
    let layout = Arc::get_mut(centre.model_layout.as_mut().unwrap()).unwrap();
    layout.solid = 2 * QUADS_PER_UNIT;
    layout.bounds[0].push([[15, 0, 0], [16, 1, 1]]);
    layout.bounds[1].pop();
    let centre = world.spawn(centre).id();
    let mut right = split_allocation();
    right.key = SubChunkKey::new(0, 1, 0, 0);
    let right = world.spawn(right).id();
    let mut left = split_allocation();
    left.key = SubChunkKey::new(0, -1, 0, 0);
    Arc::get_mut(left.model_layout.as_mut().unwrap())
        .unwrap()
        .bounds[1][0] = [[15, 0, 0], [16, 1, 1]];
    let left = world.spawn(left).id();
    let mut contacts = contacts::ModelContacts::default();
    let pair = [centre, right];
    let all = [centre, right, left];
    let before = snapshot_with_contacts(&mut world, &pair, None, &[], &mut contacts);
    let tied = snapshot_with_contacts(&mut world, &all, Some(&before), &[], &mut contacts);
    assert_eq!(tied.section(MODEL_SOLID, centre).unwrap().units.len(), 1);
    assert_eq!(tied.section(MODEL_CUTOUT, centre).unwrap().units.len(), 4);
    assert!(Arc::ptr_eq(
        before.section(MODEL_SOLID, right).unwrap(),
        tied.section(MODEL_SOLID, right).unwrap()
    ));
    let after = snapshot_with_contacts(&mut world, &pair, Some(&tied), &[], &mut contacts);
    assert_eq!(after.section(MODEL_SOLID, centre).unwrap().units.len(), 2);
    assert_eq!(after.section(MODEL_CUTOUT, centre).unwrap().units.len(), 3);
}

#[test]
fn incremental_ties_match_fresh_views_through_changes_and_removals() {
    let mut world = World::new();
    let sections = (-2..=2)
        .map(|x| {
            let mut allocation = split_allocation();
            allocation.key = SubChunkKey::new(0, x, 0, 0);
            let layout = Arc::get_mut(allocation.model_layout.as_mut().unwrap()).unwrap();
            layout.bounds[0][0] = [[0, 0, 0], [16, 1, 1]];
            world.spawn(allocation).id()
        })
        .collect::<Vec<_>>();
    let mut contacts = contacts::ModelContacts::default();
    let mut previous = None;
    for (count, cutout) in [
        (5, true),
        (4, true),
        (5, false),
        (5, true),
        (2, false),
        (5, false),
    ] {
        let mut allocation = world.get_mut::<GpuChunkAllocation>(sections[0]).unwrap();
        let layout = Arc::get_mut(allocation.model_layout.as_mut().unwrap()).unwrap();
        layout.bounds[1][0] = if cutout {
            [[15, 0, 0], [16, 1, 1]]
        } else {
            [[3; 3], [4; 3]]
        };
        let visible = &sections[..count];
        let next = snapshot_with_contacts(
            &mut world,
            visible,
            previous.as_ref(),
            &sections[..1],
            &mut contacts,
        );
        let fresh = source_snapshot(&mut world, visible, None, &[]);
        for stream in [MODEL_SOLID, MODEL_CUTOUT] {
            for &entity in visible {
                let units = |source: &UnitSources| {
                    source
                        .section(stream, entity)
                        .map(|s| s.units.iter().map(|u| u.descriptor()).collect::<Vec<_>>())
                };
                assert_eq!(units(&next), units(&fresh));
            }
        }
        previous = Some(next);
    }
}
