use super::*;
use crate::chunk::gpu_cull::app_tests::{
    KEYS, camera_transform, chunk_app, frame, insert_meshes, noop_render_plugin,
};

#[test]
fn direct_terrain_order_reuses_matching_inputs_and_refreshes_changed_owners() {
    let mut order = upload::SolidOrder::default();
    let mut world = World::new();
    let a = world.spawn_empty().id();
    let b = world.spawn_empty().id();
    let mut candidates = [(a, KEYS[0], a.into()), (b, KEYS[1], b.into())];
    let first = order.update(candidates.into_iter(), [0, 0, 0]);
    assert_eq!(first[0].0, a);
    let same = order.update(candidates.into_iter(), [0, 0, 0]);
    assert!(Arc::ptr_eq(&first, &same));
    let moved = order.update(candidates.into_iter(), [1, 0, 0]);
    assert_eq!(moved[0].0, b);
    candidates[1].2 = a.into();
    assert_eq!(
        order.update(candidates.into_iter(), [1, 0, 0])[0],
        (b, a.into())
    );
    assert!(order.update(std::iter::empty(), [1, 0, 0]).is_empty());
}

/// Records encoded work before the submission system consumes the plan.
#[derive(Resource, Default)]
struct EncodedWork {
    planned: bool,
    verdict: bool,
    encoded: bool,
}

/// Observes whether the terrain pass dispatched occlusion for the prepared plan.
fn capture_work(occlusion: Res<DirectOcclusion>, mut work: ResMut<EncodedWork>) {
    *work = occlusion
        .plan
        .as_ref()
        .map_or_else(EncodedWork::default, |plan| EncodedWork {
            planned: true,
            verdict: plan.verdict.is_some(),
            encoded: plan.encoded.load(Ordering::Acquire),
        });
}

#[test]
fn visibility_waits_for_new_pipeline_variants_when_msaa_changes() {
    let (mut app, camera) = chunk_app(
        noop_render_plugin(WgpuFeatures::empty()),
        Msaa::Off,
        camera_transform(),
    );
    {
        let mut occlusion = app
            .sub_app_mut(RenderApp)
            .world_mut()
            .resource_mut::<DirectOcclusion>();
        occlusion.same_frame = true;
        occlusion.adaptive = false;
    }
    insert_meshes(&mut app, &KEYS);
    for _ in 0..8 {
        frame(&mut app);
    }
    let before = app
        .sub_app(RenderApp)
        .world()
        .resource::<DirectOcclusion>()
        .depth_pipelines
        .len();
    *app.world_mut().get_mut::<Msaa>(camera).unwrap() = Msaa::Sample4;
    for _ in 0..8 {
        frame(&mut app);
    }
    let world = app.sub_app(RenderApp).world();
    let occlusion = world.resource::<DirectOcclusion>();
    assert!(occlusion.depth_pipelines.len() > before);
    assert!(occlusion.depth_pipelines.values().all(|&id| {
        world
            .resource::<PipelineCache>()
            .get_render_pipeline(id)
            .is_some()
    }));
}

#[test]
fn legacy_occlusion_does_no_compute_when_readbacks_are_full() {
    let (mut app, _) = chunk_app(
        noop_render_plugin(WgpuFeatures::empty()),
        Msaa::Off,
        camera_transform(),
    );
    insert_meshes(&mut app, &KEYS);
    for _ in 0..16 {
        frame(&mut app);
    }
    {
        let world = app.sub_app_mut(RenderApp).world_mut();
        let mut occlusion = world.resource_mut::<DirectOcclusion>();
        occlusion.history = OcclusionHistory::default();
        occlusion.verdicts.reset();
        let tag = VerdictTag {
            frame: occlusion.frame,
            basis: occlusion.last_view.unwrap().1,
            slots: occlusion.table.slot_count(),
        };
        for _ in 0..SLOTS {
            let slot = occlusion.verdicts.acquire(tag).unwrap();
            drop(occlusion.verdicts.submit(slot));
        }
    }
    app.sub_app_mut(RenderApp)
        .init_resource::<EncodedWork>()
        .add_systems(
            Render,
            capture_work
                .after(bevy::render::renderer::render_system)
                .before(crate::device_poll::FrameSubmissions),
        );
    frame(&mut app);
    let world = app.sub_app(RenderApp).world();
    let work = world.resource::<EncodedWork>();
    assert!(work.planned && !work.verdict);
    assert!(world.resource::<DirectOcclusion>().stats.solid_drawn > 0);
    assert!(!work.encoded, "no consumer needs an occlusion dispatch");
}

#[cfg(target_os = "macos")]
#[test]
fn metal_visibility_bindings_allocate_nothing_on_unchanged_frames() {
    let Some((device, _)) = crate::upload_allocation_tests::metal_device() else {
        return;
    };
    let device = device.wgpu_device();
    let masks = crate::chunk::gpu_cull::unit_mask::UnitMasks::new(device);
    let buffer = || {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 64,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        })
    };
    let page = buffer();
    let bits = buffer();
    let mut bindings = None;
    masks.prepare(device, &page, Some(&bits), &mut bindings);
    let before = test_alloc::thread_allocations();
    masks.prepare(device, &page, Some(&bits), &mut bindings);
    assert_eq!(test_alloc::thread_allocations() - before, 0);
}

