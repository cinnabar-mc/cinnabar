use super::*;
use render_model::{UiRenderBatch, UiScissor, UiTextureCatalog, UiTexturePage};

/// A world that prepares UI layers for views without recording any draw.
fn layer_world() -> World {
    use bevy::render::{camera::CameraMainPassTextureFormats, texture::TextureCache};
    let mut world = super::super::ordered_command_tests::binding_world();
    world.init_resource::<UiLayerStore>();
    world.init_resource::<TextureCache>();
    world.init_resource::<ClearColor>();
    world.init_resource::<CameraMainPassTextureFormats>();
    world
}

/// The normalized target of a camera on `window`.
fn window_target(window: Entity) -> bevy::camera::NormalizedRenderTarget {
    bevy::camera::RenderTarget::Window(bevy::window::WindowRef::Entity(window))
        .normalize(None)
        .unwrap()
}

/// An extracted 800x600 camera drawing to `target`.
fn camera_view(target: bevy::camera::NormalizedRenderTarget) -> impl bevy::prelude::Bundle {
    use bevy::{
        camera::CameraMainTextureUsages,
        math::UVec4,
        prelude::{GlobalTransform, Mat4},
        render::view::RetainedViewEntity,
    };
    let size = UVec2::new(800, 600);
    let mut camera = crate::render_test_support::camera(false);
    camera.target = Some(target);
    camera.physical_target_size = Some(size);
    camera.physical_viewport_size = Some(size);
    (
        camera,
        ExtractedView {
            retained_view_entity: RetainedViewEntity::new(Entity::PLACEHOLDER.into(), None, 0),
            clip_from_view: Mat4::IDENTITY,
            world_from_view: GlobalTransform::default(),
            clip_from_world: None,
            target_format: render_scene::SCENE_COLOR_FORMAT,
            viewport: UVec4::new(0, 0, size.x, size.y),
            color_grading: default(),
            invert_culling: false,
        },
        CameraMainTextureUsages::default(),
        Msaa::Off,
    )
}

#[test]
fn reduced_layers_defer_full_output_to_the_upscaler_and_follow_resize() {
    use bevy::{
        ecs::system::RunSystemOnce,
        render::{
            texture::OutputColorAttachment,
            view::{ViewTargetAttachments, prepare_view_targets},
        },
    };
    let mut world = layer_world();
    let device = world.resource::<RenderDevice>().clone();
    let output = retained_layer(
        &device,
        Extent3d {
            width: 800,
            height: 600,
            depth_or_array_layers: 1,
        },
    )
    .unwrap();
    let target = window_target(Entity::PLACEHOLDER);
    let mut attachments = ViewTargetAttachments::default();
    attachments.insert(
        target.clone(),
        OutputColorAttachment::new(output.view.clone(), output.texture.format()),
    );
    world.insert_resource(attachments);
    let entity = world.spawn(camera_view(target)).id();
    for size in [[800, 600], [400, 300], [536, 402], [800, 600]] {
        let mut camera = world.get_mut::<ExtractedCamera>(entity).unwrap();
        camera.physical_target_size = Some(UVec2::from_array(size));
        camera.physical_viewport_size = Some(UVec2::from_array(size));
        world.run_system_once(prepare_view_targets).unwrap();
        world.run_system_once(prepare_ui_layers).unwrap();
        let layer = world.get::<UiLayerTexture>(entity).unwrap();
        assert_eq!([layer.texture.width(), layer.texture.height()], size);
        assert_eq!(
            layer.direct_output,
            size == [800, 600],
            "integer-load composite needs matching output pixels"
        );
    }
    // The direct composite cannot apply the display's HDR transfer function.
    world
        .entity_mut(entity)
        .insert(bevy::render::view::ViewDisplayTarget(
            bevy::window::DisplayTarget::default().resolve(bevy::window::SurfaceColorSpace::Pq),
        ));
    world.run_system_once(prepare_ui_layers).unwrap();
    assert!(!world.get::<UiLayerTexture>(entity).unwrap().direct_output);
}

