use super::*;

impl FarTerrainGpu {
    /// Reads each resident tile's GPU ranges and the uploaded mask in a stable key order.
    pub(crate) fn publication_snapshot(
        &self,
        device: &RenderDevice,
        queue: &RenderQueue,
    ) -> Vec<Vec<u8>> {
        let read = crate::render_test_support::read_buffer;
        let mut residents = self.resident.iter().collect::<Vec<_>>();
        residents.sort_unstable_by_key(|(key, _)| **key);
        let mut bytes = Vec::new();
        for (_, resident) in residents {
            bytes.push(read(
                device,
                queue,
                &self.quads,
                u64::from(resident.quads.start) * QUAD_BYTES,
                resident.quads.len() as u64 * QUAD_BYTES,
            ));
            bytes.push(read(
                device,
                queue,
                &self.records,
                u64::from(resident.slot) * TILE_RECORD_BYTES,
                TILE_RECORD_BYTES,
            ));
            bytes.push(crate::render_test_support::read_rgba8_layer(
                device,
                queue,
                &self.colours,
                resident.slot,
            ));
        }
        bytes.push(read(device, queue, &self.mask, 0, self.mask_words * 4));
        bytes
    }
}

use render_scene::runtime_profile_uploads::measure;

/// Creates a validation GPU without requiring a hardware adapter.
fn device() -> (RenderDevice, RenderQueue) {
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    (RenderDevice::from(device), RenderQueue::new(queue))
}

/// Supplies distinct immutable tiles with predictable upload sizes.
fn tiles(count: usize) -> Vec<Arc<TileMesh>> {
    (0..count)
        .map(|index| {
            Arc::new(TileMesh {
                coverage: far_terrain::TileCoverage::Complete,
                key: TileKey {
                    level: 0,
                    x: index as i32,
                    z: 0,
                },
                revision: index as u64 + 1,
                quads: vec![[index as u32, 64]; 1].into_boxed_slice(),
                translucent: 0,
                colours: vec![index as u8; TILE_CELLS * TILE_CELLS * 4].into_boxed_slice(),
                min_y: 0,
                max_y: 64,
            })
        })
        .collect()
}

/// Completes bounded preparation before testing a capacity crossing.
fn populate(
    gpu: &mut FarTerrainGpu,
    device: &RenderDevice,
    queue: &RenderQueue,
    tiles: &[Arc<TileMesh>],
) {
    for _ in 0..=tiles.len() {
        gpu.apply_tiles(device, queue, tiles);
        if gpu.resident.len() == tiles.len() {
            return;
        }
    }
    panic!("far tile preparation did not converge");
}

#[test]
fn quad_growth_does_not_reupload_resident_tiles() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let tiles = tiles(256);
    populate(&mut gpu, &device, &queue, &tiles);
    let records = gpu.records.id();
    let colours = gpu.colours.id();
    let quads = gpu.quads.id();
    let (_, uploads) = measure(|| gpu.allocate_quads(&device, &queue, 1).unwrap());
    eprintln!("quad growth: writes={}, bytes={}", uploads.0, uploads.1);
    assert_ne!(gpu.quads.id(), quads);
    assert_eq!(gpu.records.id(), records);
    assert_eq!(gpu.colours.id(), colours);
    assert_eq!(uploads, (0, 0));
}

#[test]
fn slot_growth_does_not_reupload_resident_tiles() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let tiles = tiles(64);
    populate(&mut gpu, &device, &queue, &tiles);
    let quads = gpu.quads.id();
    let records = gpu.records.id();
    let colours = gpu.colours.id();
    let (_, uploads) = measure(|| gpu.allocate_slot(&device, &queue).unwrap());
    eprintln!("slot growth: writes={}, bytes={}", uploads.0, uploads.1);
    assert_eq!(gpu.quads.id(), quads);
    assert_ne!(gpu.records.id(), records);
    assert_ne!(gpu.colours.id(), colours);
    assert_eq!(uploads, (0, 0));
}