#[test]
fn adaptive_visibility_requests_fresh_depth_and_resets_masks_on_fallback() {
    let (mut app, _) = chunk_app(
        noop_render_plugin(WgpuFeatures::empty()),
        Msaa::Off,
        camera_transform(),
    );
    let world = app.sub_app_mut(RenderApp).world_mut();
    {
        let mut occlusion = world.resource_mut::<DirectOcclusion>();
        occlusion.adaptive = true;
        occlusion.same_frame = false;
        occlusion.stats.candidates = 128;
        occlusion.frame = 2;
        occlusion.admission.observe(1, 128, 100);
    }
    use bevy::ecs::system::RunSystemOnce;
    world.run_system_once(select_visibility).unwrap();
    assert!(world.resource::<DirectOcclusion>().same_frame());
    {
        let mut occlusion = world.resource_mut::<DirectOcclusion>();
        for sample in [2, 1 + super::super::visibility_admission::PROBE_INTERVAL] {
            occlusion.admission.observe(sample, 128, 0);
        }
        occlusion.frame = 3;
    }
    world.run_system_once(select_visibility).unwrap();
    let occlusion = world.resource::<DirectOcclusion>();
    assert!(!occlusion.same_frame());
    assert!(
        occlusion.reset_masks,
        "a direct draw must not reuse a previous GPU mask"
    );
    world.run_system_once(select_visibility).unwrap();
    assert!(!world.resource::<DirectOcclusion>().reset_masks);
}

#[test]
fn adaptive_visibility_keeps_a_settled_still_view_on_the_cheaper_readback_path() {
    let (mut app, _) = chunk_app(
        noop_render_plugin(WgpuFeatures::empty()),
        Msaa::Off,
        camera_transform(),
    );
    insert_meshes(&mut app, &KEYS);
    for _ in 0..8 {
        frame(&mut app);
    }
    let world = app.sub_app_mut(RenderApp).world_mut();
    {
        let mut occlusion = world.resource_mut::<DirectOcclusion>();
        let tag = VerdictTag {
            frame: occlusion.frame,
            basis: occlusion.last_view.unwrap().1,
            slots: occlusion.table.slot_count(),
        };
        for _ in 0..super::super::occlusion::REQUIRED_OCCLUDED_READBACKS {
            occlusion.history.apply(&tag, &[0]);
        }
        assert!(occlusion.history.settled(&tag.basis));
        occlusion.same_frame = true;
        occlusion.adaptive = true;
        occlusion.stats.candidates = 128;
        occlusion.admission.observe(tag.frame, 128, 100);
    }
    use bevy::ecs::system::RunSystemOnce;
    world.run_system_once(select_visibility).unwrap();
    let occlusion = world.resource::<DirectOcclusion>();
    assert!(!occlusion.same_frame());
    assert!(occlusion.reset_masks);
}

#[test]
fn adaptive_visibility_uses_restored_msaa_for_settled_views() {
    let (mut app, _) = chunk_app(
        noop_render_plugin(WgpuFeatures::empty()),
        Msaa::Sample4,
        camera_transform(),
    );
    insert_meshes(&mut app, &KEYS);
    for _ in 0..8 {
        frame(&mut app);
    }
    {
        let mut occlusion = app
            .sub_app_mut(RenderApp)
            .world_mut()
            .resource_mut::<DirectOcclusion>();
        let tag = VerdictTag {
            frame: occlusion.frame,
            basis: occlusion.last_view.unwrap().1,
            slots: occlusion.table.slot_count(),
        };
        for _ in 0..super::super::occlusion::REQUIRED_OCCLUDED_READBACKS {
            occlusion.history.apply(&tag, &[0]);
        }
        assert!(occlusion.history.settled(&tag.basis));
        occlusion.same_frame = true;
        occlusion.adaptive = true;
        occlusion.admission.observe(tag.frame, 128, 100);
    }
    for _ in 0..4 {
        app.sub_app_mut(RenderApp)
            .world_mut()
            .resource_mut::<DirectOcclusion>()
            .stats
            .candidates = 128;
        frame(&mut app);
        let occlusion = app.sub_app(RenderApp).world().resource::<DirectOcclusion>();
        assert!(occlusion.history.settled(&occlusion.last_view.unwrap().1));
        assert!(
            !occlusion.same_frame(),
            "a temporary sample override must not request fresh occlusion for a settled view"
        );
    }
}