/// Without a texture to compare while preparing, only a window's sole camera composites straight
/// to its output; a second one would lose the first one's pixels.
#[test]
fn a_deferred_swap_chain_keeps_direct_output_for_its_only_camera() {
    use crate::swap_chain::tests::surface;
    use bevy::ecs::system::RunSystemOnce;
    let mut world = layer_world();
    let window = world.spawn_empty().id();
    surface::open_window(&mut world, window, [800, 600], || {});
    world.init_resource::<bevy::render::view::window::DeferSwapChainAcquisition>();
    let entity = world.spawn(camera_view(window_target(window))).id();
    for direct in [true, false] {
        if !direct {
            world.spawn(camera_view(window_target(window)));
        }
        surface::prepare_views(&mut world);
        world.run_system_once(prepare_ui_layers).unwrap();
        let target = world.get::<ViewTarget>(entity).unwrap();
        assert!(target.out_texture().is_none(), "nothing is acquired yet");
        let layer = world.get::<UiLayerTexture>(entity).unwrap();
        assert_eq!(layer.direct_output, direct);
    }
}

#[test]
fn retained_masks_upload_only_when_coverage_or_projection_changes() {
    use super::super::profile::UiProfile;
    use crate::swap_chain::tests::surface;
    use bevy::ecs::system::RunSystemOnce;
    let mut world = layer_world();
    let window = world.spawn_empty().id();
    surface::open_window(&mut world, window, [800, 600], || {});
    world.init_resource::<bevy::render::view::window::DeferSwapChainAcquisition>();
    let entity = world.spawn(camera_view(window_target(window))).id();
    surface::prepare_views(&mut world);
    let mut publication = input();
    Arc::make_mut(&mut publication).viewport_size = [800, 600];
    {
        let mut gpu = world.resource_mut::<UiGpu>();
        gpu.batches = publication.batches.clone();
        gpu.accepted_revision = Some(publication.revision);
        gpu.last_admitted_publication = Arc::downgrade(&publication);
    }
    world.init_resource::<UiProfile>();
    for (custom, uploads) in [(false, 1), (false, 1), (true, 2), (false, 3)] {
        world.get_mut::<ExtractedCamera>(entity).unwrap().viewport =
            custom.then(bevy::camera::Viewport::default);
        world.run_system_once(prepare_ui_layers).unwrap();
        assert_eq!(world.get::<UiLayerTexture>(entity).unwrap().tiled, !custom);
        assert_eq!(
            world.resource::<UiProfile>().submitted_uploads()[0][2],
            uploads
        );
    }
}

#[test]
fn composite_bindings_reuse_both_scene_orientations_and_expire_replaced_sources() {
    let world = super::super::ordered_command_tests::binding_world();
    let device = world.resource::<RenderDevice>();
    let cache = world.resource::<PipelineCache>();
    let pipeline = UiCompositePipeline::from_world(&mut World::new());
    let layout = cache.get_bind_group_layout(&pipeline.layout);
    let size = Extent3d {
        width: 2,
        height: 2,
        depth_or_array_layers: 1,
    };
    let layer = retained_layer(device, size).unwrap();
    let scenes = [
        retained_layer(device, size).unwrap(),
        retained_layer(device, size).unwrap(),
    ];
    let frame = frame_layer(&layer, false);
    let live_scenes = scenes.each_ref().map(|scene| scene.view.id());
    let first = frame.bindings.lock().unwrap().get(
        device,
        &layout,
        [&frame.view, &scenes[0].view],
        live_scenes,
    );
    let second = frame.bindings.lock().unwrap().get(
        device,
        &layout,
        [&frame.view, &scenes[1].view],
        live_scenes,
    );
    let allocated = test_alloc::thread_allocations();
    for index in 0..8 {
        let next = frame_layer(&layer, false);
        let group = next.bindings.lock().unwrap().get(
            device,
            &layout,
            [&next.view, &scenes[index % 2].view],
            live_scenes,
        );
        assert_eq!(
            group,
            if index % 2 == 0 {
                first.clone()
            } else {
                second.clone()
            }
        );
    }
    assert_eq!(test_alloc::thread_allocations(), allocated);
    let replacement = retained_layer(device, size).unwrap();
    let changed = frame.bindings.lock().unwrap().get(
        device,
        &layout,
        [&frame.view, &replacement.view],
        [replacement.view.id(), scenes[1].view.id()],
    );
    assert_ne!(changed, first);
    assert_ne!(changed, second);
    assert_eq!(frame.bindings.lock().unwrap().entries.len(), 2);
    let next_pair = [
        retained_layer(device, size).unwrap(),
        retained_layer(device, size).unwrap(),
    ];
    frame.bindings.lock().unwrap().get(
        device,
        &layout,
        [&frame.view, &next_pair[0].view],
        next_pair.each_ref().map(|scene| scene.view.id()),
    );
    let bindings = frame.bindings.lock().unwrap();
    assert_eq!(
        bindings.entries.len(),
        1,
        "retired targets must leave even if only one orientation is used"
    );
    assert_eq!(bindings.entries[0].0[1], next_pair[0].view.id());
    drop(bindings);
    let new_raster = frame_layer(&replacement, false);
    assert!(new_raster.bindings.lock().unwrap().entries.is_empty());
}