#[test]
fn a_burst_reserves_once_and_continues_on_unchanged_frames() {
    use bevy::prelude::{Schedule, World};
    let (device, queue) = device();
    let mut world = World::new();
    world.insert_resource(FarTerrainGpu::new(&device));
    world.insert_resource(device);
    world.insert_resource(queue);
    let tiles: Arc<[Arc<TileMesh>]> = tiles(UPLOAD_TILES_PER_FRAME * 3 + 1).into();
    world.insert_resource(FarTerrainScene {
        tiles: tiles.clone(),
        ..Default::default()
    });
    let mut schedule = Schedule::default();
    schedule.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
    schedule.add_systems(prepare_far_terrain);
    schedule.run(&mut world);
    let gpu = world.resource::<FarTerrainGpu>();
    assert_eq!(gpu.resident.len(), UPLOAD_TILES_PER_FRAME);
    assert!(gpu.slots as usize >= tiles.len());
    assert!(gpu.quad_capacity as usize >= tiles.len());
    assert!(gpu.applied_tiles.is_none());
    let resources = (gpu.quads.id(), gpu.records.id(), gpu.colours.id());
    for _ in 0..3 {
        schedule.run(&mut world);
    }
    let gpu = world.resource::<FarTerrainGpu>();
    assert_eq!(gpu.resident.len(), tiles.len());
    assert!(Arc::ptr_eq(gpu.applied_tiles.as_ref().unwrap(), &tiles));
    assert_eq!(
        (gpu.quads.id(), gpu.records.id(), gpu.colours.id()),
        resources
    );
    world.clear_trackers();
    let (_, writes) = measure(|| schedule.run(&mut world));
    assert_eq!(writes, (0, 0));
    assert!(!world.is_resource_changed::<FarTerrainGpu>());
    world
        .resource_mut::<FarTerrainGpu>()
        .invalidate_publication();
    schedule.run(&mut world);
    assert_eq!(
        world.resource::<FarTerrainGpu>().resident.len(),
        UPLOAD_TILES_PER_FRAME
    );
}

/// An empty scene (far terrain off, or a shader pack drawing the world) gives back the grown
/// quads, records and colour layers.
#[test]
fn an_empty_scene_releases_grown_storage() {
    use bevy::{ecs::system::RunSystemOnce, prelude::World};
    let (device, queue) = device();
    let mut world = World::new();
    world.insert_resource(FarTerrainGpu::new(&device));
    world.insert_resource(device);
    world.insert_resource(queue);
    let tiles: Arc<[Arc<TileMesh>]> = tiles(UPLOAD_TILES_PER_FRAME).into();
    world.insert_resource(FarTerrainScene {
        tiles,
        ..Default::default()
    });
    world.run_system_once(prepare_far_terrain).unwrap();
    let gpu = world.resource::<FarTerrainGpu>();
    assert!(gpu.slots > 1 && gpu.quad_capacity > 1);
    world.insert_resource(FarTerrainScene::default());
    world.run_system_once(prepare_far_terrain).unwrap();
    let gpu = world.resource::<FarTerrainGpu>();
    assert!(gpu.resident.is_empty() && gpu.draws.is_empty());
    assert_eq!((gpu.slots, gpu.quad_capacity), (1, 1));
    assert_eq!(
        (
            gpu.quads.size(),
            gpu.records.size(),
            gpu.colours.depth_or_array_layers()
        ),
        (QUAD_BYTES, TILE_RECORD_BYTES, 1)
    );
}

#[test]
fn upload_bytes_are_bounded_and_an_oversized_first_tile_can_progress() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let mut tiles = tiles(3);
    for mesh in &mut tiles {
        Arc::get_mut(mesh).unwrap().quads =
            vec![[0; 2]; (UPLOAD_BYTES_PER_FRAME / QUAD_BYTES / 2) as usize].into_boxed_slice();
    }
    let (complete, (_, bytes)) = measure(|| gpu.apply_tiles(&device, &queue, &tiles));
    assert!(!complete);
    assert_eq!(gpu.resident.len(), 1);
    assert!(bytes <= UPLOAD_BYTES_PER_FRAME);
    Arc::get_mut(&mut tiles[1]).unwrap().quads =
        vec![[0; 2]; (UPLOAD_BYTES_PER_FRAME / QUAD_BYTES + 1) as usize].into_boxed_slice();
    let (complete, (_, bytes)) = measure(|| gpu.apply_tiles(&device, &queue, &tiles));
    assert!(!complete);
    assert_eq!(gpu.resident.len(), 2);
    assert!(bytes > UPLOAD_BYTES_PER_FRAME);
    assert!(gpu.apply_tiles(&device, &queue, &tiles));
}

#[test]
fn deferred_revisions_keep_the_uploaded_geometry_and_bounds() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let original = tiles(UPLOAD_TILES_PER_FRAME + 1);
    populate(&mut gpu, &device, &queue, &original);
    let mut changed = tiles(original.len());
    for mesh in &mut changed {
        let mesh = Arc::get_mut(mesh).unwrap();
        mesh.revision += 100;
        mesh.min_y = -64;
        mesh.max_y = 128;
    }
    assert!(!gpu.apply_tiles(&device, &queue, &changed));
    assert_eq!(gpu.draws.len(), original.len());
    let last = original.last().unwrap();
    assert!(Arc::ptr_eq(&gpu.resident[&last.key].mesh, last));
    assert_eq!(gpu.draws.last().unwrap().bounds, tile_bounds(last));
    assert!(gpu.apply_tiles(&device, &queue, &changed));
    assert!(Arc::ptr_eq(
        &gpu.resident[&last.key].mesh,
        changed.last().unwrap()
    ));
}

