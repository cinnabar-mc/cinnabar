use super::*;
use bevy::ecs::system::RunSystemOnce;

#[test]
fn vertex_lists_track_counts_without_a_device() {
    let list = VertexList::new();
    assert_eq!(list.count, 0);
    assert!(list.buffer.is_none() && list.bind_group.is_none());
}

#[test]
fn cloth_and_dye_queue_together_before_translucent_terrain_on_the_first_frame() {
    use bevy::render::batching::gpu_preprocessing::GpuPreprocessingMode;

    let (mut app, view) = crate::queue_review_support::app();
    app.init_resource::<BlockEntityPipeline>()
        .init_resource::<render_scene::BlockEntityFrameResource>()
        .init_resource::<DrawFunctions<Opaque3d>>()
        .init_resource::<ViewBinnedRenderPhases<Opaque3d>>()
        .add_render_command::<Opaque3d, DrawSolidCommands>()
        .add_render_command::<Opaque3d, DrawDecalCommands>()
        .add_render_command::<Opaque3d, DrawPortalCommands>();
    app.world_mut()
        .resource_mut::<ViewBinnedRenderPhases<Opaque3d>>()
        .prepare_for_new_frame(view, GpuPreprocessingMode::None);
    {
        let mut frame = app
            .world_mut()
            .resource_mut::<render_scene::BlockEntityFrameResource>();
        frame.solid = Arc::from([BlockEntityVertex::default(); 6]);
        frame.decal = Arc::from([BlockEntityVertex::default(); 12]);
    }
    app.world_mut().run_system_once(queue_solid).unwrap();
    let decal_pipeline = {
        let functions = app.world().resource::<DrawFunctions<Opaque3d>>().read();
        let phases = app.world().resource::<ViewBinnedRenderPhases<Opaque3d>>();
        let draws: Vec<_> = phases[&view]
            .non_mesh_items
            .keys()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(draws.len(), 2);
        assert_eq!(draws[0].draw_function, functions.id::<DrawSolidCommands>());
        assert_eq!(draws[1].draw_function, functions.id::<DrawDecalCommands>());
        draws[1].pipeline
    };
    let mut cache = app.world_mut().resource_mut::<PipelineCache>();
    let descriptor = crate::queue_review_support::queued_descriptor(&mut cache, decal_pipeline);
    let depth = descriptor.depth_stencil.as_ref().unwrap();
    assert_eq!(depth.depth_compare, Some(CompareFunction::GreaterEqual));
    assert_eq!(depth.depth_write_enabled, Some(false));
    let target = descriptor.fragment.as_ref().unwrap().targets[0]
        .as_ref()
        .unwrap();
    assert_eq!(target.blend, Some(BlendState::ALPHA_BLENDING));
}

#[test]
fn cracks_start_on_the_same_frame_when_a_selection_highlight_already_exists() {
    let (mut app, view) = crate::queue_review_support::app();
    app.init_resource::<BlockEntityPipeline>()
        .init_resource::<render_scene::BlockEntityFrameResource>()
        .init_resource::<render_scene::BlockSelectionFrameResource>()
        .add_render_command::<Transparent3d, DrawCrackCommands>()
        .add_render_command::<Transparent3d, DrawHighlightCommands>();
    app.world_mut().run_system_once(init_gpu).unwrap();
    {
        let mut selection = app
            .world_mut()
            .resource_mut::<render_scene::BlockSelectionFrameResource>();
        selection.highlight = Arc::from([BlockEntityVertex::default(); 6]);
        selection.revision += 1;
    }
    app.world_mut().run_system_once(prepare_resources).unwrap();
    let device = app.world().resource::<RenderDevice>();
    let layout = device.create_bind_group_layout("crack queue fixture", &[]);
    let group = device.create_bind_group("crack queue fixture", &layout, &[]);
    app.world_mut()
        .resource_mut::<BlockEntityGpu>()
        .crack
        .bind_group = Some(group);
    {
        let mut frame = app
            .world_mut()
            .resource_mut::<render_scene::BlockEntityFrameResource>();
        frame.crack = Arc::from([BlockEntityVertex::default(); 6]);
        frame.revision += 1;
    }
    app.world_mut().run_system_once(queue_crack).unwrap();
    app.world_mut().run_system_once(prepare_resources).unwrap();
    let functions = app
        .world()
        .resource::<DrawFunctions<Transparent3d>>()
        .read();
    let items = crate::queue_review_support::items(&app, view);
    for draw in [
        functions.id::<DrawCrackCommands>(),
        functions.id::<DrawHighlightCommands>(),
    ] {
        assert!(items.iter().any(|item| item.draw_function == draw));
    }
    let gpu = app.world().resource::<BlockEntityGpu>();
    assert_eq!(
        crack_vertices(gpu.crack.count, gpu.frame_crack_count, false),
        0..6
    );
    assert_eq!(
        crack_vertices(gpu.crack.count, gpu.frame_crack_count, true),
        6..12
    );
}