/// Supplies one valid triangle with an immutable texture catalog.
fn input() -> Arc<UiRenderInput> {
    Arc::new(UiRenderInput {
        models: Default::default(),
        revision: 1,
        viewport_size: [40; 2],
        safe_area: [0; 4],
        vertices: [[10.0, 10.0], [20.0, 10.0], [10.0, 20.0]]
            .map(|position| UiRenderVertex {
                position,
                clip_z: 0.0,
                clip_w: 1.0,
                uv: [0.0; 2],
                color: [255; 4],
                style_flags: 0,
                alpha_cutoff: -1.0,
                model_light: 1.0,
                overlay_color: [0.0; 4],
            })
            .into(),
        indices: Arc::from([0, 1, 2]),
        batches: Arc::from([UiRenderBatch::new(
            0,
            UiScissor::new(0, 0, 40, 40),
            0,
            3,
            render_model::UI_BLEND_ALPHA,
        )]),
        textures: Arc::new(
            UiTextureCatalog::new(
                vec![UiTexturePage::owned([1, 1], Arc::from([255; 4])).unwrap()],
                1,
            )
            .unwrap(),
        ),
    })
}

/// Builds a completed full-target cache entry from its matching publication.
fn held(input: Arc<UiRenderInput>) -> HeldLayer {
    HeldLayer {
        content: UiLayerContent {
            revision: input.revision,
            texture_generation: 0,
            segment: 0..input.batches.len(),
            inverted: None,
            skip: None,
            viewport: None,
            model_depth: false,
        },
        encoded: true,
        nonempty: true,
        publication: Some(input),
    }
}

#[test]
fn unchanged_publication_pixels_reuse_across_revisions_but_motion_has_damage() {
    let input = input();
    let held = held(Arc::clone(&input));
    let mut current = (*input).clone();
    current.revision = 2;
    let content = UiLayerContent {
        revision: 2,
        ..held.content.clone()
    };
    assert_eq!(
        held.damage(&content, &current, [40; 2]),
        super::super::damage::UiDamage::Unchanged
    );
    Arc::make_mut(&mut current.vertices)[0].position[0] = 8.0;
    assert_eq!(
        held.damage(&content, &current, [40; 2]),
        super::super::damage::UiDamage::Rect(UiScissor::new(7, 9, 14, 12))
    );
}