#[test]
fn a_new_scene_discards_obsolete_pending_tiles() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let original = tiles(UPLOAD_TILES_PER_FRAME + 1);
    assert!(!gpu.apply_tiles(&device, &queue, &original));
    assert!(gpu.apply_tiles(&device, &queue, &original[..1]));
    assert_eq!(gpu.resident.len(), 1);
    assert!(gpu.resident.contains_key(&original[0].key));
    assert_eq!(gpu.draws.len(), 1);
}

#[test]
fn returning_to_an_earlier_scene_restores_partially_replaced_tiles() {
    use bevy::{ecs::system::RunSystemOnce, prelude::World};
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let original: Arc<[Arc<TileMesh>]> = tiles(UPLOAD_TILES_PER_FRAME + 1).into();
    populate(&mut gpu, &device, &queue, &original);
    gpu.applied_tiles = Some(original.clone());
    let mut changed = tiles(original.len());
    for mesh in &mut changed {
        Arc::get_mut(mesh).unwrap().revision += 100;
    }
    let mut world = World::new();
    world.insert_resource(gpu);
    world.insert_resource(device);
    world.insert_resource(queue);
    world.insert_resource(FarTerrainScene {
        tiles: changed.into(),
        ..Default::default()
    });
    world.run_system_once(prepare_far_terrain).unwrap();
    assert!(world.resource::<FarTerrainGpu>().applied_tiles.is_none());
    world.resource_mut::<FarTerrainScene>().tiles = original.clone();
    for _ in 0..2 {
        world.run_system_once(prepare_far_terrain).unwrap();
    }
    let gpu = world.resource::<FarTerrainGpu>();
    for mesh in &*original {
        assert!(Arc::ptr_eq(&gpu.resident[&mesh.key].mesh, mesh));
    }
}

#[test]
fn finer_tiles_evict_coarser_residents_at_the_device_limit() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let limit = device.limits().max_texture_array_layers as usize;
    let mut coarse = tiles(limit);
    for mesh in &mut coarse {
        Arc::get_mut(mesh).unwrap().key.level = 2;
    }
    populate(&mut gpu, &device, &queue, &coarse);
    let mut desired = coarse.clone();
    desired.push(tiles(1).pop().unwrap());
    assert!(gpu.apply_tiles(&device, &queue, &desired));
    assert_eq!(gpu.resident.len(), limit);
    assert!(gpu.resident.contains_key(&desired.last().unwrap().key));
    assert!(!gpu.resident.contains_key(&coarse.last().unwrap().key));
}

/// Failed preallocation preserves draws and eviction, and waits for a release before retrying.
#[test]
fn failed_preallocation_keeps_draws_and_backs_off_until_tiles_are_released() {
    for site in ["far terrain tile slots", "far terrain quads"] {
        let (device, queue) = device();
        let failures = crate::gpu_allocation::FailureFlag::new(&device);
        let mut gpu = FarTerrainGpu::new(&device);
        let mut coarse = tiles(4);
        for mesh in &mut coarse {
            Arc::get_mut(mesh).unwrap().key.level = 2;
        }
        populate(&mut gpu, &device, &queue, &coarse);
        let quads = gpu.quads.id();
        let slots = (gpu.records.id(), gpu.colours.id());
        let fine = tiles(1).pop().unwrap();
        let mut desired = coarse.clone();
        desired.push(Arc::clone(&fine));
        let attempts = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = attempts.clone();
        let slot_capacity = gpu.slots;
        let quad_capacity = gpu.quad_capacity;
        let _failure = crate::gpu_allocation::inject(move |label, bytes| {
            let oversized = label == site
                && match label {
                    "far terrain tile slots" => {
                        bytes > u64::from(slot_capacity) * (TILE_RECORD_BYTES + TILE_LAYER_BYTES)
                    }
                    "far terrain quads" => bytes > u64::from(quad_capacity) * QUAD_BYTES,
                    _ => false,
                };
            if oversized {
                observed.set(observed.get() + 1);
            }
            oversized
        });
        gpu.apply_tiles(&device, &queue, &desired);
        assert!(!failures.failed(), "optional growth invalidated terrain");
        assert!(
            gpu.current(&fine),
            "retained slots must still admit finer tiles"
        );
        assert_eq!(gpu.draws.len(), coarse.len());
        assert_eq!(gpu.quads.id(), quads);
        if site == "far terrain tile slots" {
            assert_eq!((gpu.records.id(), gpu.colours.id()), slots);
        }
        let failed_attempts = attempts.get();
        assert!(failed_attempts > 0);
        for _ in 0..3 {
            gpu.apply_tiles(&device, &queue, &desired);
        }
        assert_eq!(
            attempts.get(),
            failed_attempts,
            "growth retried without a release"
        );
        gpu.apply_tiles(&device, &queue, &[fine]);
        gpu.apply_tiles(&device, &queue, &desired);
        assert!(
            attempts.get() > failed_attempts,
            "a release must permit another attempt"
        );
        assert!(!failures.failed());
    }
}

