//! Retained UI preparation regression and timing fixture.

use super::resources::prepare_ui_resources;
use super::*;
use bevy::ecs::system::RunSystemOnce;

use render_model::UiScissor;
use render_scene::{UiGlintSettings, UiRenderSceneResource, UiRenderStatsResource};

/// Builds a large immutable HUD in the no-op renderer.
fn retained_world() -> World {
    let mut world = ordered_command_tests::binding_world();
    let input = UiRenderInput {
        models: Default::default(),
        revision: 1,
        viewport_size: [1920, 1080],
        safe_area: [0; 4],
        vertices: vec![
            UiRenderVertex {
                position: [1.0; 2],
                clip_z: 0.0,
                clip_w: 1.0,
                uv: [0.0; 2],
                color: [255; 4],
                style_flags: 0,
                alpha_cutoff: -1.0,
                model_light: 1.0,
                overlay_color: [0.0; 4],
            };
            60_000
        ]
        .into(),
        indices: vec![0; 90_000].into(),
        batches: Arc::from([UiRenderBatch::new(
            0,
            UiScissor::new(0, 0, 1920, 1080),
            0,
            90_000,
            0,
        )]),
        textures: Arc::new(
            render_model::UiTextureCatalog::new(
                vec![render_model::UiTexturePage::owned([1, 1], Arc::from([255; 4])).unwrap()],
                1,
            )
            .unwrap(),
        ),
    };
    let mut scene = UiRenderScene::default();
    scene
        .publish(input, world.resource::<UiRenderStatsResource>())
        .unwrap();
    world.insert_resource(UiRenderSceneResource(scene));
    world.run_system_once(prepare_ui_resources).unwrap();
    world
}

#[test]
fn retained_publication_rejects_conflicting_identity_and_missing_buffers() {
    let mut world = retained_world();
    world.run_system_once(prepare_ui_resources).unwrap();
    assert_eq!(world.resource::<UiGpu>().accepted_revision, Some(1));
    world.resource_mut::<UiGpu>().vertex_buffer = None;
    world.run_system_once(prepare_ui_resources).unwrap();
    assert_eq!(world.resource::<UiGpu>().accepted_revision, None);

    let mut world = retained_world();
    let input = world
        .resource::<UiRenderSceneResource>()
        .input
        .clone()
        .unwrap();
    let mut conflict = (*input).clone();
    conflict.viewport_size = [640, 480];
    world.resource_mut::<UiRenderSceneResource>().input = Some(Arc::new(conflict));
    world.run_system_once(prepare_ui_resources).unwrap();
    assert_eq!(world.resource::<UiGpu>().accepted_revision, None);
}

/// Replay diagnostics retain the same static viewport and geometry upload behavior.
#[test]
fn unchanged_prepared_ui_submits_no_uploads_in_either_replay_mode() {
    for baseline_replay in [false, true] {
        let mut world = retained_world();
        world.insert_resource(profile::UiProfile::with_baseline_replay(baseline_replay));
        for _ in 0..32 {
            world.run_system_once(prepare_ui_resources).unwrap();
        }
        assert_eq!(
            world.resource::<profile::UiProfile>().submitted_uploads(),
            [[0; 3]; 2],
            "unchanged UI must not upload in replay mode {baseline_replay}"
        );
    }
}

#[test]
fn retained_publication_plans_no_vertex_or_index_uploads() {
    let mut world = retained_world();
    let input = world
        .resource::<UiRenderSceneResource>()
        .input
        .as_ref()
        .unwrap()
        .clone();
    let mut gpu = world.resource_mut::<UiGpu>();
    let UiGpu {
        uploads, textures, ..
    } = &mut *gpu;
    // A warm font frame remaps the retained publication without writing glyphs.
    textures
        .fonts
        .prepare(&input, |_, _, _, _| panic!("warm glyph uploaded twice"))
        .unwrap();
    let before = test_alloc::thread_allocations();
    let plan = uploads.plan(&input, &textures.fonts, false, false);
    let allocations = test_alloc::thread_allocations() - before;
    assert!(plan.vertices.is_empty());
    assert!(plan.indices.is_empty());
    assert_eq!(allocations, 0);
}