#[test]
fn unrelated_vertex_patch_replays_the_whole_filtered_layer() {
    use super::super::{
        damage::{UiDamage, VertexUses},
        layer::damage_for_passes,
    };
    let mut old = input();
    let layer = Arc::make_mut(&mut old);
    let plain = layer.batches[0];
    let group = UiRenderBatch {
        first_index: 3,
        filter_group: Some(1),
        ..plain
    };
    let composite = UiRenderBatch {
        first_index: 6,
        blend_mode: render_model::UI_BLEND_FILTER,
        ..plain
    };
    layer.batches = Arc::from([plain, group, composite]);
    layer.indices = Arc::from([0, 1, 2, 3, 4, 5, 3, 4, 5]);
    let mut vertices = layer.vertices.repeat(2);
    for vertex in &mut vertices[3..] {
        vertex.position = vertex.position.map(|axis| axis + 15.0);
    }
    layer.vertices = vertices.into();
    let mut next = Arc::clone(&old);
    let changed = Arc::make_mut(&mut next);
    changed.revision += 1;
    Arc::make_mut(&mut changed.vertices)[0].position[0] = 8.0;
    let patch = VertexUses::default().patch(&old, &next, std::slice::from_ref(&(0..1)));
    let held = held(old);
    let content = UiLayerContent {
        revision: next.revision,
        ..held.content.clone()
    };
    let rect = held.damage_with_patch(Some(&patch), &content, &next, next.viewport_size);
    assert!(matches!(rect, UiDamage::Rect(_)));
    let replay = |batches: &[UiRenderBatch]| damage_for_passes(rect, batches, true, |_| true);
    assert_eq!(replay(&next.batches), UiDamage::Full);
    assert_eq!(replay(&[plain, group]), UiDamage::Full);
    assert_eq!(replay(&[plain, composite]), UiDamage::Full);
    assert_eq!(replay(&[plain]), rect);
}

/// A layer whose next segment holds another batch replays only what that batch covers.
#[test]
fn an_added_batch_damages_its_own_bounds() {
    let input = input();
    let held = held(Arc::clone(&input));
    let mut current = (*input).clone();
    current.revision = 2;
    let added = input.vertices.iter().map(|vertex| UiRenderVertex {
        position: vertex.position.map(|position| position + 15.0),
        ..*vertex
    });
    current.vertices = input.vertices.iter().copied().chain(added).collect();
    current.indices = Arc::from([0, 1, 2, 3, 4, 5]);
    current.batches = Arc::from([
        input.batches[0],
        UiRenderBatch {
            first_index: 3,
            ..input.batches[0]
        },
    ]);
    let content = UiLayerContent {
        revision: 2,
        segment: 0..2,
        ..held.content.clone()
    };
    assert_eq!(
        held.damage(&content, &current, [40; 2]),
        super::super::damage::UiDamage::Rect(UiScissor::new(24, 24, 12, 12))
    );
}

#[test]
fn partial_replay_requires_matching_complete_full_target_content() {
    for change in 0..10 {
        let input = input();
        let mut held = held(Arc::clone(&input));
        let mut current = (*input).clone();
        current.revision = 2;
        let mut content = UiLayerContent {
            revision: 2,
            ..held.content.clone()
        };
        let mut extent = [40; 2];
        match change {
            0 => held.encoded = false,
            1 => held.publication = None,
            2 => held.content.skip = Some(0..3),
            3 => content.skip = Some(0..3),
            4 => held.content.viewport = Some((UVec2::ZERO, UVec2::splat(40))),
            5 => content.viewport = Some((UVec2::ZERO, UVec2::splat(40))),
            6 => content.model_depth = true,
            7 => held.content.revision = 9,
            8 => content.revision = 9,
            9 => extent[0] = 41,
            _ => unreachable!(),
        }
        assert_eq!(
            held.damage(&content, &current, extent),
            super::super::damage::UiDamage::Full,
            "change {change}"
        );
    }
}

#[test]
fn unscissored_composites_skip_the_destination_load() {
    let clear = LoadOp::Clear(wgpu::Color::BLACK);
    for outside in [clear, LoadOp::Load] {
        assert_eq!(
            matches!(composite_load(outside, None), LoadOp::DontCare(_)),
            !crate::strict_webgpu::enabled()
        );
        let scissor = UiScissor::new(4, 8, 16, 32);
        assert_eq!(composite_load(outside, Some(scissor)), outside);
    }
}

#[test]
fn composite_replaces_every_destination_pixel_without_blending() {
    let layout = BindGroupLayoutDescriptor::new("UI composite layout", &[]);
    let descriptor = composite_pipeline_descriptor(layout);
    assert!(descriptor.vertex.buffers.is_empty());
    assert_eq!(descriptor.multisample.count, 1);
    assert!(descriptor.depth_stencil.is_none());
    let fragment = descriptor.fragment.unwrap();
    assert_eq!(fragment.targets.len(), 1);
    let target = fragment.targets[0].clone().unwrap();
    assert!(target.blend.is_none());
    assert_eq!(target.write_mask, ColorWrites::ALL);
}

