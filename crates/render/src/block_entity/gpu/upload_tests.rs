use super::vertices::changed_span;
use super::*;
use bevy::ecs::system::RunSystemOnce;

use render_model::BlockEntityVertex;
use std::sync::Arc;

#[test]
fn steady_uploads_portal_parameters_skip_unused_and_equal_frames() {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.insert_resource(RenderQueue::new(queue));
    world.init_resource::<render_scene::BlockEntityFrameResource>();
    world.init_resource::<render_scene::BlockSelectionFrameResource>();
    world.run_system_once(init_gpu).unwrap();
    let mut system = IntoSystem::into_system(prepare_resources);
    system.initialize(&mut world);
    system.run((), &mut world).unwrap();
    assert_eq!(world.resource::<BlockEntityGpu>().portal_uploads, 0);
    let buffer = world.resource::<BlockEntityGpu>().portal_uniform.id();
    let allocated = test_alloc::thread_allocations();
    system.run((), &mut world).unwrap();
    assert_eq!(test_alloc::thread_allocations() - allocated, 0);

    let portal: Arc<[BlockEntityVertex]> = Arc::from([BlockEntityVertex::default(); 3]);
    {
        let mut frame = world.resource_mut::<render_scene::BlockEntityFrameResource>();
        frame.portal = portal.clone();
        frame.revision += 1;
    }
    system.run((), &mut world).unwrap();
    assert_eq!(world.resource::<BlockEntityGpu>().portal_uploads, 1);
    let allocated = test_alloc::thread_allocations();
    system.run((), &mut world).unwrap();
    assert_eq!(world.resource::<BlockEntityGpu>().portal_uploads, 1);
    assert_eq!(test_alloc::thread_allocations() - allocated, 0);
    world
        .resource_mut::<render_scene::BlockEntityFrameResource>()
        .portal_time_seconds = 1.0;
    system.run((), &mut world).unwrap();
    assert_eq!(world.resource::<BlockEntityGpu>().portal_uploads, 2);

    {
        let mut frame = world.resource_mut::<render_scene::BlockEntityFrameResource>();
        frame.portal = Arc::from([]);
        frame.portal_time_seconds = 2.0;
        frame.revision += 1;
    }
    system.run((), &mut world).unwrap();
    assert_eq!(world.resource::<BlockEntityGpu>().portal_uploads, 2);
    assert_eq!(world.resource::<BlockEntityGpu>().portal.count, 0);
    {
        let mut frame = world.resource_mut::<render_scene::BlockEntityFrameResource>();
        frame.portal = portal;
        frame.revision += 1;
    }
    system.run((), &mut world).unwrap();
    assert_eq!(world.resource::<BlockEntityGpu>().portal_uploads, 3);
    assert_eq!(world.resource::<BlockEntityGpu>().portal.count, 3);
    assert_eq!(
        world.resource::<BlockEntityGpu>().portal_uniform.id(),
        buffer
    );
}

#[test]
fn static_vertices_keep_their_storage_and_draw_bounds_until_the_publication_moves() {
    use crate::upload_staging::BufferUploadStaging;
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let mut world = World::new();
    world.insert_resource(BufferUploadStaging::new(&device));
    world.insert_resource(device);
    world.insert_resource(RenderQueue::new(queue));
    world.init_resource::<render_scene::BlockEntityFrameResource>();
    world.init_resource::<render_scene::BlockSelectionFrameResource>();
    world.run_system_once(init_gpu).unwrap();
    let publish = |world: &mut World, x| {
        let mut frame = world.resource_mut::<render_scene::BlockEntityFrameResource>();
        frame.solid = Arc::from(
            [BlockEntityVertex {
                position: [x, 0.0, 0.5],
                ..Default::default()
            }; 6],
        );
        frame.revision += 1;
    };
    let snapshot = |world: &World| {
        let list = &world.resource::<BlockEntityGpu>().solid;
        (
            list.buffer.as_ref().unwrap().id(),
            list.runs.clone(),
            world
                .resource::<BufferUploadStaging>()
                .stats()
                .staged_writes,
        )
    };
    publish(&mut world, 0.0);
    world.run_system_once(prepare_resources).unwrap();
    let first = snapshot(&world);
    assert_eq!(first.1[0].vertices, 0..6);
    world.run_system_once(prepare_resources).unwrap();
    assert_eq!(snapshot(&world), first);
    publish(&mut world, 2.0);
    world.run_system_once(prepare_resources).unwrap();
    let moved = snapshot(&world);
    assert_eq!(moved.0, first.0);
    assert_eq!(moved.1[0].low[0], 2.0);
    assert_eq!(moved.2, first.2 + 1);
}

