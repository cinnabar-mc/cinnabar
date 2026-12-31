use super::*;

impl GpuCull {
    /// Reads the records and enabled bits that this publication's compute cull consumes.
    pub(in crate::chunk::gpu_cull) fn publication_snapshot(
        &self,
        device: &RenderDevice,
        queue: &RenderQueue,
    ) -> Vec<Vec<u8>> {
        let Some(storage) = &self.storage else {
            return Vec::new();
        };
        let slots = u64::from(self.slot_count());
        let read = crate::render_test_support::read_buffer;
        vec![
            read(
                device,
                queue,
                &storage.records,
                0,
                slots * std::mem::size_of::<CullRecord>() as u64,
            ),
            read(device, queue, &storage.enabled, 0, slots.div_ceil(32) * 4),
        ]
    }
}

/// Storage that cannot grow writes nothing and retries.
#[test]
fn storage_without_memory_waits_until_it_grows() {
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let (device, queue) = (RenderDevice::from(device), RenderQueue::new(queue));
    let mut cull = GpuCull::new(&device, GpuCullSubmission::Fixed);
    let mut world = World::new();
    world.insert_resource(device);
    world.insert_resource(queue);
    let mut state =
        bevy::ecs::system::SystemState::<crate::upload_staging::FrameUploads>::new(&mut world);
    let uploads = state.get(&world).unwrap();
    {
        let _failure = crate::gpu_allocation::inject(|label, _| label == "terrain cull storage");
        assert!(upload_records(&mut cull, &uploads).is_err());
    }
    assert!(cull.storage.is_none());
    assert!((0..8).any(|_| upload_records(&mut cull, &uploads).is_ok()));
    assert!(cull.storage.is_some());
}

/// Failed growth keeps old storage without publishing a prefix of the CPU table.
#[test]
fn failed_growth_keeps_storage_without_publishing_partial_records() {
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let (device, queue) = (RenderDevice::from(device), RenderQueue::new(queue));
    let mut cull = GpuCull::new(&device, GpuCullSubmission::Fixed);
    let mut world = World::new();
    world.insert_resource(device);
    world.insert_resource(queue);
    let mut state =
        bevy::ecs::system::SystemState::<crate::upload_staging::FrameUploads>::new(&mut world);
    let uploads = state.get(&world).unwrap();
    upload_records(&mut cull, &uploads).unwrap();
    let capacity = cull.storage.as_ref().expect("initial storage").capacity;
    cull.table.update(
        Entity::PLACEHOLDER,
        capacity + 10,
        ChunkBiomeTintIdentity::default(),
        CullRecord::default(),
        &HashSet::new(),
    );
    {
        let _failure = crate::gpu_allocation::inject(|label, _| label == "terrain cull storage");
        assert!(upload_records(&mut cull, &uploads).is_err());
    }
    let held = cull.storage.as_ref().map(|storage| storage.capacity);
    assert_eq!(held, Some(capacity));
    assert_eq!(cull.slot_count(), capacity + 11);
    assert!((0..8).any(|_| upload_records(&mut cull, &uploads).is_ok()));
    assert_eq!(cull.slot_count(), capacity + 11);
}

