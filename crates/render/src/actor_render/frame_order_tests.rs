use bevy::ecs::system::RunSystemOnce;
use render_api::PoseGeneration;
use std::sync::Arc;

use bevy::{
    app::SubApp,
    asset::Assets,
    core_pipeline::core_3d::{Opaque3d, Transparent3d},
    diagnostic::FrameCount,
    ecs::schedule::Schedule,
    prelude::*,
    render::{
        ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems,
        batching::gpu_preprocessing::GpuPreprocessingMode,
        render_phase::{
            DrawFunctions, PhaseItemExtraIndex, ViewBinnedRenderPhases, ViewSortedRenderPhases,
        },
        view::{ExtractedView, ViewUniforms, prepare_view_uniforms},
    },
};
use render_model::{ActorRigVertex, EntityRigId};

use super::super::{
    ActorGpu, ActorRenderPlugin, DrawActorCommands, DrawTransparentActorCommands,
    prepare_actor_bind_group, prepare_actor_resources,
};
use {
    render_model::{
        ActorDrawManifestEntry, ActorRenderIdentity, ActorRigGeometrySpan, ActorRigRoute,
    },
    render_scene::ActorRenderFrame,
};

#[derive(Resource, Default)]
struct ExecutedFrames(Vec<(u64, Vec<u32>)>);

fn reset_phases(
    views: Query<&ExtractedView>,
    mut opaque: ResMut<ViewBinnedRenderPhases<Opaque3d>>,
    mut transparent: ResMut<ViewSortedRenderPhases<Transparent3d>>,
) {
    for view in &views {
        opaque.prepare_for_new_frame(view.retained_view_entity, GpuPreprocessingMode::None);
        transparent.prepare_for_new_frame(view.retained_view_entity);
    }
}

/// Replays queued command partitions and checks they cover every prepared instance once.
fn inspect_executed_frame(world: &mut World) {
    let retained = world
        .query::<&ExtractedView>()
        .single(world)
        .unwrap()
        .retained_view_entity;
    let transparent_draw = world
        .resource::<DrawFunctions<Transparent3d>>()
        .read()
        .id::<DrawTransparentActorCommands>();
    let opaque_draw = world
        .resource::<DrawFunctions<Opaque3d>>()
        .read()
        .id::<DrawActorCommands>();
    let queued_ranges = world
        .resource::<ViewSortedRenderPhases<Transparent3d>>()
        .get(&retained)
        .unwrap()
        .items
        .values()
        .filter(|item| item.draw_function == transparent_draw)
        .map(|item| {
            let PhaseItemExtraIndex::IndirectParametersIndex { range, .. } = &item.extra_index
            else {
                panic!("actor draw must retain its prepared span range");
            };
            assert_eq!(item.batch_range, 0..1);
            range.clone()
        })
        .collect::<Vec<_>>();
    let gpu = world.resource::<ActorGpu>();
    let frame = world.resource::<ActorRenderFrame>();
    assert_eq!(gpu.frame_generation, frame.rig.frame_generation);
    for (index, (prepared, source)) in gpu
        .instances
        .iter()
        .zip(frame.rig.instances.iter())
        .enumerate()
    {
        let mut entry = gpu.manifest[index].clone();
        assert_eq!(entry.previous_bone_base, prepared.previous_bone_base);
        assert_eq!(entry.current_bone_base, prepared.current_bone_base);
        entry.previous_bone_base = frame.rig.manifest[index].previous_bone_base;
        entry.current_bone_base = frame.rig.manifest[index].current_bone_base;
        assert_eq!(entry, frame.rig.manifest[index]);
        let mut prepared = *prepared;
        prepared.previous_bone_base = source.previous_bone_base;
        prepared.current_bone_base = source.current_bone_base;
        prepared.material &= !(crate::actor::material::LATE_DISSOLVE_COLOR
            | crate::actor::material::CLOSING_MASK
            | crate::actor::material::BEFORE_CLOSING_MASKS);
        assert_eq!(&prepared, source);
    }
    assert!(gpu.bind_group.is_some(), "bindings are ready for execution");
    let expected_ranges = (0..gpu.sorted.ranges.len())
        .map(|index| index as u32..index as u32 + 1)
        .collect::<Vec<_>>();
    let mut each_range_once = queued_ranges.clone();
    each_range_once.sort_by_key(|range| range.start);
    assert_eq!(each_range_once, expected_ranges);
    let has_opaque = world
        .resource::<ViewBinnedRenderPhases<Opaque3d>>()
        .get(&retained)
        .unwrap()
        .non_mesh_items
        .keys()
        .any(|(key, _)| key.draw_function == opaque_draw);
    let mut executed = gpu
        .spans
        .iter()
        .filter(|span| has_opaque && !super::super::phase::sorted(span.material, &span.raster))
        .collect::<Vec<_>>();
    for range in queued_ranges {
        for draw in &gpu.sorted.ranges[range.start as usize..range.end as usize] {
            executed.extend(
                gpu.sorted.indices[draw.clone()]
                    .iter()
                    .map(|&index| &gpu.spans[index]),
            );
        }
    }
    let mut indices = executed
        .iter()
        .flat_map(|span| span.first..span.first + span.count)
        .collect::<Vec<_>>();
    indices.sort_unstable();
    assert_eq!(
        indices,
        gpu.main_manifest
            .iter()
            .map(|entry| entry.instance_index)
            .collect::<Vec<_>>()
    );
    let generation = frame.rig.frame_generation;
    world
        .resource_mut::<ExecutedFrames>()
        .0
        .push((generation, indices));
}

