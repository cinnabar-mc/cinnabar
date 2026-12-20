use super::*;
use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::IntoScheduleConfigs;
use bevy::render::renderer::RenderQueue;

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

    world.resource_mut::<NametagSceneResource>().records = vec![NametagRecord::default()];
    schedule.run(&mut world);
    assert_eq!(world.resource::<NametagGpu>().total, 1);
    assert!(world.run_system_once(nametags_uploaded).unwrap());

    world.resource_mut::<NametagSceneResource>().records.clear();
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
fn records_reupload_on_the_first_frame_and_each_scene_change_only() {
    use bevy::prelude::{IntoSystem, System};
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.insert_resource(RenderQueue::new(queue));
    let plate = NametagRecord::default();
    let glyph = NametagRecord { text: 1, ..plate };
    world.insert_resource(NametagSceneResource(
        render_model::NametagScene {
            records: vec![plate, glyph],
            ..default()
        }
        .into(),
    ));
    world.run_system_once(init_nametag_gpu).unwrap();
    let mut system = IntoSystem::into_system(prepare_nametags);
    system.initialize(&mut world);
    system.run((), &mut world).unwrap();
    assert_eq!(world.resource::<NametagGpu>().total, 2);
    assert_eq!(world.resource::<NametagGpu>().batches.len(), 2);

    // An unchanged scene leaves the uploaded state alone.
    world.resource_mut::<NametagGpu>().total = 0;
    system.run((), &mut world).unwrap();
    assert_eq!(world.resource::<NametagGpu>().total, 0);

    world.resource_mut::<NametagSceneResource>().records = vec![glyph];
    system.run((), &mut world).unwrap();
    let gpu = world.resource::<NametagGpu>();
    assert_eq!(gpu.total, 1);
    assert_eq!(
        gpu.batches,
        [NametagBatch {
            records: 0..1,
            depth_tested: false,
            text: true
        }]
    );
}