#[test]
fn held_screen_reuses_passes_and_bindings_until_the_page_groups_change() {
    let mut world = retained_world();
    world.run_system_once(prepare_ui_bind_group).unwrap();
    let gpu = world.resource::<UiGpu>();
    let plan = batches::ScreenPlan::get(gpu).unwrap();
    assert!(plan.complete);
    assert_eq!(plan.passes.layer_count(), 1);
    let binding = gpu.textures.page_binding(0).unwrap().id();
    let arenas = (gpu.vertex_arena_id, gpu.index_arena_id);
    world.run_system_once(prepare_ui_resources).unwrap();
    world.run_system_once(prepare_ui_bind_group).unwrap();
    let gpu = world.resource::<UiGpu>();
    assert!(gpu.screen.get().is_some());
    let before = test_alloc::thread_allocations();
    let repeated = batches::ScreenPlan::get(gpu).unwrap();
    assert_eq!(test_alloc::thread_allocations(), before);
    assert_eq!(repeated.batches[0].1, gpu.batches[0]);
    assert_eq!(gpu.textures.page_binding(0).unwrap().id(), binding);
    assert_eq!((gpu.vertex_arena_id, gpu.index_arena_id), arenas);
    world.resource_mut::<UiGpu>().textures.invalidate_bindings();
    world.run_system_once(prepare_ui_bind_group).unwrap();
    let gpu = world.resource::<UiGpu>();
    assert!(gpu.screen.get().is_none());
    assert!(batches::ScreenPlan::get(gpu).unwrap().complete);
    assert_ne!(gpu.textures.page_binding(0).unwrap().id(), binding);
}

#[test]
fn repeated_invert_keeps_its_resolved_clip_and_index_range() {
    let mut world = retained_world();
    let stats = world.resource::<UiRenderStatsResource>().clone();
    let mut input = world
        .resource::<UiRenderSceneResource>()
        .input
        .as_deref()
        .unwrap()
        .clone();
    input.revision += 1;
    Arc::make_mut(&mut input.batches)[0].blend_mode = UI_BLEND_INVERT;
    world
        .resource_mut::<UiRenderSceneResource>()
        .publish(input, &stats)
        .unwrap();
    world.run_system_once(prepare_ui_resources).unwrap();
    world.run_system_once(prepare_ui_bind_group).unwrap();
    let gpu = world.resource::<UiGpu>();
    let plan = batches::ScreenPlan::get(gpu).unwrap();
    let expected = [(
        0,
        UiDrawState {
            bucket: plan.batches[0].2.bucket,
            scissor: gpu.batches[0].scissor,
            palette_base: 0,
        },
        0..gpu.batches[0].index_count,
    )];
    assert_eq!(plan.inverts, expected);
    let writes = gpu.geometry_writes;
    world.run_system_once(prepare_ui_resources).unwrap();
    world.run_system_once(prepare_ui_bind_group).unwrap();
    #[cfg(not(target_family = "wasm"))]
    {
        world.insert_resource(bevy::render::pipelined_rendering::FastRenderFrame(true));
        let mut schedule = Render::base_schedule();
        schedule.add_systems(super::ui_systems());
        world.resource_mut::<UiRenderSceneResource>().input = None;
        schedule.run(&mut world);
    }
    let gpu = world.resource::<UiGpu>();
    assert_eq!(gpu.geometry_writes, writes);
    assert_eq!(
        gpu.screen.get().unwrap().as_ref().unwrap().inverts,
        expected
    );
}

#[test]
fn retained_groups_rebuild_after_model_storage_is_invalidated() {
    let mut world = retained_world();
    let group = |world: &World| {
        world.resource::<UiGpu>().textures.buckets[0]
            .as_ref()
            .unwrap()
            .bind_group
            .as_ref()
            .map(|binding| binding.id())
    };
    world.run_system_once(prepare_ui_bind_group).unwrap();
    let initial = group(&world).unwrap();
    world.run_system_once(prepare_ui_bind_group).unwrap();
    assert_eq!(group(&world), Some(initial));
    world.resource_mut::<UiGpu>().textures.invalidate_bindings();
    assert!(group(&world).is_none());
    world.run_system_once(prepare_ui_bind_group).unwrap();
    assert_ne!(group(&world).unwrap(), initial);
}