/// Requests a headless adapter for checking real copies rather than no-op resource identities.
fn copy_device() -> Option<(RenderDevice, RenderQueue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let Ok(adapter) = bevy::tasks::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("missing fixture: headless GPU adapter for far-terrain copy readback");
        return None;
    };
    let (device, queue) = bevy::tasks::block_on(adapter.request_device(&Default::default()))
        .expect("far-terrain copy device");
    Some((RenderDevice::from(device), RenderQueue::new(queue)))
}

#[test]
fn growth_preserves_gpu_bytes_and_orders_replacement_writes_after_copies() {
    let Some((device, queue)) = copy_device() else {
        return;
    };
    let mut gpu = FarTerrainGpu::new(&device);
    let mut desired = tiles(3);
    desired.remove(0);
    assert!(gpu.apply_tiles(&device, &queue, &desired[..1]));
    // The first tile's writes are still queued when both resources grow.
    assert!(gpu.apply_tiles(&device, &queue, &desired));
    assert_gpu_bytes(&gpu, &device, &queue);

    let first = &desired[0];
    desired[0] = Arc::new(TileMesh {
        coverage: far_terrain::TileCoverage::Complete,
        key: first.key,
        revision: first.revision + 100,
        quads: vec![[99, 88]; 3].into_boxed_slice(),
        translucent: 0,
        colours: vec![77; first.colours.len()].into_boxed_slice(),
        min_y: 0,
        max_y: 88,
    });
    desired.extend(tiles(6).into_iter().skip(3));
    // Slot and quad growth now precede a replacement upload in the same batch.
    assert!(gpu.apply_tiles(&device, &queue, &desired));
    assert_gpu_bytes(&gpu, &device, &queue);
}

/// The table after each immutable layer stays in bounds at every level and across row breaks.
#[test]
fn fading_preserves_rgb_and_writes_each_column_in_order() {
    use far_terrain::{HANDOFF_DIRECTION_SHIFT, HANDOFF_NEAR, HANDOFF_STEPS};

    let Some((device, queue)) = copy_device() else {
        return;
    };
    let mut gpu = FarTerrainGpu::new(&device);
    let keys = (0..LEVEL_COUNT).map(|level| TileKey { level, x: 2, z: -1 });
    let tiles = super::coverage_tests::meshes(keys);
    populate(&mut gpu, &device, &queue, &tiles);
    for step in [0, 3, 11] {
        let columns = tiles.iter().flat_map(|mesh| {
            mesh.key.columns().enumerate().map(move |(index, column)| {
                let code = (index as u32 + step) % HANDOFF_STEPS;
                (column, (HANDOFF_NEAR << HANDOFF_DIRECTION_SHIFT) | code)
            })
        });
        gpu.publish_handoffs(&device, &queue, columns, Duration::ZERO);
        assert_gpu_bytes(&gpu, &device, &queue);
    }
}