/// Queues the production crack and cutout particle draws beside translucent terrain.
fn overlapping_draws() -> (
    Vec<Transparent3d>,
    RenderPipelineDescriptor,
    DrawFunctionId,
    DrawFunctionId,
) {
    let (mut app, view) = crate::queue_review_support::app();
    app.init_resource::<BlockEntityPipeline>()
        .add_render_command::<Transparent3d, DrawCrackCommands>()
        .add_render_command::<Transparent3d, DrawHighlightCommands>()
        .add_render_command::<Transparent3d, DrawOverlayCommands>();
    app.world_mut().run_system_once(init_gpu).unwrap();
    let device = app.world().resource::<RenderDevice>();
    let layout = device.create_bind_group_layout("queue fixture", &[]);
    let group = device.create_bind_group("queue fixture", &layout, &[]);
    {
        let mut gpu = app.world_mut().resource_mut::<BlockEntityGpu>();
        gpu.crack.count = 6;
        gpu.frame_crack_count = 6;
        gpu.crack.bind_group = Some(group);
    }
    app.world_mut().run_system_once(queue_crack).unwrap();
    let (particle_draw, particle_pipeline) = crate::particle_render::tests::queue_opaque(&mut app);
    let terrain_draw = app
        .world()
        .resource::<DrawFunctions<Transparent3d>>()
        .read()
        .id::<DrawOverlayCommands>();
    let mut phase = std::mem::take(
        app.world_mut()
            .resource_mut::<ViewSortedRenderPhases<Transparent3d>>()
            .get_mut(&view)
            .unwrap(),
    );
    let crack = phase.items.first().unwrap().1;
    let extra = Transparent3d {
        sorting_info: bevy::core_pipeline::core_3d::TransparentSortingInfo3d::AlwaysOnTop,
        entity: crack.entity,
        pipeline: crack.pipeline,
        draw_function: terrain_draw,
        distance: -2.0,
        batch_range: 0..1,
        extra_index: PhaseItemExtraIndex::None,
        indexed: false,
    };
    crate::transparent_phase::add(&mut phase, extra);
    phase.sort();
    let items = phase.items.into_values().collect();
    (items, particle_pipeline, particle_draw, terrain_draw)
}

#[test]
fn mining_particles_occlude_cracks_and_cracks_remain_on_translucent_targets() {
    let (items, pipeline, particle_draw, terrain_draw) = overlapping_draws();
    let depth = pipeline.depth_stencil.unwrap();
    assert_eq!(depth.depth_compare, Some(CompareFunction::GreaterEqual));
    assert!(
        pipeline.fragment.unwrap().targets[0]
            .as_ref()
            .unwrap()
            .blend
            .is_none()
    );
    let particle = [0.7, 0.4, 0.2];
    for particle_depth in [0.3, 0.7] {
        let mut pixel = [0.6, 0.6, 0.6];
        let mut z = 0.0;
        for item in &items {
            let fragment_z = if item.draw_function == particle_draw {
                particle_depth
            } else if item.draw_function == terrain_draw {
                0.4
            } else {
                0.41
            };
            if fragment_z < z {
                continue;
            }
            if item.draw_function == particle_draw {
                pixel = particle;
                if depth.depth_write_enabled == Some(true) {
                    z = fragment_z;
                }
            } else if item.draw_function == terrain_draw {
                pixel = pixel.map(|channel| 0.5 * 0.6 + 0.5 * channel);
            } else {
                pixel = [0.0; 3];
            }
        }
        assert_eq!(
            pixel,
            if particle_depth > 0.4 {
                particle
            } else {
                [0.0; 3]
            }
        );
    }
}

#[test]
fn damage_and_selection_keep_independent_ranges_in_the_shared_buffer() {
    assert_eq!(crack_vertices(18, 12, false), 0..12);
    assert_eq!(crack_vertices(18, 12, true), 12..18);
    assert!(crack_vertices(12, 12, true).is_empty());
    assert!(crack_vertices(6, 0, false).is_empty());
}

/// The block-entity atlas allows the pack's raw view only while a pack draws.
#[test]
fn the_block_entity_atlas_allows_raw_views_only_while_a_pack_draws() {
    use crate::actor::gpu::{ArtworkRawViews, permits_raw_view};
    let (mut app, _) = crate::queue_review_support::app();
    app.init_resource::<BlockEntityPipeline>()
        .init_resource::<render_scene::BlockEntityFrameResource>()
        .init_resource::<render_scene::BlockSelectionFrameResource>();
    app.world_mut().run_system_once(init_gpu).unwrap();
    app.world_mut().run_system_once(prepare_resources).unwrap();
    assert!(
        app.world()
            .resource::<BlockEntityGpu>()
            .atlas_texture()
            .is_none()
    );
    for pack in [true, false] {
        app.insert_resource(ArtworkRawViews(pack));
        app.world_mut().run_system_once(prepare_resources).unwrap();
        let gpu = app.world().resource::<BlockEntityGpu>();
        let device = app.world().resource::<RenderDevice>().wgpu_device();
        assert_eq!(
            permits_raw_view(device, gpu.texture.as_ref().unwrap()),
            pack
        );
        assert_eq!(gpu.atlas_texture().is_some(), pack);
    }
}