#[test]
fn offscreen_changes_preserve_a_settled_view_but_exposing_geometry_does_not() {
    let (device, _queue) = wgpu::Device::noop(&Default::default());
    let mut state = DirectOcclusion::new(&RenderDevice::from(device));
    let mut world = World::new();
    let mut allocation = crate::chunk::tests::retirement_test_allocation().gpu;
    allocation.metadata_index = 0;
    let visible = world.spawn(allocation.clone()).id();
    allocation.key = SubChunkKey::new(0, -20, 0, 0);
    allocation.metadata_index = 1;
    let outside = world.spawn(allocation).id();
    let mut hidden = ChunkHiddenEntities::default();
    let mut changes = bevy::ecs::system::SystemState::<ChangedAllocations>::new(&mut world);
    let mut sync = |state: &mut DirectOcclusion,
                    world: &World,
                    removed: Option<Entity>,
                    hidden: &mut ChunkHiddenEntities| {
        state.frame += 1;
        state.sync_records(
            &changes.get(world).unwrap(),
            removed.into_iter(),
            ChunkBiomeTintIdentity::default(),
            hidden,
        );
    };
    sync(&mut state, &world, None, &mut hidden);
    let projection =
        glam::camera::rh::proj::directx::orthographic(0.0, 16.0, 0.0, 16.0, -32.0, 32.0);
    let basis = OcclusionBasis {
        eye: [0.0; 3],
        view_rotation: Mat3::IDENTITY.to_cols_array(),
        clip_from_view: projection.to_cols_array(),
        viewport: [0, 0, 64, 64],
        depth_size: [64, 64],
        depth_samples: 1,
        world: state.history.world(),
    };
    let frustum = Frustum(bevy::shape::ViewFrustum::from_clip_from_world(&projection));
    state.last_view = Some((Entity::PLACEHOLDER, basis, frustum));
    let tag = VerdictTag {
        frame: state.frame,
        basis,
        slots: 2,
    };
    for _ in 0..super::super::occlusion::REQUIRED_OCCLUDED_READBACKS {
        state.history.apply(&tag, &[3]);
    }
    assert!(state.history.settled(&basis) && state.history.skips(0, &basis));
    world.increment_change_tick();
    world
        .get_mut::<GpuChunkAllocation>(outside)
        .unwrap()
        .generation += 1;
    hidden.changed.push(outside);
    sync(&mut state, &world, None, &mut hidden);
    assert!(state.history.settled(&basis) && state.history.skips(0, &basis));
    assert!(
        !state.history.skips(1, &basis),
        "a changed slot never inherits old bits"
    );
    let mut other = tag;
    other.basis.eye[0] = -320.0;
    let pending = state.verdicts.acquire(other).unwrap();
    hidden.changed.push(outside);
    sync(&mut state, &world, None, &mut hidden);
    assert_eq!(
        state.stats.world_invalidations, 1,
        "a different in-flight view may see that section"
    );
    state.verdicts.release(pending);
    let basis = OcclusionBasis {
        world: state.history.world(),
        ..basis
    };
    state.last_view = Some((Entity::PLACEHOLDER, basis, frustum));
    let tag = VerdictTag {
        frame: state.frame,
        basis,
        ..tag
    };
    for _ in 0..super::super::occlusion::REQUIRED_OCCLUDED_READBACKS {
        state.history.apply(&tag, &[1]);
    }
    world.despawn(outside);
    sync(&mut state, &world, Some(outside), &mut hidden);
    assert_eq!(state.stats.world_invalidations, 1);
    assert!(state.history.skips(0, &basis));
    world.increment_change_tick();
    world.get_mut::<GpuChunkAllocation>(visible).unwrap().key = SubChunkKey::new(0, 20, 0, 0);
    sync(&mut state, &world, None, &mut hidden);
    assert_eq!(
        state.stats.world_invalidations, 2,
        "the old bounds were visible"
    );
    assert!(!state.history.skips(0, &basis));
}

#[test]
fn same_frame_masks_clear_only_when_the_pass_falls_back() {
    let (mut app, _) = chunk_app(
        noop_render_plugin(WgpuFeatures::empty()),
        Msaa::Off,
        camera_transform(),
    );
    {
        let mut state = app
            .sub_app_mut(RenderApp)
            .world_mut()
            .resource_mut::<DirectOcclusion>();
        state.same_frame = true;
        state.adaptive = false;
    }
    insert_meshes(&mut app, &KEYS);
    for _ in 0..8 {
        frame(&mut app);
    }
    let counts = |app: &App| {
        let masks = &app
            .sub_app(RenderApp)
            .world()
            .resource::<DirectOcclusion>()
            .masks;
        masks
            .dispatches
            .each_ref()
            .map(|count| count.swap(0, Ordering::Relaxed))
    };
    counts(&app);
    frame(&mut app);
    let [clears, masks] = counts(&app);
    assert!(masks > 0);
    assert_eq!(clears, 0);
    app.world_mut()
        .resource_mut::<render_scene::ChunkOcclusionCulling>()
        .0 = false;
    frame(&mut app);
    let [clears, masks] = counts(&app);
    assert!(clears > 0);
    assert_eq!(masks, 0);
}