#[test]
fn damage_clear_is_single_sample_unblended_and_depth_free() {
    let descriptor = clear_pipeline_descriptor();
    assert!(descriptor.layout.is_empty());
    assert!(descriptor.vertex.buffers.is_empty());
    assert_eq!(descriptor.multisample.count, 1);
    assert!(descriptor.depth_stencil.is_none());
    let target = descriptor.fragment.unwrap().targets[0].clone().unwrap();
    assert_eq!(target.format, UI_LAYER_FORMAT);
    assert!(target.blend.is_none());
    assert_eq!(target.write_mask, ColorWrites::ALL);
}

#[test]
fn damage_clear_warmup_and_drawing_reuse_one_pipeline() {
    use crate::pipeline_warmup::{PrewarmPipelines, WarmView};

    let world = super::super::ordered_command_tests::binding_world();
    let cache = world.resource::<PipelineCache>();
    for draw_first in [false, true] {
        let mut pipeline = UiCompositePipeline::from_world(&mut World::new());
        let key = UiCompositeKey {
            format: render_scene::SCENE_COLOR_FORMAT,
            tiled: false,
        };
        if draw_first {
            pipeline.specialize(cache, key).unwrap();
        }
        let mut expected = pipeline.clear;
        for (msaa, format) in [
            (Msaa::Off, render_scene::SCENE_COLOR_FORMAT),
            (Msaa::Sample4, render_scene::SCENE_HDR_FORMAT),
        ] {
            let mut ids = Vec::new();
            pipeline
                .prewarm(
                    cache,
                    WarmView {
                        msaa,
                        format,
                        shader_pack: false,
                        output: None,
                    },
                    &mut ids,
                )
                .unwrap();
            let clear = pipeline.clear.expect("warmup queues the damage clear");
            assert!(ids.contains(&clear), "clear must hold the warmup gate");
            assert_eq!(*expected.get_or_insert(clear), clear);
            pipeline.specialize(cache, key).unwrap();
            assert_eq!(pipeline.clear, Some(clear));
        }
    }
}

/// Segment content is independent of the changing world and of other alpha ranges.
#[test]
fn independent_segment_rasters_reuse_and_invalidate_separately() {
    let world = super::super::ordered_command_tests::binding_world();
    let device = world.resource::<RenderDevice>();
    let size = Extent3d {
        width: 40,
        height: 40,
        depth_or_array_layers: 1,
    };
    let layers = [
        retained_layer(device, size).unwrap(),
        retained_layer(device, size).unwrap(),
    ];
    let mut frame = frame_layer(&layers[1], false);
    frame.segments.push(frame_layer(&layers[0], false));
    let content = UiLayerContent {
        revision: 1,
        texture_generation: 0,
        skip: None,
        viewport: None,
        model_depth: false,
        segment: 0..1,
        inverted: Some(1),
    };
    let second = UiLayerContent {
        segment: 2..3,
        inverted: None,
        ..content.clone()
    };
    frame
        .segment(0, 2)
        .unwrap()
        .hold(Some((content.clone(), true)));
    frame
        .segment(1, 2)
        .unwrap()
        .hold(Some((second.clone(), true)));
    assert_ne!(
        frame.segment(0, 2).unwrap().texture.id(),
        frame.texture.id()
    );
    for _ in 0..3 {
        // Live world textures are deliberately not part of retained alpha content.
        assert_eq!(frame.segment(0, 2).unwrap().holds(&content), Some(true));
        assert_eq!(frame.segment(1, 2).unwrap().holds(&second), Some(true));
    }
    frame.segment(0, 2).unwrap().hold(None);
    assert_eq!(frame.segment(0, 2).unwrap().holds(&content), None);
    assert_eq!(frame.segment(1, 2).unwrap().holds(&second), Some(true));
    assert!(
        frame.segment(0, 3).is_none(),
        "insufficient rasters must use full replay"
    );
}