fn render_app() -> App {
    let (mut app, _) = crate::queue_review_support::app();
    let mut render = SubApp::new();
    *render.world_mut() = std::mem::take(app.world_mut());
    render
        .add_schedule(Schedule::new(RenderStartup))
        .add_schedule(Render::base_schedule())
        .add_schedule(Schedule::new(ExtractSchedule))
        .init_resource::<DrawFunctions<Opaque3d>>()
        .init_resource::<ViewBinnedRenderPhases<Opaque3d>>()
        .init_resource::<ViewUniforms>()
        .init_resource::<FrameCount>()
        .init_resource::<render_scene::NametagSceneResource>()
        .init_resource::<ExecutedFrames>()
        .add_systems(Render, reset_phases.in_set(RenderSystems::PrepareViews))
        .add_systems(
            Render,
            prepare_view_uniforms.in_set(RenderSystems::PrepareResources),
        )
        .add_systems(Render, inspect_executed_frame.in_set(RenderSystems::Render));
    crate::lighting::init_inputs(render.world_mut());
    app.insert_resource(Assets::<Shader>::default());
    app.insert_sub_app(RenderApp, render);
    app.add_plugins(ActorRenderPlugin);
    app.finish();
    app.sub_app_mut(RenderApp)
        .world_mut()
        .run_schedule(RenderStartup);
    app
}

