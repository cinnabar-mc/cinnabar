use super::*;
use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::IntoScheduleConfigs;
use bevy::render::renderer::RenderQueue;

/// Reassigned scenes may differ only in label metadata or atlas cells. Only record changes
/// or replacement upload resources require a new staged buffer write.
#[test]
fn identical_crowd_records_survive_atlas_changes_and_reupload_after_invalidation() {
    use crate::upload_staging::BufferUploadStaging;
    use bevy::prelude::DetectChangesMut;

    let (device, queue) = wgpu::Device::noop(&Default::default());
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.insert_resource(RenderQueue::new(queue));
    let staging = BufferUploadStaging::new(world.resource());
    world.insert_resource(staging);
    world.run_system_once(init_nametag_gpu).unwrap();
    let mut schedule = bevy::ecs::schedule::Schedule::default();
    schedule.add_systems(prepare_nametags);
    let mut prepare = |world: &mut World, scene: &render_model::NametagScene| {
        world.insert_resource(NametagSceneResource::from(scene.clone()));
        let before = world.resource::<BufferUploadStaging>().stats();
        schedule.run(world);
        let after = world.resource::<BufferUploadStaging>().stats();
        assert_eq!(after.fallback_writes, before.fallback_writes);
        after.staged_bytes - before.staged_bytes
    };
    let mut scene = render_model::NametagScene {
        records: vec![NametagRecord::default(); 30],
        ..default()
    };
    let bytes = (scene.records.len() * RECORD_BYTES) as u64;
    assert_eq!(prepare(&mut world, &scene), bytes + 8);
    assert_eq!(prepare(&mut world, &scene), 0);
    scene.atlas = Arc::from([NametagAtlasRect {
        cell: [0, 0, 1, 1],
        rgba8: Arc::from([255; 4]),
    }]);
    scene.atlas_revision += 1;
    assert_eq!(prepare(&mut world, &scene), 0);
    assert!(Arc::ptr_eq(
        &world.resource::<NametagGpu>().atlas,
        &scene.atlas
    ));
    for offset in [1.0, 2.0] {
        for record in &mut scene.records {
            record.anchor[2] = offset;
            record.anchor_remainder[0] = offset * 1e-7;
            record.facing = 123;
        }
        assert_eq!(prepare(&mut world, &scene), RECORD_BYTES as u64);
        assert!(world.resource::<NametagGpu>().shared_transform);
        assert_eq!(prepare(&mut world, &scene), 0);
        assert!(world.resource::<NametagGpu>().shared_transform);
    }
    scene.records[9].anchor[0] = -0.0;
    assert_eq!(prepare(&mut world, &scene), bytes);
    assert!(!world.resource::<NametagGpu>().shared_transform);
    scene.records[9].depth_tested = 1;
    assert_eq!(prepare(&mut world, &scene), bytes);
    assert_eq!(world.resource::<NametagGpu>().batches.len(), 3);
    world.resource_mut::<RenderQueue>().set_changed();
    assert_eq!(prepare(&mut world, &scene), bytes + 8);
    world.remove_resource::<NametagGpu>();
    world.run_system_once(init_nametag_gpu).unwrap();
    assert_eq!(prepare(&mut world, &scene), bytes + 8);
    assert_eq!(prepare(&mut world, &default()), 0);
    assert!(world.resource::<NametagGpu>().batches.is_empty());
    assert_eq!(prepare(&mut world, &scene), bytes);
}

#[test]
fn shared_motion_requires_exact_glyphs_and_one_transform() {
    let plate = NametagRecord::default();
    let glyph = NametagRecord {
        text: 1,
        depth_tested: 1,
        ..plate
    };
    let old = [plate, glyph];
    let moved = old.map(|record| NametagRecord {
        anchor: [8., 2., 3.],
        anchor_remainder: [0., 0., 1e-7],
        anchor_motion: [0.5, 0., 0., 0.25],
        facing: 1234,
        ..record
    });
    assert!(transform_only(&old, &moved));
    assert!(!transform_only(&old, &moved[..1]));
    for changed in [
        NametagRecord {
            anchor_motion: [0.; 4],
            ..moved[1]
        },
        NametagRecord {
            facing: 4321,
            ..moved[1]
        },
        NametagRecord {
            anchor_remainder: [0.; 3],
            ..moved[1]
        },
        NametagRecord {
            color: [1.; 4],
            ..moved[1]
        },
        NametagRecord {
            depth_tested: 0,
            ..moved[1]
        },
        NametagRecord {
            uv: [1.; 4],
            ..moved[1]
        },
        NametagRecord {
            line_lift: 1.,
            ..moved[1]
        },
    ] {
        assert!(!transform_only(&old, &[moved[0], changed]));
    }
}