/// Extra layers are bounded and removed segments release their old raster storage.
#[test]
fn segment_storage_reuses_then_releases_topology_extent_and_device_lifetimes() {
    let world = super::super::ordered_command_tests::binding_world();
    let device = world.resource::<RenderDevice>();
    let size = Extent3d {
        width: 40,
        height: 40,
        depth_or_array_layers: 1,
    };
    let mut layers = Vec::new();
    synchronize_layers(&mut layers, device, size, 3);
    let identities: Vec<_> = layers.iter().map(|layer| layer.texture.id()).collect();
    synchronize_layers(&mut layers, device, size, 3);
    assert_eq!(
        layers
            .iter()
            .map(|layer| layer.texture.id())
            .collect::<Vec<_>>(),
        identities
    );
    synchronize_layers(&mut layers, device, size, 1);
    assert_eq!(layers.len(), 1);
    synchronize_layers(&mut layers, device, Extent3d { width: 80, ..size }, 2);
    assert!(
        layers
            .iter()
            .all(|layer| !identities.contains(&layer.texture.id()))
    );
    assert_eq!(retained_segment_count(9, size), 1);
    assert_eq!(
        retained_segment_count(
            8,
            Extent3d {
                width: 4096,
                height: 4096,
                ..size
            }
        ),
        1
    );
    assert_eq!(retained_segment_count(3, size), 3);
}

/// Publication topology is part of the raster identity even if geometry is unchanged.
#[test]
fn segment_boundary_changes_never_reuse_a_different_alpha_range() {
    let input = input();
    let held = held(Arc::clone(&input));
    for (segment, inverted) in [(0..0, None), (0..1, Some(1))] {
        let content = UiLayerContent {
            segment,
            inverted,
            ..held.content.clone()
        };
        assert_eq!(
            held.damage(&content, &input, [40; 2]),
            super::super::damage::UiDamage::Full
        );
    }
}

/// Device replacement and view removal release accepted publications as well as color surfaces.
#[test]
fn retained_segments_leave_no_orphan_publication_after_view_or_device_removal() {
    let world = super::super::ordered_command_tests::binding_world();
    let device = world.resource::<RenderDevice>();
    let size = Extent3d {
        width: 40,
        height: 40,
        depth_or_array_layers: 1,
    };
    let owner = Entity::from_bits(7);
    let mut store = UiLayerStore::default();
    store.synchronize_device(device);
    for remove_device in [false, true] {
        let publication = input();
        let weak = Arc::downgrade(&publication);
        let layers = vec![
            retained_layer(device, size).unwrap(),
            retained_layer(device, size).unwrap(),
        ];
        let content = UiLayerContent {
            revision: 1,
            texture_generation: 0,
            skip: None,
            viewport: None,
            model_depth: false,
            segment: 0..1,
            inverted: None,
        };
        frame_layer(&layers[0], false)
            .hold_publication(Some((content, true, true)), Some(publication));
        store.views.insert(owner, layers);
        assert!(weak.upgrade().is_some());
        if remove_device {
            // Model a new device observation; synchronization must discard every old view.
            store.device = None;
            store.synchronize_device(device);
        } else {
            store.retain_live_views(|_| false);
        }
        assert!(store.views.is_empty());
        assert!(weak.upgrade().is_none());
    }
}

/// Startup handoff needs complete content, and a retained raster is not a new presentation.
#[test]
fn destination_readiness_rejects_incomplete_segments_and_previous_frame_presentation() {
    let world = super::super::ordered_command_tests::binding_world();
    let device = world.resource::<RenderDevice>();
    let raster = retained_layer(
        device,
        Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 1,
        },
    )
    .unwrap();
    let frame = frame_layer(&raster, true);
    assert!(!frame.complete_content());
    assert!(!frame.presented_complete_content());
    frame.record_content_draw(true, true);
    assert!(
        frame.held.lock().unwrap().is_none(),
        "scratch output need not be cached"
    );
    assert!(frame.complete_content());
    assert!(
        !frame.presented_complete_content(),
        "encoding alone is not presentation"
    );
    frame.record_content_draw(false, true);
    assert!(
        !frame.complete_content(),
        "partial encoding must keep feedback visible"
    );
    frame.record_content_draw(true, false);
    assert!(
        !frame.complete_content(),
        "empty encoding must keep feedback visible"
    );
    frame.content_presented.store(true, Ordering::Relaxed);
    assert!(frame.presented_complete_content());
    assert!(!frame_layer(&raster, true).presented_complete_content());
}