fn frame(blended: &[bool]) -> ActorRenderFrame {
    let mut frame = ActorRenderFrame::default();
    frame.rig.frame_generation = 1;
    frame.rig.geometry_revision = 1;
    frame.rig.maximum_vertex_count = 3;
    let material = |blend| crate::actor::test_material::TestMaterial {
        blend,
        ..Default::default()
    };
    frame.rig.rasters = Arc::from([false, true].map(|blend| material(blend).raster()));
    frame.rig.instances = blended
        .iter()
        .map(|&blend| render_model::ActorGpuInstance {
            material: material(blend).word(assets::EntityRenderMaterial::Default),
            raster: u32::from(blend),
            ..Default::default()
        })
        .collect::<Vec<_>>()
        .into();
    frame.instance_pages = vec![1; blended.len()].into();
    frame.rig.previous_bones = Arc::from([[
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ]]);
    frame.rig.current_bones = Arc::clone(&frame.rig.previous_bones);
    frame.rig.manifest = (0..blended.len())
        .map(|index| ActorDrawManifestEntry {
            identity: ActorRenderIdentity {
                session_id: 1,
                dimension: 0,
                runtime_id: index as u64 + 10,
                spawn_revision: std::num::NonZeroU64::MIN,
                ingress_sequence: 1,
                source_tick: None,
                movement_revision: 0,
                pose_generation: PoseGeneration::new(1),
                layer: 0,
            },
            rig: EntityRigId(0),
            completed_tick: 1,
            reset_generation: 1,
            route: ActorRigRoute::Compiled,
            instance_index: index as u32,
            previous_bone_base: 0,
            current_bone_base: 0,
            bone_count: 1,
        })
        .collect::<Vec<_>>()
        .into();
    frame.rig.geometry_vertices =
        render_model::ActorRigVertexSegments::from_vertices([ActorRigVertex::default(); 3]);
    frame.rig.geometry_spans = Arc::from([ActorRigGeometrySpan {
        first_vertex: 0,
        vertex_count: 3,
    }]);
    let mut artwork = render_model::ActorArtworkPages::default();
    artwork.identity = [1; 32];
    artwork.entity_identity = [2; 32];
    artwork.pages = Arc::from([render_model::ActorTexturePage {
        width: 16,
        height: 16,
        layers: 1,
        multitexture: false,
        rgba8: vec![255; 1024].into(),
    }]);
    frame.artwork = Arc::new(artwork);
    frame
}

/// Gives instance `index` the material word and raster state, reusing a matching raster entry.
fn assign(
    frame: &mut ActorRenderFrame,
    index: usize,
    material: u32,
    raster: render_api::render_state::RenderState,
) {
    let mut rasters = frame.rig.rasters.to_vec();
    let slot = rasters
        .iter()
        .position(|existing| *existing == raster)
        .unwrap_or_else(|| {
            rasters.push(raster);
            rasters.len() - 1
        });
    let instance = &mut Arc::make_mut(&mut frame.rig.instances)[index];
    instance.material = material;
    instance.raster = slot as u32;
    frame.rig.rasters = rasters.into();
}

/// A dissolve depth mask that ignores stored depth.
fn always_depth_mask() -> (u32, render_api::render_state::RenderState) {
    let always = crate::actor::test_material::TestMaterial {
        depth_always: true,
        ..Default::default()
    };
    (
        always.word(assets::EntityRenderMaterial::DissolveDepth),
        always.raster(),
    )
}

#[test]
fn actor_render_first_frame_queues_before_bind_groups_are_prepared() {
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    assert!(world.resource::<ActorGpu>().bind_group.is_none());
    world.insert_resource(frame(&[false, true]));
    world.run_schedule(Render);
    assert_eq!(world.resource::<ExecutedFrames>().0, [(1, vec![0, 1])]);
}

#[test]
fn distinct_equal_count_rigs_keep_layer_boundaries() {
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    let mut frame = frame(&[false; 4]);
    frame.rig.geometry_spans = (0..4)
        .map(|index| ActorRigGeometrySpan {
            first_vertex: index * 3,
            vertex_count: 3,
        })
        .collect::<Vec<_>>()
        .into();
    frame.rig.geometry_vertices =
        render_model::ActorRigVertexSegments::from_vertices([ActorRigVertex::default(); 12]);
    for (index, (instance, entry)) in Arc::make_mut(&mut frame.rig.instances)
        .iter_mut()
        .zip(Arc::make_mut(&mut frame.rig.manifest))
        .enumerate()
    {
        instance.geometry_id = 3 - index as u32;
        entry.rig = EntityRigId(instance.geometry_id);
        entry.identity.layer = (index / 2) as u8;
    }
    world.insert_resource(frame.clone());
    world.run_schedule(Render);
    assert_eq!(
        world.resource::<ExecutedFrames>().0,
        [(1, vec![0, 1, 2, 3])]
    );
    let gpu = world.resource::<ActorGpu>();
    assert_eq!(gpu.spans.len(), 2);
    assert_eq!((gpu.spans[0].first, gpu.spans[0].count), (0, 2));
    assert_eq!((gpu.spans[1].first, gpu.spans[1].count), (2, 2));
    assert_eq!(
        gpu.manifest
            .iter()
            .map(|entry| entry.identity)
            .collect::<Vec<_>>(),
        frame
            .rig
            .manifest
            .iter()
            .map(|entry| entry.identity)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        gpu.instances
            .iter()
            .map(|instance| instance.geometry_id)
            .collect::<Vec<_>>(),
        [3, 2, 1, 0]
    );
}