/// Reads every resident payload back through copies and compares it with the uploaded revision.
fn assert_gpu_bytes(gpu: &FarTerrainGpu, device: &RenderDevice, queue: &RenderQueue) {
    let records_offset = gpu.quads.size();
    let colours_offset = (records_offset + gpu.records.size())
        .next_multiple_of(u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));
    let colour_bytes = TILE_LAYER_BYTES;
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("far terrain copy readback"),
        size: colours_offset + u64::from(gpu.slots) * colour_bytes,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(&gpu.quads, 0, &readback, 0, gpu.quads.size());
    encoder.copy_buffer_to_buffer(
        &gpu.records,
        0,
        &readback,
        records_offset,
        gpu.records.size(),
    );
    encoder.copy_texture_to_buffer(
        gpu.colours.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: TexelCopyBufferLayout {
                offset: colours_offset,
                bytes_per_row: Some(TILE_CELLS as u32 * 4),
                rows_per_image: Some(TILE_LAYER_ROWS as u32),
            },
        },
        gpu.colours.size(),
    );
    queue.submit([encoder.finish()]);
    let (send, receive) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            send.send(result).unwrap()
        });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    receive.recv().unwrap().unwrap();
    let data = readback.slice(..).get_mapped_range().unwrap();
    for resident in gpu.resident.values() {
        let mesh = &resident.mesh;
        let offset = resident.quads.start as usize * QUAD_BYTES as usize;
        assert_eq!(
            &data[offset..offset + mesh.quads.len() * QUAD_BYTES as usize],
            bytemuck::cast_slice::<_, u8>(&mesh.quads)
        );
        let offset = (records_offset + u64::from(resident.slot) * TILE_RECORD_BYTES) as usize;
        let [x, z] = mesh.key.origin();
        let record = [x as u32, z as u32, u32::from(mesh.key.level), 0];
        assert_eq!(
            &data[offset..offset + TILE_RECORD_BYTES as usize],
            bytemuck::cast_slice::<_, u8>(&record)
        );
        let offset = (colours_offset + u64::from(resident.slot) * colour_bytes) as usize;
        assert_eq!(
            &data[offset..offset + mesh.colours.len()],
            mesh.colours.as_ref()
        );
        if !resident.settled {
            let codes = offset + TILE_CELLS * TILE_CELLS * 4;
            assert_eq!(
                &data[codes..codes + resident.presentation.len()],
                &resident.presentation
            );
        }
    }
    drop(data);
    readback.unmap();
}

/// A view that drew before far terrain was released drops the bind group holding the old storage.
#[test]
fn releasing_a_drawn_view_drops_its_bind_group() {
    let (device, _) = device();
    let gpu = FarTerrainGpu::new(&device);
    let layout = device.create_bind_group_layout("far terrain test layout", &[]);
    let key = BindGroupKey {
        view_uniforms: gpu.mask.id(),
        quads: gpu.quads.id(),
        records: gpu.records.id(),
        colours: gpu.colours_view.id(),
        mask: gpu.mask.id(),
    };
    let mut view = FarTerrainView {
        solid: FarBatch::new(CachedRenderPipelineId::INVALID),
        steady: FarBatch::new(CachedRenderPipelineId::INVALID),
        handoff: FarBatch::new(CachedRenderPipelineId::INVALID),
        translucent: FarBatch::new(CachedRenderPipelineId::INVALID),
        gamma: true,
        bind_group: Some((
            key,
            device.create_bind_group("far terrain test", &layout, &[]),
        )),
    };
    view.release();
    assert!(view.bind_group.is_none() && view.is_empty());
}

/// Quad, slot and mask growth that runs out of memory keeps the old storage and retries.
#[test]
fn growth_without_memory_keeps_storage_and_retries() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let tiles = tiles(4);
    populate(&mut gpu, &device, &queue, &tiles);
    let (quads, records, colours) = (gpu.quads.id(), gpu.records.id(), gpu.colours.id());
    let (quad_capacity, slots) = (gpu.quad_capacity, gpu.slots);
    {
        let _failure = crate::gpu_allocation::inject(|label, _| label.starts_with("far terrain"));
        assert!(!gpu.grow_quads(&device, &queue, quad_capacity + 1, Requirement::Required));
        gpu.grow_slots(&device, &queue, slots + 1);
        let mask = NearMask::around([0, 0], 32, 8, []);
        assert!(gpu.apply_mask(&device, &queue, &mask).is_err());
    }
    assert_eq!(
        (gpu.quads.id(), gpu.records.id(), gpu.colours.id()),
        (quads, records, colours)
    );
    assert_eq!((gpu.quad_capacity, gpu.slots), (quad_capacity, slots));
    assert_eq!(gpu.mask_words, MASK_HEADER_WORDS as u64);
    assert!(gpu.grow_quads(&device, &queue, quad_capacity + 1, Requirement::Required));
    assert!(gpu.quad_capacity > quad_capacity);
    gpu.invalidate_publication();
    gpu.grow_slots(&device, &queue, slots + 1);
    assert!(gpu.slots > slots);
}

/// Supplies a complete tile large enough to cross a selected quad-buffer capacity.
fn tile_with_quads(x: i32, quads: usize) -> Arc<TileMesh> {
    Arc::new(TileMesh {
        coverage: far_terrain::TileCoverage::Complete,
        key: TileKey { level: 0, x, z: 0 },
        revision: 1,
        quads: vec![[0, 64]; quads].into_boxed_slice(),
        translucent: 0,
        colours: vec![0; TILE_CELLS * TILE_CELLS * 4].into_boxed_slice(),
        min_y: 0,
        max_y: 64,
    })
}