#[test]
fn item_glint_rebinds_retained_ui_without_uploading_geometry() {
    let mut world = retained_world();
    world.insert_resource(profile::UiProfile::with_baseline_replay(false));
    let image =
        Arc::new(render_model::UiTexturePage::owned([1, 1], Arc::from([100, 0, 0, 255])).unwrap());
    world.insert_resource(render_scene::UiItemGlintTexture(Some(image)));
    world.run_system_once(prepare_ui_bind_group).unwrap();
    assert_eq!(
        world.resource::<profile::UiProfile>().submitted_uploads(),
        [[0, 1, 0], [0, 4, 0]]
    );
    let group = world.resource::<UiGpu>().textures.buckets[0]
        .as_ref()
        .unwrap()
        .bind_group
        .as_ref()
        .unwrap()
        .id();
    let writes = world.resource::<UiGpu>().geometry_writes;
    world.run_system_once(prepare_ui_bind_group).unwrap();
    assert_eq!(
        world.resource::<profile::UiProfile>().submitted_uploads(),
        [[0, 1, 0], [0, 4, 0]]
    );
    assert_eq!(
        world.resource::<UiGpu>().textures.buckets[0]
            .as_ref()
            .unwrap()
            .bind_group
            .as_ref()
            .unwrap()
            .id(),
        group
    );
    world.resource_mut::<render_scene::UiItemGlintTexture>().0 = Some(Arc::new(
        render_model::UiTexturePage::owned([1, 2], Arc::from([0, 100, 0, 255, 100, 0, 0, 255]))
            .unwrap(),
    ));
    world.run_system_once(prepare_ui_bind_group).unwrap();
    let changed = world.resource::<UiGpu>().textures.buckets[0]
        .as_ref()
        .unwrap()
        .bind_group
        .as_ref()
        .unwrap()
        .id();
    assert_eq!(
        world.resource::<profile::UiProfile>().submitted_uploads(),
        [[0, 2, 0], [0, 12, 0]]
    );
    assert_ne!(changed, group);
    assert_eq!(
        world
            .resource::<UiRenderStatsResource>()
            .snapshot()
            .retained_gpu_bytes,
        resources::retained_gpu_bytes(
            world.resource::<UiGpu>().vertex_capacity,
            world.resource::<UiGpu>().index_capacity,
            world.resource::<UiGpu>().textures.bytes + 8 + world.resource::<UiGpu>().models.bytes()
        )
    );
    world.resource_mut::<render_scene::UiItemGlintTexture>().0 = None;
    world.run_system_once(prepare_ui_bind_group).unwrap();
    assert_eq!(
        world.resource::<profile::UiProfile>().submitted_uploads(),
        [[0, 3, 0], [0, 16, 0]]
    );
    assert_ne!(
        world.resource::<UiGpu>().textures.buckets[0]
            .as_ref()
            .unwrap()
            .bind_group
            .as_ref()
            .unwrap()
            .id(),
        changed
    );
    assert_eq!(world.resource::<UiGpu>().geometry_writes, writes);
    assert_eq!(world.resource::<UiGpu>().accepted_revision, Some(1));
    world.run_system_once(prepare_ui_bind_group).unwrap();
    assert_eq!(
        world.resource::<profile::UiProfile>().submitted_uploads(),
        [[0, 3, 0], [0, 16, 0]]
    );
}

/// The actual preparation system leaves the static viewport buffer untouched after admission.
#[test]
fn retained_publication_does_not_upload_an_unused_viewport_clock() {
    let mut world = retained_world();
    let writes = world.resource::<UiGpu>().viewport_uploads.writes;
    let geometry_writes = world.resource::<UiGpu>().geometry_writes;
    for _ in 0..3 {
        world.run_system_once(prepare_ui_resources).unwrap();
    }
    assert_eq!(world.resource::<UiGpu>().viewport_uploads.writes, writes);
    assert_eq!(geometry_writes, [1, 1]);
    assert_eq!(world.resource::<UiGpu>().geometry_writes, geometry_writes);
}