#[test]
fn actor_render_changed_spans_queue_and_present_the_current_frame() {
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    let mut frame = frame(&[false, false, true]);
    world.insert_resource(frame.clone());
    world.run_system_once(prepare_actor_resources).unwrap();
    world.run_system_once(prepare_view_uniforms).unwrap();
    world.run_system_once(prepare_actor_bind_group).unwrap();
    assert!(world.resource::<ActorGpu>().bind_group.is_some());
    assert_eq!(world.resource::<ActorGpu>().spans.len(), 2);

    frame.rig.frame_generation = 2;
    let blended_material = frame.rig.instances[2].material;
    Arc::make_mut(&mut frame.rig.instances)[0].material = blended_material;
    for entry in Arc::make_mut(&mut frame.rig.manifest) {
        entry.completed_tick = 2;
        entry.identity.pose_generation = PoseGeneration::new(2);
    }
    world.insert_resource(frame);
    world.run_schedule(Render);
    assert_eq!(world.resource::<ActorGpu>().spans.len(), 3);
    assert_eq!(world.resource::<ExecutedFrames>().0, [(2, vec![0, 1, 2])]);
}

#[test]
fn always_depth_dissolve_mask_queues_before_its_equal_depth_color() {
    use bevy::render::render_phase::SortedPhaseItem;
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    let unauthored = assets::entity::material::UNAUTHORED_RENDER_STATE;
    let mut frame = frame(&[false; 2]);
    let (mask, mask_raster) = always_depth_mask();
    assign(&mut frame, 0, mask, mask_raster);
    assign(
        &mut frame,
        1,
        assets::EntityRenderMaterial::DissolveColor as u32,
        unauthored,
    );
    let manifest = Arc::make_mut(&mut frame.rig.manifest);
    manifest[1].identity = ActorRenderIdentity {
        layer: u8::MAX,
        ..manifest[0].identity
    };
    world.insert_resource(frame);
    world.run_schedule(Render);
    let retained = world
        .query::<&ExtractedView>()
        .single(world)
        .unwrap()
        .retained_view_entity;
    let mut phases = world.resource_mut::<ViewSortedRenderPhases<Transparent3d>>();
    let items = &mut phases.get_mut(&retained).unwrap().items;
    assert_eq!(items.len(), 1, "mask and color must share one draw item");
    Transparent3d::sort(items);
    let ranges = items
        .values()
        .map(|item| {
            let PhaseItemExtraIndex::IndirectParametersIndex { range, .. } = &item.extra_index
            else {
                panic!("missing draw span");
            };
            range.clone()
        })
        .collect::<Vec<_>>();
    assert_eq!(ranges.len(), 1, "the pair remains one item while sorting");
    assert_eq!(ranges[0], 0..1);
    assert_eq!(world.resource::<ActorGpu>().sorted.indices, [0, 1]);
}