/// Making room for a finer tile must not retire residents or hand out a range the quad
/// buffer cannot hold when it cannot grow; uploading past it would be a validation error.
#[test]
fn eviction_without_memory_to_grow_keeps_every_resident() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let old = tiles(4);
    populate(&mut gpu, &device, &queue, &old);
    let quad_capacity = gpu.quad_capacity;
    let mut scene = vec![tile_with_quads(-1, quad_capacity as usize * 2)];
    scene.extend(old.iter().cloned());
    {
        let _failure = crate::gpu_allocation::inject(|label, _| label.starts_with("far terrain"));
        gpu.apply_tiles(&device, &queue, &scene);
    }
    assert_eq!(gpu.quad_capacity, quad_capacity);
    assert!(old.iter().all(|mesh| gpu.resident.contains_key(&mesh.key)));
    assert!(!gpu.resident.contains_key(&scene[0].key));
    for _ in 0..=scene.len() {
        gpu.apply_tiles(&device, &queue, &scene);
    }
    assert!(gpu.resident.contains_key(&scene[0].key));
}

/// A failed fresh allocation invalidates terrain and leaves valid storage for a full retry.
#[test]
fn a_failed_tile_allocation_invalidates_terrain_for_a_full_retry() {
    let (device, queue) = device();
    let failures = crate::gpu_allocation::FailureFlag::new(&device);
    let mut gpu = FarTerrainGpu::new(&device);
    let scene = [tile_with_quads(0, 4)];
    {
        let _failure = crate::gpu_allocation::inject(|label, _| label.starts_with("far terrain"));
        gpu.apply_tiles(&device, &queue, &scene);
    }
    assert!(failures.failed());
    assert!(gpu.resident.is_empty());
    assert!(failures.take());
    gpu.invalidate_publication();
    assert!(gpu.apply_tiles(&device, &queue, &scene));
    assert!(gpu.resident.contains_key(&scene[0].key));
}

#[test]
fn failed_tile_uploads_return_slots_and_quads_during_backoff() {
    for previous_quads in [None, Some(4), Some(1)] {
        let (device, queue) = device();
        let failures = crate::gpu_allocation::FailureFlag::new(&device);
        let mut gpu = FarTerrainGpu::new(&device);
        if let Some(count) = previous_quads {
            populate(&mut gpu, &device, &queue, &[tile_with_quads(0, count)]);
        }
        let mut mesh = tile_with_quads(0, if previous_quads == Some(1) { 4 } else { 1 });
        Arc::get_mut(&mut mesh).unwrap().revision += 1;
        let scene = [mesh];
        let _failure = crate::gpu_allocation::inject(|label, _| label == "far terrain tile upload");
        assert!(!gpu.apply_tiles(&device, &queue, &scene));
        assert!(failures.failed());
        let storage = (gpu.quads.id(), gpu.records.id(), gpu.colours.id());
        for _ in 0..6 {
            assert!(gpu.resident.is_empty());
            assert_eq!(gpu.ranges.end(), 0, "failed upload still owns quads");
            let free: HashSet<_> = gpu.free_slots.iter().copied().collect();
            assert_eq!(free.len(), gpu.slots as usize);
            assert_eq!(free.len(), gpu.free_slots.len(), "slot returned twice");
            assert!(!gpu.apply_tiles(&device, &queue, &scene));
            assert_eq!(
                (gpu.quads.id(), gpu.records.id(), gpu.colours.id()),
                storage
            );
        }
    }
}

#[test]
fn failed_replacement_keeps_the_stale_draw_out_of_the_solid_batch() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    populate(&mut gpu, &device, &queue, &tiles(2));
    let mut replacement = tiles(2);
    Arc::get_mut(&mut replacement[0]).unwrap().revision += 1;
    let _failure = crate::gpu_allocation::inject(|label, _| label == "far terrain tile upload");
    assert!(!gpu.apply_tiles(&device, &queue, &replacement));
    assert!(!gpu.resident.contains_key(&replacement[0].key));

    let mut steady = gpu.draws.clone();
    let mut solid = Vec::new();
    gpu.split_solid(&mut steady, &mut solid, Vec3::ZERO);
    assert_eq!(steady.len(), 1);
    assert_eq!(steady[0].key, replacement[0].key);
    assert_eq!(solid.len(), 1);
    assert_eq!(solid[0].key, replacement[1].key);
}

/// A mask the device has no memory for is not acknowledged, so publication retries it.
#[test]
fn a_mask_without_memory_is_not_acknowledged() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let mask = Arc::new(NearMask::around([0, 0], 32, 8, []));
    {
        let _failure = crate::gpu_allocation::inject(|label, _| label.starts_with("far terrain"));
        assert!(!gpu.publish_mask(&device, &queue, Arc::clone(&mask)));
    }
    assert!(gpu.applied_mask.is_none());
    assert!(gpu.publish_mask(&device, &queue, Arc::clone(&mask)));
    assert!(gpu.applied_mask.is_some());
}