/// Incoming glint selects its current phase immediately, then leaving it restores static retention.
#[test]
fn retained_publication_switches_glint_uniforms_on_the_incoming_frame() {
    let mut world = retained_world();
    let stats = world.resource::<UiRenderStatsResource>().clone();
    let mut input = (**world
        .resource::<UiRenderSceneResource>()
        .input
        .as_ref()
        .unwrap())
    .clone();
    let initial_writes = world.resource::<UiGpu>().viewport_uploads.writes;
    world.resource_mut::<UiGpu>().started =
        std::time::Instant::now() - std::time::Duration::from_secs(40);
    for (revision, enabled) in [(2, true), (3, false)] {
        input.revision = revision;
        let mut vertices = input.vertices.to_vec();
        vertices[0].style_flags = if enabled {
            render_model::UI_STYLE_GLINT
        } else {
            0
        };
        input.vertices = vertices.into();
        world
            .resource_mut::<UiRenderSceneResource>()
            .publish(input.clone(), &stats)
            .unwrap();
        world.run_system_once(prepare_ui_resources).unwrap();
        let gpu = world.resource::<UiGpu>();
        assert_eq!(gpu.animated, enabled);
        assert_eq!(
            gpu.viewport_uploads.writes,
            initial_writes + revision as usize - 1
        );
    }
    let writes = world.resource::<UiGpu>().viewport_uploads.writes;
    for _ in 0..3 {
        world.run_system_once(prepare_ui_resources).unwrap();
    }
    assert_eq!(world.resource::<UiGpu>().viewport_uploads.writes, writes);
}

#[test]
fn first_frame_view_pipelines_use_the_current_accepted_ui() {
    let mut world = retained_world();
    world.init_resource::<super::composite::UiLayerStore>();
    world.init_resource::<super::composite::UiCompositePipeline>();
    world.init_resource::<super::backdrop::UiBackdropPipeline>();
    world.init_resource::<super::backdrop::UiBackdropStore>();
    world.init_resource::<super::model_depth::UiModelDepths>();
    world.init_resource::<UiGlintSettings>();
    let owner = world
        .spawn((
            crate::render_test_support::camera(false),
            ExtractedView {
                retained_view_entity: bevy::render::view::RetainedViewEntity::new(
                    Entity::PLACEHOLDER.into(),
                    None,
                    1,
                ),
                clip_from_view: Mat4::IDENTITY,
                world_from_view: GlobalTransform::default(),
                clip_from_world: None,
                target_format: render_scene::SCENE_COLOR_FORMAT,
                viewport: bevy::math::UVec4::new(0, 0, 254, 124),
                color_grading: Default::default(),
                invert_culling: false,
            },
            Msaa::Off,
        ))
        .id();
    {
        let mut gpu = world.resource_mut::<UiGpu>();
        gpu.accepted_revision = None;
        gpu.batches = Arc::from([]);
    }
    let mut schedule = Render::base_schedule();
    schedule.add_systems(super::ui_systems());
    schedule.run(&mut world);
    let gpu = world.resource::<UiGpu>();
    assert_eq!(gpu.accepted_revision, Some(1));
    assert!(
        gpu.view_pipelines.contains_key(&owner),
        "first-frame pipelines must use this frame's prepared UI"
    );
}

/// Admission prepares glint bounds once; a clock-only frame reuses geometry and those bounds.
#[test]
fn retained_glint_coverage_lives_with_the_accepted_publication() {
    let mut world = retained_world();
    let previous = world
        .resource::<UiRenderSceneResource>()
        .input
        .as_ref()
        .unwrap()
        .clone();
    let mut incoming = (*previous).clone();
    incoming.revision += 1;
    Arc::make_mut(&mut incoming.vertices)[0].style_flags |= render_model::UI_STYLE_GLINT;
    world.resource_mut::<UiRenderSceneResource>().input = Some(Arc::new(incoming));
    world.run_system_once(prepare_ui_resources).unwrap();
    let bounds = Arc::clone(&world.resource::<UiGpu>().animation_damage);
    let writes = world.resource::<UiGpu>().geometry_writes;
    assert!(matches!(bounds[0], damage::UiDamage::Rect(_)));
    world.run_system_once(prepare_ui_resources).unwrap();
    assert!(Arc::ptr_eq(
        &bounds,
        &world.resource::<UiGpu>().animation_damage
    ));
    assert_eq!(world.resource::<UiGpu>().geometry_writes, writes);
    world.resource_mut::<UiRenderSceneResource>().input = None;
    world.run_system_once(prepare_ui_resources).unwrap();
    assert!(world.resource::<UiGpu>().animation_damage.is_empty());
}