#[test]
fn changed_spans_cover_every_differing_byte_and_skip_identical_lists() {
    let vertex = |x: f32| BlockEntityVertex {
        position: [x, 0.0, 0.0],
        ..BlockEntityVertex::default()
    };
    // Spans cross several comparison blocks so block and byte refinement both run.
    let count = COMPARE_BLOCK_BYTES / VERTEX_BYTES as usize * 3 + 5;
    let previous: Vec<_> = (0..count).map(|index| vertex(index as f32)).collect();
    assert_eq!(changed_span(&previous, &previous.clone()), None);
    assert_eq!(changed_span(&[], &[]), None);

    let mut moved = previous.clone();
    moved[7].position[1] = 1.0;
    moved[count - 9].uv[0] = 0.5;
    assert_eq!(changed_span(&previous, &moved), Some(7..count - 8));

    let mut signed = previous.clone();
    signed[0] = vertex(-0.0);
    assert_eq!(changed_span(&previous, &signed), Some(0..1));
    let mut last = previous.clone();
    last[count - 1].position[2] = f32::from_bits(0x7fc0_0001);
    assert_eq!(changed_span(&previous, &last), Some(count - 1..count));

    assert_eq!(
        changed_span(&previous, &previous[..count - 2]),
        Some(count - 2..count - 2)
    );
    let mut grown = previous.clone();
    grown.push(vertex(-1.0));
    assert_eq!(changed_span(&previous, &grown), Some(count..count + 1));
    assert_eq!(changed_span(&[], &previous), Some(0..count));
}

/// Real block-model preparation reuses mapped staging across changing publications.
#[cfg(target_os = "macos")]
#[test]
fn recurring_vertices_do_not_allocate_native_staging_buffers() {
    let Some(mut app) = crate::upload_allocation_tests::app(BlockEntityRenderPlugin) else {
        return;
    };
    let world = app.sub_app_mut(RenderApp).world_mut();
    world.init_resource::<render_scene::BlockEntityFrameResource>();
    world.init_resource::<render_scene::BlockSelectionFrameResource>();
    let mut vertices = vec![BlockEntityVertex::default(); 6];
    world
        .resource_mut::<render_scene::BlockEntityFrameResource>()
        .solid = Arc::from(vertices.clone());
    world.run_system_once(prepare_resources).unwrap();
    let before = crate::upload_allocation_tests::buffers(world);
    let staged = world
        .resource::<crate::upload_staging::BufferUploadStaging>()
        .stats()
        .staged_writes;
    for generation in 1..=3 {
        vertices[0].position[0] = generation as f32;
        {
            let mut frame = world.resource_mut::<render_scene::BlockEntityFrameResource>();
            frame.solid = Arc::from(vertices.clone());
            frame.revision += 1;
        }
        world.run_system_once(prepare_resources).unwrap();
        assert_eq!(crate::upload_allocation_tests::buffers(world), before);
    }
    let stats = world
        .resource::<crate::upload_staging::BufferUploadStaging>()
        .stats();
    assert!(stats.staged_writes >= staged + 3);
    assert_eq!(stats.fallback_writes, 0);
}

/// A list the device had no memory for retries on the next frame even when nothing changed.
#[test]
fn failed_vertex_growth_retries_without_a_new_revision() {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.insert_resource(RenderQueue::new(queue));
    world.init_resource::<render_scene::BlockEntityFrameResource>();
    world.init_resource::<render_scene::BlockSelectionFrameResource>();
    world.run_system_once(init_gpu).unwrap();
    {
        let mut frame = world.resource_mut::<render_scene::BlockEntityFrameResource>();
        frame.portal = Arc::from([BlockEntityVertex::default(); 3]);
        frame.revision += 1;
    }
    {
        let _failure =
            crate::gpu_allocation::inject(|label, _| label == "portal encoded plane vertices");
        world.run_system_once(prepare_resources).unwrap();
    }
    let gpu = world.resource::<BlockEntityGpu>();
    assert_eq!(gpu.portal.count, 0);
    assert!(gpu.uploaded.portal.is_empty());
    world.run_system_once(prepare_resources).unwrap();
    let gpu = world.resource::<BlockEntityGpu>();
    assert_eq!(gpu.portal.count, 3);
    assert_eq!(gpu.uploaded.portal.len(), 3);
}
