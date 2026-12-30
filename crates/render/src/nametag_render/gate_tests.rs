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
    assert_eq!(prepare(&mut world, &scene), bytes);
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
    scene.records[9].anchor[0] = -0.0;
    assert_eq!(prepare(&mut world, &scene), bytes);
    scene.records[9].depth_tested = 1;
    assert_eq!(prepare(&mut world, &scene), bytes);
    assert_eq!(world.resource::<NametagGpu>().batches.len(), 3);
    world.resource_mut::<RenderQueue>().set_changed();
    assert_eq!(prepare(&mut world, &scene), bytes);
    world.run_system_once(init_nametag_gpu).unwrap();
    assert_eq!(prepare(&mut world, &scene), bytes);
    assert_eq!(prepare(&mut world, &default()), 0);
    assert!(world.resource::<NametagGpu>().batches.is_empty());
    assert_eq!(prepare(&mut world, &scene), bytes);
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