/// Translucent quads share their tile's allocation, so the tier's ceiling covers both layers,
/// and each layer draws only its own.
#[test]
fn both_layers_of_a_tile_share_its_allocation() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let mut wet = tile_with_quads(0, 5);
    Arc::get_mut(&mut wet).unwrap().translucent = 2;
    let scene = [wet, tile_with_quads(1, 3)];
    populate(&mut gpu, &device, &queue, &scene);
    assert_eq!(gpu.ranges.end(), 8);
    for (draw, mesh) in gpu.draws.iter().zip(&scene) {
        let resident = &gpu.resident[&mesh.key];
        assert_eq!(resident.quads.len(), mesh.quads.len());
        assert_eq!(draw.quads.start, resident.quads.start);
        assert_eq!(draw.quads.end, draw.translucent.start);
        assert_eq!(draw.translucent.end, resident.quads.end);
        assert_eq!(draw.translucent.len(), mesh.translucent as usize);
    }
}

/// Only tiles with water, ice or glass reach the translucent pass, farthest first, so a dry view
/// has no such pass.
#[test]
fn translucent_tiles_draw_farthest_first() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let scene: Vec<_> = (0..4)
        .map(|x| {
            let mut mesh = tile_with_quads(x, 2);
            Arc::get_mut(&mut mesh).unwrap().translucent = u32::from(x != 1);
            mesh
        })
        .collect();
    populate(&mut gpu, &device, &queue, &scene);
    for (camera, expected) in [(-500.0, [3, 2, 0]), (500.0, [0, 2, 3])] {
        let mut translucent = Vec::new();
        FarTerrainGpu::batch_translucent(
            gpu.draws.iter(),
            Vec3::new(camera, 80.0, 32.0),
            &mut translucent,
        );
        let order: Vec<_> = translucent.iter().map(|draw| draw.key.x).collect();
        assert_eq!(order, expected);
    }
    let dry = gpu.draws.iter().filter(|draw| draw.key.x == 1);
    let mut translucent = Vec::new();
    FarTerrainGpu::batch_translucent(dry, Vec3::ZERO, &mut translucent);
    assert!(translucent.is_empty());
}

/// A fine retained fallback, listed after the selected tiles, still outranks coarse ones.
#[test]
fn finer_tiles_rank_first_wherever_they_are_listed() {
    let key = |level, x| TileKey { level, x, z: 0 };
    let order: Vec<usize> = upload_order([key(0, 0), key(2, 1), key(0, 5)].into_iter())
        .into_iter()
        .map(|(index, _)| index)
        .collect();
    assert_eq!(order, [0, 2, 1]);
}

#[test]
fn repeated_apply_tiles_protect_coverage_and_eviction_reuse_scratch_buffers() {
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits {
            max_texture_array_layers: 8,
            max_storage_buffer_binding_size: 16 * QUAD_BYTES,
            ..Default::default()
        },
        ..Default::default()
    });
    let (device, queue) = (RenderDevice::from(device), RenderQueue::new(queue));
    let mut gpu = FarTerrainGpu::new(&device);
    let coarse: Vec<_> = (0..8)
        .map(|x| {
            let mut mesh = tile_with_quads(x, 2);
            Arc::get_mut(&mut mesh).unwrap().key.level = 2;
            mesh
        })
        .collect();
    populate(&mut gpu, &device, &queue, &coarse);
    let protected: Vec<_> = coarse
        .iter()
        .map(|mesh| mesh.key.columns().next().unwrap())
        .collect();
    gpu.protect_coverage(protected.iter().copied());
    gpu.protect_coverage(protected.iter().copied());
    let (_, protect_allocs) = test_alloc::count(|| {
        gpu.protect_coverage(protected.iter().copied());
    });
    assert_eq!(protect_allocs, 0);

    // Warm up `apply_tiles` and `update_coverage` with an unchanged batch, then verify 0 allocs.
    assert!(gpu.apply_tiles(&device, &queue, &coarse));
    let (complete, apply_allocs) = test_alloc::count(|| gpu.apply_tiles(&device, &queue, &coarse));
    assert!(complete);
    assert_eq!(apply_allocs, 0);

    // Clear protection so every coarse tile enters `allocate_tile`'s candidate list, then
    // warm up and verify repeated failed eviction retries allocate nothing.
    gpu.protect_coverage(std::iter::empty());
    let oversized = tile_with_quads(-1, gpu.ceiling(&device).quads as usize + 1);
    let mut with_oversized = coarse.clone();
    with_oversized.push(Arc::clone(&oversized));
    gpu.apply_tiles(&device, &queue, &with_oversized);
    assert!(!gpu.current(&oversized));
    let (_, retry_allocs) = test_alloc::count(|| gpu.apply_tiles(&device, &queue, &with_oversized));
    assert_eq!(retry_allocs, 0);

    // A fitting fine tile evicts a coarse resident via `allocate_tile` without heap allocations.
    let fine = tile_with_quads(-1, 2);
    let (evicted, evict_allocs) =
        test_alloc::count(|| gpu.allocate_tile(&device, &queue, &fine, &with_oversized, (0, 0)));
    assert!(evicted.is_some());
    assert_eq!(evict_allocs, 0);
}