/// Out of memory drops extra UI segments to the single-layer replay, or to no layer at all,
/// instead of quitting.
#[test]
fn layer_allocation_failure_falls_back_to_full_replay() {
    let world = super::super::ordered_command_tests::binding_world();
    let device = world.resource::<RenderDevice>();
    let size = Extent3d {
        width: 40,
        height: 40,
        depth_or_array_layers: 1,
    };
    let allocated = std::rc::Rc::new(std::cell::Cell::new(0));
    let mut layers = Vec::new();
    {
        let allocated = allocated.clone();
        let _failure = crate::gpu_allocation::inject(move |label, _| {
            if label != "retained gamma-space UI layer" {
                return false;
            }
            allocated.set(allocated.get() + 1);
            allocated.get() > 1
        });
        synchronize_layers(&mut layers, device, size, 3);
    }
    assert_eq!(layers.len(), 1);
    layers.clear();
    {
        let _failure =
            crate::gpu_allocation::inject(|label, _| label == "retained gamma-space UI layer");
        synchronize_layers(&mut layers, device, size, 3);
    }
    assert!(layers.is_empty());
}

/// Extra rasters that ran out of memory back off as a set instead of reallocating every frame,
/// while the content raster stays resident, and the segments return once memory frees.
#[test]
fn failed_segment_rasters_back_off_then_recover() {
    let world = super::super::ordered_command_tests::binding_world();
    let device = world.resource::<RenderDevice>();
    let size = Extent3d {
        width: 40,
        height: 40,
        depth_or_array_layers: 1,
    };
    let view = Entity::PLACEHOLDER;
    let mut layers = Vec::new();
    let mut failed = crate::gpu_allocation::FailedRequests::default();
    let allocations = std::rc::Rc::new(std::cell::Cell::new(0));
    {
        let allocations = allocations.clone();
        let _failure = crate::gpu_allocation::inject(move |label, _| {
            if label != "retained gamma-space UI layer" {
                return false;
            }
            allocations.set(allocations.get() + 1);
            allocations.get() == 3
        });
        for _ in 0..3 {
            synchronize_view_layers(&mut layers, &mut failed, view, device, size, 3);
            assert_eq!(layers.len(), 1);
        }
    }
    assert_eq!(allocations.get(), 3, "the backed-off set was reallocated");
    for _ in 0..4 {
        synchronize_view_layers(&mut layers, &mut failed, view, device, size, 3);
    }
    assert_eq!(layers.len(), 3);
}

/// The base raster uses the same retry policy even when every allocation fails.
#[test]
fn base_raster_allocation_failure_backs_off_then_recovers() {
    let world = super::super::ordered_command_tests::binding_world();
    let device = world.resource::<RenderDevice>();
    for count in [1, 3] {
        let size = Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        };
        let mut layers = Vec::new();
        let mut failed = crate::gpu_allocation::FailedRequests::default();
        let attempts = std::rc::Rc::new(std::cell::Cell::new(0));
        let failure = crate::gpu_allocation::inject({
            let attempts = attempts.clone();
            move |label, _| {
                if label != "retained gamma-space UI layer" {
                    return false;
                }
                attempts.set(attempts.get() + 1);
                true
            }
        });
        for _ in 0..3 {
            synchronize_view_layers(
                &mut layers,
                &mut failed,
                Entity::PLACEHOLDER,
                device,
                size,
                count,
            );
            assert!(layers.is_empty());
        }
        assert_eq!(attempts.get(), 1, "base raster bypassed retry backoff");
        drop(failure);
        synchronize_view_layers(
            &mut layers,
            &mut failed,
            Entity::PLACEHOLDER,
            device,
            size,
            count,
        );
        assert_eq!(layers.len(), count);
    }
}