/// Preparation clears the uploaded labels once after the last one leaves, then idles.
#[test]
fn empty_scenes_skip_label_preparation_after_clearing_the_last_records() {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.insert_resource(RenderQueue::new(queue));
    world.insert_resource(NametagSceneResource::default());
    assert!(
        world.run_system_once(nametags_due).unwrap(),
        "preparation runs until the GPU exists"
    );
    world.run_system_once(init_nametag_gpu).unwrap();
    assert!(
        !world.run_system_once(nametags_due).unwrap(),
        "an empty scene starts idle"
    );
    assert!(!world.run_system_once(nametags_uploaded).unwrap());
    let mut schedule = bevy::ecs::schedule::Schedule::default();
    schedule.add_systems(prepare_nametags.run_if(nametags_due));

    world.insert_resource(NametagSceneResource::from(render_model::NametagScene {
        records: vec![NametagRecord::default()],
        ..default()
    }));
    schedule.run(&mut world);
    assert_eq!(world.resource::<NametagGpu>().total, 1);
    assert!(world.run_system_once(nametags_uploaded).unwrap());

    world.insert_resource(NametagSceneResource::default());
    assert!(
        world.run_system_once(nametags_due).unwrap(),
        "the clearing pass still runs"
    );
    schedule.run(&mut world);
    assert_eq!(world.resource::<NametagGpu>().total, 0);
    assert!(!world.run_system_once(nametags_due).unwrap());
    assert!(!world.run_system_once(nametags_uploaded).unwrap());
}

#[test]
fn replay_stages_only_changed_clocks_and_resets_once_on_full_frames() {
    use crate::upload_staging::BufferUploadStaging;
    use bevy::render::pipelined_rendering::FastRenderFrame;
    use render_scene::FastReplayPatch;

    let (device, queue) = wgpu::Device::noop(&Default::default());
    let mut world = World::new();
    let device = RenderDevice::from(device);
    let layout = device.create_bind_group_layout("test nametag layout", &[]);
    let group = device.create_bind_group("test nametag bindings", &layout, &[]);
    world.insert_resource(BufferUploadStaging::new(&device));
    world.insert_resource(device);
    world.insert_resource(RenderQueue::new(queue));
    world.run_system_once(init_nametag_gpu).unwrap();
    world.resource_mut::<NametagGpu>().bind_group = Some(group);
    world.insert_resource(NametagSceneResource::from(render_model::NametagScene {
        records: vec![NametagRecord::default(); 2],
        ..default()
    }));
    let mut schedule = bevy::ecs::schedule::Schedule::default();
    schedule.add_systems(prepare_nametags);
    schedule.run(&mut world);
    let atlas = world.resource::<NametagGpu>().atlas.clone();
    for (fast, tick, bytes, retained) in [
        (true, 0.25, 8, Some(0.25)),
        (true, 0.25, 0, Some(0.25)),
        (true, f32::NAN, 0, Some(0.25)),
        (true, 0.75, 8, Some(0.75)),
        (false, 0.75, 8, None),
        (false, 0.75, 0, None),
    ] {
        world.insert_resource(FastRenderFrame(fast));
        world.insert_resource(FastReplayPatch {
            camera_translation: default(),
            camera_rotation: default(),
            camera_remainder: default(),
            partial_tick: tick,
            frame_nanos: 0,
        });
        let before = world.resource::<BufferUploadStaging>().stats();
        schedule.run(&mut world);
        let after = world.resource::<BufferUploadStaging>().stats();
        assert_eq!(after.staged_bytes - before.staged_bytes, bytes);
        assert_eq!(after.fallback_writes, before.fallback_writes);
        let gpu = world.resource::<NametagGpu>();
        assert_eq!(gpu.retained_clock, retained);
        assert_eq!(gpu.total, 2);
        assert!(Arc::ptr_eq(&gpu.atlas, &atlas));
    }
}

#[test]
fn records_reupload_on_the_first_frame_and_each_scene_change_only() {
    use bevy::prelude::{IntoSystem, System};
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.insert_resource(RenderQueue::new(queue));
    let plate = NametagRecord::default();
    let glyph = NametagRecord { text: 1, ..plate };
    let scene = |records| {
        NametagSceneResource::from(render_model::NametagScene {
            records,
            ..default()
        })
    };
    world.insert_resource(scene(vec![plate, glyph]));
    world.run_system_once(init_nametag_gpu).unwrap();
    let mut system = IntoSystem::into_system(prepare_nametags);
    system.initialize(&mut world);
    system.run((), &mut world).unwrap();
    assert_eq!(world.resource::<NametagGpu>().total, 2);
    assert_eq!(world.resource::<NametagGpu>().batches.len(), 1);

    // An unchanged scene leaves the uploaded state alone.
    world.resource_mut::<NametagGpu>().total = 0;
    system.run((), &mut world).unwrap();
    assert_eq!(world.resource::<NametagGpu>().total, 0);

    world.insert_resource(scene(vec![glyph]));
    system.run((), &mut world).unwrap();
    let gpu = world.resource::<NametagGpu>();
    assert_eq!(gpu.total, 1);
    assert_eq!(
        gpu.batches,
        [NametagBatch {
            records: 0..1,
            depth: NametagDepth::Through
        }]
    );
}