#[test]
fn checked_patch_updates_only_the_merged_ranges_on_its_exact_base() {
    let mut world = retained_world();
    world.run_system_once(prepare_ui_bind_group).unwrap();
    let gpu = world.resource::<UiGpu>();
    assert!(batches::ScreenPlan::get(gpu).unwrap().complete);
    let binding = gpu.textures.page_binding(0).unwrap().id();
    let stats = world.resource::<UiRenderStatsResource>().clone();
    let old = world
        .resource::<UiRenderSceneResource>()
        .input
        .clone()
        .unwrap();
    let mut buffers = render_model::UiVertexBuffers::default();
    let vertices = buffers
        .patch(&old.vertices, &[59_999..60_000, 1..3, 3..8], |i| {
            let mut vertex = old.vertices[i];
            if matches!(i, 2 | 3 | 59_999) {
                vertex.color[0] = 13;
            }
            Ok::<_, ()>(vertex)
        })
        .unwrap();
    let next = UiRenderInput {
        revision: 2,
        vertices,
        ..(*old).clone()
    };
    world
        .resource_mut::<UiRenderSceneResource>()
        .publish_with(next, &stats, Some(&buffers))
        .unwrap();
    let scene = world.resource::<UiRenderSceneResource>();
    assert_eq!(scene.dirty_vertices(&old).unwrap(), &[1..8, 59_999..60_000]);
    assert!(scene.dirty_vertices(&Arc::new((*old).clone())).is_none());
    let next = scene.input.clone().unwrap();
    world.run_system_once(prepare_ui_resources).unwrap();
    let gpu = world.resource::<UiGpu>();
    assert_eq!(gpu.geometry_writes, [3, 1]);
    assert_eq!(
        gpu.textures.fonts.previous_vertices[2].source,
        next.vertices[2]
    );
    for _ in 0..3 {
        world.run_system_once(prepare_ui_resources).unwrap();
        world.run_system_once(prepare_ui_bind_group).unwrap();
        let gpu = world.resource::<UiGpu>();
        assert!(
            gpu.screen.get().is_some(),
            "cached batch plan was discarded"
        );
        assert_eq!(gpu.textures.page_binding(0).unwrap().id(), binding);
        assert_eq!(gpu.geometry_writes, [3, 1]);
    }
    assert_eq!(stats.snapshot().uploaded_vertices, 3);
    assert_eq!(stats.snapshot().uploaded_indices, 0);
    let mut scene = world.resource_mut::<UiRenderSceneResource>();
    scene.input = Some(Arc::new((*next).clone()));
    assert!(scene.dirty_vertices(&old).is_none());
}

#[test]
fn equal_patch_keeps_gpu_storage_for_the_next_fade_and_uv_change() {
    let mut world = retained_world();
    let stats = world.resource::<UiRenderStatsResource>().clone();
    let mut buffers = render_model::UiVertexBuffers::default();
    for revision in [2, 3] {
        let old = world
            .resource::<UiRenderSceneResource>()
            .input
            .clone()
            .unwrap();
        let vertices = buffers
            .patch(&old.vertices, std::slice::from_ref(&(0..4)), |i| {
                let mut v = old.vertices[i];
                if revision == 3 {
                    v.color[3] = 92;
                    v.position[0] += 3.;
                    v.uv[0] = 0.5;
                }
                Ok::<_, ()>(v)
            })
            .unwrap();
        let input = UiRenderInput {
            revision,
            vertices,
            ..(*old).clone()
        };
        world
            .resource_mut::<UiRenderSceneResource>()
            .publish_with(input, &stats, Some(&buffers))
            .unwrap();
        world.run_system_once(prepare_ui_resources).unwrap();
        let gpu = world.resource::<UiGpu>();
        assert_eq!(gpu.accepted_revision, Some(revision));
        assert_eq!(stats.snapshot().uploaded_indices, 0);
        assert_eq!(
            stats.snapshot().uploaded_vertices,
            if revision == 2 { 0 } else { 4 }
        );
        let current = world
            .resource::<UiRenderSceneResource>()
            .input
            .as_ref()
            .unwrap();
        for i in 0..4 {
            assert_eq!(
                gpu.textures.fonts.previous_vertices[i].source,
                current.vertices[i]
            );
        }
    }
}