#[test]
fn an_ordinary_actors_dissolve_color_is_not_promoted_by_another_actors_mask() {
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    let unauthored = assets::entity::material::UNAUTHORED_RENDER_STATE;
    let mut frame = frame(&[false; 4]);
    let (mask, mask_raster) = always_depth_mask();
    assign(&mut frame, 0, mask, mask_raster);
    for (index, kind) in [
        (1, assets::EntityRenderMaterial::DissolveColor),
        (2, assets::EntityRenderMaterial::DissolveDepth),
        (3, assets::EntityRenderMaterial::DissolveColor),
    ] {
        assign(&mut frame, index, kind as u32, unauthored);
    }
    let rasters = Arc::clone(&frame.rig.rasters);
    let manifest = Arc::make_mut(&mut frame.rig.manifest);
    manifest[1].identity = ActorRenderIdentity {
        layer: u8::MAX,
        ..manifest[0].identity
    };
    manifest[3].identity = ActorRenderIdentity {
        layer: u8::MAX,
        ..manifest[2].identity
    };
    world.insert_resource(frame);
    world.run_schedule(Render);
    let gpu = world.resource::<ActorGpu>();
    assert!(super::super::phase::sorted(
        gpu.instances[0].material,
        &crate::actor::material::instance_raster(&rasters, &gpu.instances[0])
    ));
    assert!(super::super::phase::sorted(
        gpu.instances[1].material,
        &crate::actor::material::instance_raster(&rasters, &gpu.instances[1])
    ));
    assert!(!super::super::phase::sorted(
        gpu.instances[2].material,
        &crate::actor::material::instance_raster(&rasters, &gpu.instances[2])
    ));
    assert!(!super::super::phase::sorted(
        gpu.instances[3].material,
        &crate::actor::material::instance_raster(&rasters, &gpu.instances[3])
    ));
}