/// Each new buffer needs its own upload, including after an ambiguous failure.
#[test]
fn uniform_uploads_follow_phase_bytes_and_storage_lifetime() {
    use CullPhase::{Early, Late};
    use std::{cell::Cell, rc::Rc};
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = bevy::render::renderer::RenderDevice::from(device);
    use crate::upload_staging::BufferUploadStaging;
    let mut world = World::new();
    world.insert_resource(BufferUploadStaging::new(&device));
    world.insert_resource(device.clone());
    world.insert_resource(RenderQueue::new(queue));
    let mut state = bevy::ecs::system::SystemState::<FrameUploads>::new(&mut world);
    let uploads = state.get(&world).unwrap();
    let allocate = || CullStorage::new(device.wgpu_device(), 1, false);
    let mut cull = GpuCull::new(&device, GpuCullSubmission::Fixed);
    cull.install_storage(allocate());
    let writes = Rc::new(Cell::new(0));
    let count = writes.clone();
    let _hook = crate::gpu_allocation::inject(move |_, _| {
        count.set(count.get() + 1);
        count.get() == 3
    });
    let view = CullViewUniform::default();
    for phase in [Early, Late, Early, Late] {
        cull.prepare_uniform(&uploads, phase, &view).unwrap();
    }
    assert_eq!(writes.get(), 2);
    let mut changed = view;
    changed.viewport[0] = -0.0;
    assert!(cull.prepare_uniform(&uploads, Early, &changed).is_err());
    cull.prepare_uniform(&uploads, Early, &view).unwrap();
    cull.prepare_uniform(&uploads, Late, &view).unwrap();
    assert_eq!(writes.get(), 4);
    cull.prepare_uniform(&uploads, Early, &changed).unwrap();
    cull.prepare_uniform(&uploads, Early, &changed).unwrap();
    assert_eq!(writes.get(), 5);
    cull.install_storage(allocate());
    cull.prepare_uniform(&uploads, Early, &changed).unwrap();
    assert_eq!(writes.get(), 6);
    let stats = world.resource::<BufferUploadStaging>().stats();
    // The injected failure is reported after its write, so the retry must overwrite it.
    assert_eq!(stats.staged_writes, writes.get());
    assert_eq!(stats.fallback_writes, 0);
}

/// The first consumer in the frame encoder sees the new table without a queue transfer.
#[test]
fn cull_table_stages_once_before_the_first_consumer() {
    use crate::upload_staging::BufferUploadStaging;
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let mut world = World::new();
    world.insert_resource(BufferUploadStaging::new(&device));
    world.insert_resource(device.clone());
    world.insert_resource(RenderQueue::new(queue));
    let mut state = bevy::ecs::system::SystemState::<FrameUploads>::new(&mut world);
    let uploads = state.get(&world).unwrap();
    let staging = world.resource::<BufferUploadStaging>();
    let mut cull = GpuCull::new(&device, GpuCullSubmission::Fixed);
    let tint = ChunkBiomeTintIdentity::default();
    let hidden = HashSet::new();
    cull.table.set_tint(tint, &hidden);
    let record = CullRecord::new(&super::super::model::CullRecordSource {
        origin: [16, -32, 48],
        cube: 0..1,
        ..default()
    })
    .unwrap();
    cull.table
        .update(Entity::PLACEHOLDER, 0, tint, record, &hidden);
    upload_records(&mut cull, &uploads).unwrap();
    let first = staging.stats();
    assert_eq!(first.staged_writes, 2);
    assert_eq!(first.fallback_writes, 0);
    cull.table
        .update(Entity::PLACEHOLDER, 0, tint, record, &hidden);
    upload_records(&mut cull, &uploads).unwrap();
    assert_eq!(staging.stats(), first);

    let storage = cull.storage.as_ref().unwrap();
    let bytes = std::mem::size_of::<CullRecord>() as u64;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("cull table first consumer"),
        size: bytes + 4,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    staging.encode_pending(&mut encoder);
    encoder.copy_buffer_to_buffer(&storage.records, 0, &readback, 0, bytes);
    encoder.copy_buffer_to_buffer(&storage.enabled, 0, &readback, bytes, 4);
    encoder.map_buffer_on_submit(&readback, wgpu::MapMode::Read, .., |result| result.unwrap());
    uploads.queue.submit([encoder.finish()]);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = readback.slice(..).get_mapped_range().unwrap();
    assert_eq!(&data[..bytes as usize], bytemuck::bytes_of(&record));
    assert_eq!(
        &data[bytes as usize..],
        bytemuck::bytes_of(&cull.table.enabled()[0])
    );
}