/// GPU bytes of the tile storage currently held.
fn storage_bytes(gpu: &FarTerrainGpu) -> u64 {
    gpu.quads.size()
        + gpu.records.size()
        + u64::from(gpu.colours.depth_or_array_layers()) * TILE_LAYER_BYTES
}

/// However much the scene asks for, storage stops at the tier's ceiling with the finest tiles
/// kept, and moving to a lower tier drops what no longer fits.
#[test]
fn storage_never_passes_the_tier_ceiling() {
    use bevy::{ecs::system::RunSystemOnce, prelude::World};
    let (device, queue) = device();
    let mut world = World::new();
    world.insert_resource(FarTerrainGpu::new(&device));
    world.insert_resource(device);
    world.insert_resource(queue);
    let mut scene = tiles(48);
    for mesh in &mut scene[16..] {
        Arc::get_mut(mesh).unwrap().key.level = 2;
    }
    let scene: Arc<[Arc<TileMesh>]> = scene.into();
    let residency = FarTerrainResidency::default();
    for capacity in [
        FarTerrainCapacity {
            slots: 32,
            quads: 1024,
        },
        FarTerrainCapacity {
            slots: 1024,
            quads: 24,
        },
        FarTerrainCapacity {
            slots: 16,
            quads: 16,
        },
    ] {
        let ceiling = u64::from(capacity.slots) * (TILE_RECORD_BYTES + TILE_LAYER_BYTES)
            + u64::from(capacity.quads) * QUAD_BYTES;
        world.insert_resource(FarTerrainScene {
            tiles: scene.clone(),
            capacity,
            residency: residency.clone(),
            ..Default::default()
        });
        for _ in 0..scene.len() {
            world.run_system_once(prepare_far_terrain).unwrap();
            let gpu = world.resource::<FarTerrainGpu>();
            assert!(storage_bytes(gpu) <= ceiling, "{capacity:?} was passed");
        }
        let gpu = world.resource::<FarTerrainGpu>();
        assert_eq!(
            gpu.resident.len() as u32,
            capacity.slots.min(capacity.quads)
        );
        assert!(
            scene[..16]
                .iter()
                .all(|mesh| gpu.resident[&mesh.key].visible),
            "the finest tiles stay drawn"
        );
    }
}

#[test]
fn tile_growth_reuses_the_tail_before_collecting_evictions() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let old = tiles(4);
    populate(&mut gpu, &device, &queue, &old);
    assert!(gpu.grow_quads(&device, &queue, 16, Requirement::Optional));
    let tile = tile_with_quads(3, 12);
    let slot = gpu.resident[&tile.key].slot;
    let before = gpu.resident[&old[2].key].quads.clone();
    assert_eq!(gpu.scratch.candidates.capacity(), 0);
    let (claim, allocations) =
        test_alloc::count(|| gpu.allocate_tile(&device, &queue, &tile, &old, (0, 3)));
    assert_eq!(claim, Some((slot, 3..15)));
    assert_eq!(allocations, 0, "no eviction list for a fitting replacement");
    assert_eq!(gpu.resident[&old[2].key].quads, before);
    assert_eq!(gpu.ranges.end(), 15);
}

#[test]
fn failed_tile_growth_keeps_the_old_range_until_an_eviction_fits() {
    let (device, queue) = device();
    let mut gpu = FarTerrainGpu::new(&device);
    let old = tiles(4);
    populate(&mut gpu, &device, &queue, &old);
    let end = gpu.ranges.end();
    let tile = tile_with_quads(0, gpu.quad_capacity as usize);
    gpu.growth_blocked = true;
    assert!(
        gpu.allocate_tile(&device, &queue, &tile, &old, (0, 4))
            .is_none()
    );
    assert_eq!(gpu.ranges.end(), end);
    assert_eq!(gpu.resident[&tile.key].quads, 0..1);
    assert_eq!(gpu.resident.len(), old.len());
    let (_, range) = gpu
        .allocate_tile(&device, &queue, &tile, &old, (0, 0))
        .unwrap();
    assert_eq!(range, 0..gpu.quad_capacity);
    assert!(gpu.resident.is_empty());
}