#[test]
fn a_depth_writing_blend_cannot_split_a_sorted_dissolve_pair() {
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    let mut frame = frame(&[false, true, false]);
    let (mask, mask_raster) = always_depth_mask();
    assign(&mut frame, 0, mask, mask_raster);
    assign(
        &mut frame,
        2,
        assets::EntityRenderMaterial::DissolveColor as u32,
        assets::entity::material::UNAUTHORED_RENDER_STATE,
    );
    let manifest = Arc::make_mut(&mut frame.rig.manifest);
    manifest[2].identity = ActorRenderIdentity {
        layer: u8::MAX,
        ..manifest[0].identity
    };
    world.insert_resource(frame);
    world.run_schedule(Render);
    let retained = world
        .query::<&ExtractedView>()
        .single(world)
        .unwrap()
        .retained_view_entity;
    let phases = world.resource::<ViewSortedRenderPhases<Transparent3d>>();
    assert_eq!(
        phases.get(&retained).unwrap().items.len(),
        2,
        "mask and color must be one draw item before the equal-distance blend"
    );
    use bevy::render::render_phase::SortedPhaseItem;
    let order = {
        let mut phases = world.resource_mut::<ViewSortedRenderPhases<Transparent3d>>();
        Transparent3d::sort(&mut phases.get_mut(&retained).unwrap().items);
        phases
            .get(&retained)
            .unwrap()
            .items
            .values()
            .map(|item| {
                let PhaseItemExtraIndex::IndirectParametersIndex { range, .. } = &item.extra_index
                else {
                    panic!("missing draw plan");
                };
                range.start as usize
            })
            .collect::<Vec<_>>()
    };
    let gpu = world.resource::<ActorGpu>();
    let spans = order
        .iter()
        .flat_map(|&index| {
            gpu.sorted.indices[gpu.sorted.ranges[index].clone()]
                .iter()
                .copied()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        spans,
        [0, 2, 1],
        "the color finishes before the intervening blend can write depth"
    );
}

/// Instances drawn by the opaque pass, then the ones its transparent pass draws in order.
fn drawn_order(world: &mut World) -> (Vec<u32>, Vec<u32>) {
    let retained = world
        .query::<&ExtractedView>()
        .single(world)
        .unwrap()
        .retained_view_entity;
    let gpu = world.resource::<ActorGpu>();
    let opaque = gpu
        .spans
        .iter()
        .filter(|span| !super::super::phase::sorted(span.material, &span.raster))
        .flat_map(|span| span.first..span.first + span.count)
        .collect();
    let sorted = world.resource::<ViewSortedRenderPhases<Transparent3d>>()[&retained]
        .items
        .values()
        .flat_map(|item| {
            let PhaseItemExtraIndex::IndirectParametersIndex { range, .. } = &item.extra_index
            else {
                panic!("missing draw span");
            };
            gpu.sorted.indices[gpu.sorted.ranges[range.start as usize].clone()]
                .iter()
                .map(|&index| gpu.spans[index].first)
        })
        .collect();
    (opaque, sorted)
}

/// Makes instance `index` a closing depth-only layer, as a boat's water hole is.
fn close(frame: &mut ActorRenderFrame, index: usize) {
    let mask = crate::actor::test_material::TestMaterial {
        disable_color_write: true,
        ..Default::default()
    };
    assign(
        frame,
        index,
        mask.word(assets::EntityRenderMaterial::Default),
        mask.raster(),
    );
    Arc::make_mut(&mut frame.rig.manifest)[index].identity.layer =
        render_model::ACTOR_LAYER_CLOSING_MASK;
}

/// Terrain, dropped items and block entities draw in the opaque pass, so the mask leaves it
/// whatever layer another actor's opaque draws use.
#[test]
fn a_closing_mask_draws_after_the_opaque_pass() {
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    let mut frame = frame(&[false; 3]);
    close(&mut frame, 1);
    Arc::make_mut(&mut frame.rig.manifest)[2].identity.layer =
        render_model::ACTOR_LAYER_CLOSING_MASK;
    world.insert_resource(frame);
    world.run_schedule(Render);
    assert_eq!(drawn_order(world), (vec![0, 2], vec![1]));
}

/// The mask draws before every transparent draw, so water meets its depth, and blended actors
/// that ride nothing masked still sort by distance against other transparency.
#[test]
fn a_closing_mask_draws_before_transparency_that_keeps_its_distance_order() {
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    let mut frame = frame(&[true, true, false]);
    close(&mut frame, 2);
    for (instance, z) in Arc::make_mut(&mut frame.rig.instances)
        .iter_mut()
        .zip([-2.0, -100.0, 0.0])
    {
        instance.world_from_actor[2][3] = z;
    }
    world.insert_resource(frame);
    world.run_schedule(Render);
    assert_eq!(drawn_order(world), (vec![], vec![2, 1, 0]));
}

/// Vanilla draws every actor before any water hole, so the blended layers of a boat's
/// passengers draw before the boat's mask, back to front, and the mask cannot cut them.
#[test]
fn a_riders_blended_layers_draw_before_the_closing_mask() {
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    let mut frame = frame(&[true, true, true, false]);
    close(&mut frame, 3);
    for (instance, z) in Arc::make_mut(&mut frame.rig.instances)
        .iter_mut()
        .zip([-2.0, -100.0, -50.0, 0.0])
    {
        instance.world_from_actor[2][3] = z;
    }
    frame.closing_mask_riders = Arc::from([10, 12]);
    world.insert_resource(frame);
    world.run_schedule(Render);
    assert_eq!(drawn_order(world), (vec![], vec![2, 0, 3, 1]));
}

/// Vanilla draws a boat's hull before its water hole, so a blended hull draws before its own
/// mask while other blended actors keep their distance order.
#[test]
fn a_masked_actors_blended_layers_draw_before_its_closing_mask() {
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    let mut frame = frame(&[true, true, false]);
    close(&mut frame, 2);
    Arc::make_mut(&mut frame.rig.manifest)[2]
        .identity
        .runtime_id = 10;
    for (instance, z) in Arc::make_mut(&mut frame.rig.instances)
        .iter_mut()
        .zip([-2.0, -100.0, 0.0])
    {
        instance.world_from_actor[2][3] = z;
    }
    world.insert_resource(frame);
    world.run_schedule(Render);
    assert_eq!(drawn_order(world), (vec![], vec![0, 2, 1]));
}

#[test]
fn projected_actor_uploads_only_stage_changed_bytes_and_recover_after_empty_frames() {
    use crate::upload_staging::BufferUploadStaging;
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    let staging = BufferUploadStaging::new(world.resource());
    world.insert_resource(staging);
    let prepare = |world: &mut World, frame: &ActorRenderFrame| {
        world.insert_resource(frame.clone());
        let before = world.resource::<BufferUploadStaging>().stats();
        world.run_system_once(prepare_actor_resources).unwrap();
        let after = world.resource::<BufferUploadStaging>().stats();
        assert_eq!(after.fallback_writes, before.fallback_writes);
        (
            after.staged_writes - before.staged_writes,
            after.staged_bytes - before.staged_bytes,
        )
    };
    let mut next = super::generic_frame();
    let instance_bytes = std::mem::size_of::<render_model::ActorGpuInstance>() as u64;
    let bone_bytes = render_model::ACTOR_BONE_MATRIX_BYTES as u64;
    let clock_bytes = size_of::<[f32; 2]>() as u64;
    let full = (4, instance_bytes + 2 * bone_bytes + clock_bytes);
    assert_eq!(prepare(world, &next), full);
    next.rig.frame_generation += 1;
    assert_eq!(prepare(world, &next), (0, 0));
    next.rig.frame_generation += 1;
    Arc::make_mut(&mut next.rig.current_bones)[0][0][0] = 1.;
    assert_eq!(prepare(world, &next), (1, bone_bytes));
    next.rig.frame_generation += 1;
    Arc::make_mut(&mut next.rig.instances)[0].partial_tick = -0.;
    assert_eq!(prepare(world, &next), (1, clock_bytes));
    let mut empty = next.clone();
    empty.rig.frame_generation += 1;
    empty.rig.instances = Arc::from([]);
    empty.rig.manifest = Arc::from([]);
    empty.instance_pages = Arc::from([]);
    assert_eq!(prepare(world, &empty), (0, 0));
    assert_eq!(world.resource::<ActorGpu>().instance_count, 0);
    next.rig.frame_generation = empty.rig.frame_generation + 1;
    assert_eq!(prepare(world, &next), full);
    assert_eq!(world.resource::<ActorGpu>().instance_count, 1);
}

#[test]
fn actor_instances_and_both_bone_endpoints_take_one_pool_lock() {
    use crate::upload_staging::BufferUploadStaging;
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    let staging = BufferUploadStaging::new(world.resource());
    world.insert_resource(staging);
    world.insert_resource(frame(&[false, false, true]));
    let before = world.resource::<BufferUploadStaging>().stats();
    world.run_system_once(prepare_actor_resources).unwrap();
    let after = world.resource::<BufferUploadStaging>().stats();
    assert_eq!(after.staged_writes - before.staged_writes, 4);
    assert_eq!(after.batches - before.batches, 1);
    assert_eq!(after.fallback_writes, 0);
}

#[test]
fn coverage_only_suffix_leaves_only_the_visible_main_pass_drawn() {
    use render_model::{
        ActorRigGeometry, ActorRigRenderInput, ActorRigSubmission, RenderBoneTransform,
    };
    let mut scene = render_scene::ActorRenderScene::default();
    let fixture = frame(&[false]);
    let rasters: Vec<_> = [16u16, 32]
        .into_iter()
        .map(|size| render_model::EquipmentRaster {
            width: size,
            height: size,
            rgba8: vec![255; usize::from(size) * usize::from(size) * 4].into(),
        })
        .collect();
    let (artwork, locations) =
        render_model::ActorArtworkPages::default().with_equipment_rasters(&rasters);
    scene.configure_artwork(artwork);
    for id in [100, 101] {
        scene
            .insert_geometry(
                ActorRigGeometry::new(
                    render_model::equipment_rig_id(id),
                    vec![
                        ActorRigVertex {
                            normal: [0., 1., 0.],
                            ..Default::default()
                        };
                        3
                    ],
                    vec![[0.; 3]],
                )
                .unwrap(),
            )
            .unwrap();
    }
    let pose: Arc<[_]> =
        Arc::from([
            RenderBoneTransform::from_model_space([0., 0., 0., 1.], [0., 0., 0., 1.]).unwrap(),
        ]);
    let mut assignments = std::collections::HashMap::new();
    let submissions: Vec<_> = [(1, 0, 100, 1), (2, 0, 101, 2), (2, 1, 100, 1)]
        .into_iter()
        .map(|(id, layer, rig, page)| {
            let identity = ActorRenderIdentity {
                runtime_id: id,
                layer,
                ..fixture.rig.manifest[0].identity
            };
            assignments.insert(identity, locations[page - 1].unwrap());
            ActorRigSubmission {
                input: ActorRigRenderInput {
                    identity,
                    rig: render_model::equipment_rig_id(rig),
                    previous_bones: Arc::clone(&pose),
                    current_bones: Arc::clone(&pose),
                    completed_tick: 1,
                    reset_generation: 1,
                },
                material: Default::default(),
                culling_bounds: Default::default(),
                world_from_actor: [
                    [1., 0., 0., id as f32],
                    [0., 1., 0., 0.],
                    [0., 0., 1., layer as f32],
                ],
                position_remainder: [0.0; 3],
                texture_layer: 0,
                route: ActorRigRoute::Compiled,
                tint: 0,
                overlay_rgba8: 0,
                uv_anim: [0., 0., 1., 1.],
                light: 0,
            }
        })
        .collect();
    let unpartitioned = scene
        .update_rigs_with_artwork(1., None, submissions, &[], &assignments)
        .clone();
    assert_eq!(unpartitioned.rig.manifest.len(), 3);
    assert_eq!(
        unpartitioned.rig.manifest[0].identity.runtime_id, 1,
        "the builder overrides submission order"
    );
    let source = scene.set_mask_only(vec![1]).clone();
    for (index, entry) in source.rig.manifest.iter().enumerate() {
        assert_eq!(entry.instance_index as usize, index);
        let original = unpartitioned
            .rig
            .manifest
            .iter()
            .position(|old| old.identity == entry.identity)
            .unwrap();
        assert_eq!(
            source.rig.instances[index],
            unpartitioned.rig.instances[original]
        );
        assert_eq!(
            source.instance_pages[index],
            unpartitioned.instance_pages[original]
        );
    }
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    world.insert_resource(source.clone());
    world.run_schedule(Render);
    assert_eq!(
        world.resource::<ExecutedFrames>().0,
        [(source.rig.frame_generation, vec![0, 1])]
    );
    let gpu = world.resource::<ActorGpu>();
    assert_eq!(gpu.main_manifest.as_ref(), &gpu.manifest[..2]);
    assert!(
        gpu.main_manifest
            .iter()
            .all(|entry| entry.identity.runtime_id == 2)
    );
    assert_eq!(gpu.manifest.len(), 3);
    assert!(!gpu.mask_spans.is_empty());
}

#[test]
fn one_pose_edit_stages_one_instance_and_preserves_sorted_routes() {
    use crate::upload_staging::BufferUploadStaging;
    let mut app = render_app();
    let world = app.sub_app_mut(RenderApp).world_mut();
    let staging = BufferUploadStaging::new(world.resource());
    world.insert_resource(staging);
    let mut next = frame(&[false, true, false]);
    world.insert_resource(next.clone());
    world.run_system_once(prepare_actor_resources).unwrap();
    let before = world.resource::<BufferUploadStaging>().stats();
    next.rig.frame_generation += 1;
    Arc::make_mut(&mut next.rig.instances)[1].partial_tick = 0.75;
    Arc::make_mut(&mut next.rig.manifest)[1]
        .identity
        .pose_generation = PoseGeneration::new(2);
    world.insert_resource(next.clone());
    world.run_system_once(prepare_actor_resources).unwrap();
    let after = world.resource::<BufferUploadStaging>().stats();
    assert_eq!(after.staged_writes - before.staged_writes, 1);
    assert_eq!(
        after.staged_bytes - before.staged_bytes,
        std::mem::size_of::<render_model::ActorGpuInstance>() as u64
    );
    let gpu = world.resource::<ActorGpu>();
    assert_eq!(gpu.sorted.indices, [1]);
    assert_eq!(gpu.instances[1].partial_tick, 0.75);
    assert_eq!(gpu.main_manifest[1].identity, next.rig.manifest[1].identity);
    next.rig.frame_generation += 1;
    next.main_pass_instance_count = Some(1);
    world.insert_resource(next);
    world.run_system_once(prepare_actor_resources).unwrap();
    let gpu = world.resource::<ActorGpu>();
    assert!(gpu.sorted.indices.is_empty());
    assert_eq!(gpu.main_manifest.len(), 1);
    assert_eq!(gpu.mask_spans.len(), 3);
}
