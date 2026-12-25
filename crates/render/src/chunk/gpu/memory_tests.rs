use super::*;
use crate::chunk::gpu::idle::release_idle_arena;
use crate::gpu_allocation::Requirement;
use std::sync::atomic::Ordering;

/// Creates an isolated arena on a device with the requested optional features.
fn memory_arena(features: wgpu::Features) -> (RenderDevice, RenderQueue, ChunkGpuArena) {
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor {
        required_features: features,
        ..Default::default()
    });
    let device = RenderDevice::from(device);
    let arena = ChunkGpuArena::new(&device);
    (device, RenderQueue::new(queue), arena)
}

/// Grows a quad stream through the production migration path.
fn grow_quads(arena: &mut ChunkGpuArena, device: &RenderDevice, queue: &RenderQueue) {
    let copy_bytes = arena.quad_buffer.size();
    assert!(begin_arena_migration(
        arena,
        device,
        ArenaStream::Quads,
        ArenaGrowthPlan {
            new_capacity: 64,
            gpu_copy_bytes: copy_bytes,
        },
        Requirement::Required,
    ));
    advance_arena_migration(
        arena,
        TerrainUploads {
            device,
            queue,
            staging: None,
        },
        u64::MAX,
    );
    assert!(arena.migration.is_none());
}

/// Reads GPU bytes without depending on presentation or elapsed time.
fn read_buffer(device: &RenderDevice, queue: &RenderQueue, buffer: &Buffer) -> Vec<u8> {
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("terrain memory test readback"),
        size: buffer.size(),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(buffer, 0, &readback, 0, buffer.size());
    encoder.map_buffer_on_submit(&readback, wgpu::MapMode::Read, .., |result| {
        result.expect("terrain readback maps");
    });
    queue.submit([encoder.finish()]);
    device.poll(wgpu::PollType::Poll).unwrap();
    readback.slice(..).get_mapped_range().unwrap().to_vec()
}

/// Builds a resident section through the ordinary CPU queue handoff.
fn memory_instance() -> render_scene::ChunkRenderInstance {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_plugins(ChunkRenderPlugin::new(1));
    app.world_mut()
        .resource_mut::<render_scene::ChunkRenderQueue>()
        .try_insert(
            SubChunkKey::new(0, 0, 0, 0),
            solid_test_mesh(),
            render_scene::ChunkUploadPriority::new(0.0),
        )
        .unwrap();
    app.update();
    let world = app.world_mut();
    world
        .query::<&render_scene::ChunkRenderInstance>()
        .single(world)
        .unwrap()
        .clone()
}

/// Ordinary removals drain to minimal storage, and reusing the section key uploads fresh bytes.
#[test]
fn chunk_preparation_releases_idle_storage_and_reuploads_the_same_key() {
    use bevy::ecs::system::RunSystemOnce;
    let mut app = gpu_publication::noop_gpu_publication_app(
        render_scene::ChunkUploadAcknowledgements::default(),
        ChunkGpuRemovalQueue::default(),
    );
    app.insert_resource(ChunkUploadBudget::new(8, u64::MAX));
    let instance = memory_instance();
    let entity = app.world_mut().spawn(instance.clone()).id();
    app.world_mut().run_system_once(prepare_gpu_chunks).unwrap();
    let large = app.world().resource::<ChunkGpuArena>().quad_buffer.id();
    app.world_mut()
        .entity_mut(entity)
        .remove::<render_scene::ChunkRenderInstance>();
    app.world_mut().run_system_once(prepare_gpu_chunks).unwrap();
    {
        let mut arena = app.world_mut().resource_mut::<ChunkGpuArena>();
        assert!(arena.allocations.is_empty());
        assert_eq!(arena.retired_allocations.len(), 1);
        assert_eq!(arena.quad_buffer.id(), large);
        arena.retired_allocations[0].release_epoch = Some(1);
    }
    let fence = app.world().resource::<TransparentRetirementFence>();
    assert_eq!(fence.try_reserve(), Some(1));
    assert!(fence.complete(1));
    app.world_mut().run_system_once(prepare_gpu_chunks).unwrap();
    {
        let arena = app.world().resource::<ChunkGpuArena>();
        assert_eq!(arena.quad_buffer.id(), large);
        arena
            .idle_completion
            .as_ref()
            .unwrap()
            .store(true, Ordering::Release);
    }
    app.world_mut().run_system_once(prepare_gpu_chunks).unwrap();
    assert_eq!(
        app.world().resource::<ChunkGpuArena>().quad_buffer.size(),
        PACKED_QUAD_BYTES
    );
    let replacement = app.world_mut().spawn(instance.clone()).id();
    app.world_mut().run_system_once(prepare_gpu_chunks).unwrap();
    let arena = app.world().resource::<ChunkGpuArena>();
    assert_eq!(arena.allocations[&replacement].gpu.key, instance.key);
    assert_eq!(arena.allocations[&replacement].gpu.metadata_index, 0);
    let actual = read_buffer(
        app.world().resource::<RenderDevice>(),
        app.world().resource::<RenderQueue>(),
        &arena.quad_buffer,
    );
    let words: Vec<_> = instance.cube_quads.iter().map(PackedQuad::words).collect();
    let expected: &[u8] = bytemuck::cast_slice(&words);
    assert_eq!(&actual[..expected.len()], expected);
}

/// Physical storage survives both retained references and unfinished submitted readers.
#[test]
fn idle_storage_waits_for_retirement_and_queue_completion_then_restarts_once() {
    let (device, queue, mut arena) = memory_arena(wgpu::Features::empty());
    grow_quads(&mut arena, &device, &queue);
    arena.indirect_capacity = 8;
    arena.indirect_buffer = create_indirect_buffer(&device, arena.indirect_capacity).unwrap();
    arena.transparent_slot_refs = INITIAL_TRANSPARENT_SLOT_REFS * 2;
    arena.transparent_ref_buffer = transparent_ref_buffer(&device, arena.transparent_slot_refs);
    let large = arena.quad_buffer.id();
    let retirement =
        RetiredArenaAllocation::full(Entity::PLACEHOLDER, retirement_test_allocation());
    assert!(
        arena
            .retirement_budget
            .try_reserve(1, retirement.owned_bytes())
    );
    arena.retired_allocations.push(retirement);

    release_idle_arena(&mut arena, &device, &queue, false);
    assert_eq!(arena.quad_buffer.id(), large);
    assert!(arena.idle_completion.is_none());
    arena.retired_allocations[0].release_epoch = Some(2);
    release_completed_transparent_retirements(&mut arena, 1);
    release_idle_arena(&mut arena, &device, &queue, false);
    assert_eq!(arena.quad_buffer.id(), large);

    release_completed_transparent_retirements(&mut arena, 2);
    release_idle_arena(&mut arena, &device, &queue, false);
    let completion = arena.idle_completion.as_ref().unwrap().clone();
    // Model a callback that has not run, independent of the test backend's queue.
    completion.store(false, Ordering::Release);
    release_idle_arena(&mut arena, &device, &queue, false);
    assert_eq!(arena.quad_buffer.id(), large);
    completion.store(true, Ordering::Release);
    let release_revision = arena.release_revision;
    release_idle_arena(&mut arena, &device, &queue, false);
    assert_ne!(arena.quad_buffer.id(), large);
    assert_eq!(arena.release_revision, release_revision.wrapping_add(1));
    assert_eq!(arena.quad_buffer.size(), PACKED_QUAD_BYTES);
    assert_eq!(
        arena.geometry_stream_buffer.size(),
        GEOMETRY_STREAM_WORD_BYTES
    );
    assert_eq!(arena.origin_buffer.size(), CHUNK_ORIGIN_BYTES);
    assert_eq!(
        arena.biome_buffer.size(),
        FALLBACK_BIOME_WORDS as u64 * BIOME_WORD_BYTES
    );
    assert!(arena.bind_group.is_none());
    assert!(arena.transparent_bind_group.is_none());
    assert!(arena.bind_group_buffers.is_none());
    assert_eq!(arena.indirect_buffer.size(), INDEXED_INDIRECT_BYTES);
    assert_eq!(arena.transparent_slot_refs, INITIAL_TRANSPARENT_SLOT_REFS);
    assert_eq!(arena.memory.idle_releases, 1);
    let minimal = arena.quad_buffer.id();
    release_idle_arena(&mut arena, &device, &queue, false);
    assert_eq!(
        arena.quad_buffer.id(),
        minimal,
        "idle frames do not reallocate"
    );
    assert_eq!(
        read_buffer(&device, &queue, &arena.biome_buffer),
        bytemuck::cast_slice::<_, u8>(&FALLBACK_BIOME_RECORD),
    );

    let bytes = [0x51; PACKED_QUAD_BYTES as usize];
    queue.write_buffer(&arena.quad_buffer, 0, &bytes);
    grow_quads(&mut arena, &device, &queue);
    assert_eq!(
        &read_buffer(&device, &queue, &arena.quad_buffer)[..bytes.len()],
        &bytes
    );
}

/// A minimal replacement that cannot be allocated keeps the idle arena and fails no live terrain.
#[test]
fn a_failed_idle_replacement_leaves_live_terrain_valid() {
    let (device, queue, mut arena) = memory_arena(wgpu::Features::empty());
    let live = crate::gpu_allocation::FailureFlag::new(&device);
    grow_quads(&mut arena, &device, &queue);
    let large = arena.quad_buffer.id();
    release_idle_arena(&mut arena, &device, &queue, false);
    arena
        .idle_completion
        .as_ref()
        .unwrap()
        .store(true, Ordering::Release);
    for site in [
        "packed chunk indirect commands",
        "packed chunk indirect offsets",
    ] {
        let _failure = crate::gpu_allocation::inject(move |label, _| label == site);
        assert!(release_idle_arena(&mut arena, &device, &queue, false));
        assert_eq!(arena.quad_buffer.id(), large, "{site}");
        assert!(!live.failed(), "{site} invalidated live terrain");
    }
    release_idle_arena(&mut arena, &device, &queue, false);
    assert_ne!(arena.quad_buffer.id(), large);
}

/// Reconnection invalidates an earlier idle completion signal.
#[test]
fn new_work_cancels_idle_release_even_after_an_old_callback_completes() {
    let (device, queue, mut arena) = memory_arena(wgpu::Features::empty());
    grow_quads(&mut arena, &device, &queue);
    let large = arena.quad_buffer.id();
    release_idle_arena(&mut arena, &device, &queue, false);
    let old_completion = arena.idle_completion.as_ref().unwrap().clone();
    release_idle_arena(&mut arena, &device, &queue, true);
    assert!(arena.idle_completion.is_none());
    old_completion.store(true, Ordering::Release);
    release_idle_arena(&mut arena, &device, &queue, false);
    assert_eq!(arena.quad_buffer.id(), large);
    assert!(!Arc::ptr_eq(
        arena.idle_completion.as_ref().unwrap(),
        &old_completion
    ));

    arena
        .allocations
        .insert(Entity::PLACEHOLDER, retirement_test_allocation());
    release_idle_arena(&mut arena, &device, &queue, false);
    assert!(arena.idle_completion.is_none());
    arena.allocations.clear();
    arena.pending_removals.insert(Entity::PLACEHOLDER);
    release_idle_arena(&mut arena, &device, &queue, false);
    assert!(arena.idle_completion.is_none());
    assert_eq!(arena.quad_buffer.id(), large);
}

/// Leaving during growth holds both buffers until completion without finishing unused copies.
#[test]
fn idle_storage_retires_an_unfinished_migration() {
    let (device, queue, mut arena) = memory_arena(wgpu::Features::empty());
    let old = arena.quad_buffer.id();
    assert!(begin_arena_migration(
        &mut arena,
        &device,
        ArenaStream::Quads,
        ArenaGrowthPlan {
            new_capacity: 128,
            gpu_copy_bytes: PACKED_QUAD_BYTES
        },
        Requirement::Required,
    ));
    assert!(release_idle_arena(&mut arena, &device, &queue, false));
    let completion = arena.idle_completion.as_ref().unwrap().clone();
    completion.store(false, Ordering::Release);
    assert!(release_idle_arena(&mut arena, &device, &queue, false));
    assert_eq!(arena.quad_buffer.id(), old);
    assert!(arena.migration.is_some());
    completion.store(true, Ordering::Release);
    assert!(release_idle_arena(&mut arena, &device, &queue, false));
    assert!(arena.migration.is_none());
    assert_eq!(arena.quad_buffer.size(), PACKED_QUAD_BYTES);
    assert_eq!(arena.memory.idle_releases, 1);
}

/// Failed partial replacements keep the completed fence and old storage until retry succeeds.
#[test]
fn idle_replacement_out_of_memory_preserves_the_arena_and_retries() {
    use std::{cell::Cell, rc::Rc};
    let (device, queue, mut arena) = memory_arena(wgpu::Features::empty());
    grow_quads(&mut arena, &device, &queue);
    let old = arena.quad_buffer.id();
    assert!(release_idle_arena(&mut arena, &device, &queue, false));
    let completion = arena.idle_completion.as_ref().unwrap().clone();
    completion.store(true, Ordering::Release);
    for label in [
        "shared chunk quad indices",
        "initial terrain reference storage",
    ] {
        let failures_seen = Rc::new(Cell::new(0));
        let failures = crate::gpu_allocation::inject({
            let failures_seen = failures_seen.clone();
            move |candidate, _| {
                if candidate == label {
                    failures_seen.set(failures_seen.get() + 1);
                    true
                } else {
                    false
                }
            }
        });
        assert!(release_idle_arena(&mut arena, &device, &queue, false));
        drop(failures);
        assert_eq!(failures_seen.get(), 1);
        assert_eq!(arena.quad_buffer.id(), old);
        assert_eq!(arena.memory.idle_releases, 0);
        assert!(Arc::ptr_eq(
            arena.idle_completion.as_ref().unwrap(),
            &completion
        ));
    }
    assert!(release_idle_arena(&mut arena, &device, &queue, false));
    assert_ne!(arena.quad_buffer.id(), old);
    assert_eq!(arena.memory.idle_releases, 1);
}

/// Origin storage and vertex offsets commit together, including their fallback telemetry.
#[test]
fn origin_growth_defers_if_offsets_fail_and_recovers_both_buffers_together() {
    let (device, queue, mut arena) = memory_arena(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS);
    let old_origin = arena.origin_buffer.id();
    let old_offsets = arena.vertex_offset_buffer.id();
    let growth = ArenaGrowthPlan {
        new_capacity: 64,
        gpu_copy_bytes: CHUNK_ORIGIN_BYTES,
    };
    let failures = crate::gpu_allocation::inject({
        let mut origins = 0;
        move |label, _| match label {
            "packed chunk origins" => {
                origins += 1;
                origins == 1
            }
            "terrain identity vertex offsets" => true,
            _ => false,
        }
    });
    assert!(!begin_arena_migration(
        &mut arena,
        &device,
        ArenaStream::Origins,
        growth,
        Requirement::Required,
    ));
    drop(failures);
    assert_eq!(arena.origin_buffer.id(), old_origin);
    assert_eq!(arena.vertex_offset_buffer.id(), old_offsets);
    assert_eq!(arena.origin_capacity, 1);
    assert!(arena.migration.is_none());
    assert_eq!(arena.memory.host_visible_attempts, 2);
    assert_eq!(arena.memory.host_visible_allocations, 0);

    let source = [0x61; CHUNK_ORIGIN_BYTES as usize];
    queue.write_buffer(&arena.origin_buffer, 0, &source);
    let failures = crate::gpu_allocation::inject({
        let (mut origins, mut offsets) = (0, 0);
        move |label, _| match label {
            "packed chunk origins" => {
                origins += 1;
                origins == 1
            }
            "terrain identity vertex offsets" => {
                offsets += 1;
                offsets == 1
            }
            _ => false,
        }
    });
    assert!(begin_arena_migration(
        &mut arena,
        &device,
        ArenaStream::Origins,
        growth,
        Requirement::Required,
    ));
    drop(failures);
    assert_eq!(arena.memory.host_visible_attempts, 4);
    assert_eq!(arena.memory.host_visible_allocations, 2);
    assert!(
        arena
            .vertex_offset_buffer
            .usage()
            .contains(BufferUsages::MAP_WRITE)
    );
    assert_eq!(
        arena.origin_buffer.id(),
        old_origin,
        "origin swap waits for its copy"
    );
    advance_arena_migration(
        &mut arena,
        TerrainUploads {
            device: &device,
            queue: &queue,
            staging: None,
        },
        u64::MAX,
    );
    assert!(
        arena
            .origin_buffer
            .usage()
            .contains(BufferUsages::MAP_WRITE)
    );
    assert_eq!(
        &read_buffer(&device, &queue, &arena.origin_buffer)[..source.len()],
        &source
    );
}

/// One failed local allocation retries with an unmapped host-visible buffer and keeps data.
#[test]
fn terrain_growth_falls_back_once_and_reports_the_allocation() {
    use std::{cell::Cell, rc::Rc};
    let (device, queue, mut arena) = memory_arena(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS);
    let source = [0x37; PACKED_QUAD_BYTES as usize];
    queue.write_buffer(&arena.quad_buffer, 0, &source);
    let attempts = Rc::new(Cell::new(0));
    let failures = crate::gpu_allocation::inject({
        let attempts = attempts.clone();
        move |_, _| {
            attempts.set(attempts.get() + 1);
            attempts.get() == 1
        }
    });
    grow_quads(&mut arena, &device, &queue);
    drop(failures);
    assert_eq!(attempts.get(), 2);
    assert!(arena.quad_buffer.usage().contains(BufferUsages::MAP_WRITE));
    assert_eq!(arena.memory.host_visible_attempts, 1);
    assert_eq!(arena.memory.host_visible_allocations, 1);
    assert_eq!(arena.memory.host_visible_bytes, arena.quad_buffer.size());
    assert_eq!(
        &read_buffer(&device, &queue, &arena.quad_buffer)[..source.len()],
        &source
    );
}

/// Unsupported fallback and failure of both placements retain the old arena for later retry.
#[test]
fn failed_growth_retries_only_supported_placements_and_preserves_the_old_buffer() {
    use std::{cell::Cell, rc::Rc};
    for (features, expected_attempts) in [
        (wgpu::Features::empty(), 1),
        (wgpu::Features::MAPPABLE_PRIMARY_BUFFERS, 2),
    ] {
        let (device, queue, mut arena) = memory_arena(features);
        let old = arena.quad_buffer.id();
        let attempts = Rc::new(Cell::new(0));
        let failures = crate::gpu_allocation::inject({
            let attempts = attempts.clone();
            move |_, _| {
                attempts.set(attempts.get() + 1);
                true
            }
        });
        let growth = ArenaGrowthPlan {
            new_capacity: 64,
            gpu_copy_bytes: PACKED_QUAD_BYTES,
        };
        assert!(!begin_arena_migration(
            &mut arena,
            &device,
            ArenaStream::Quads,
            growth,
            Requirement::Required,
        ));
        drop(failures);
        assert_eq!(attempts.get(), expected_attempts);
        assert_eq!(arena.quad_buffer.id(), old);
        assert_eq!(arena.quad_capacity, 1);
        assert!(arena.migration.is_none());
        assert_eq!(arena.memory.host_visible_attempts, expected_attempts - 1);
        assert_eq!(arena.memory.host_visible_allocations, 0);
        grow_quads(&mut arena, &device, &queue);
        assert_eq!(arena.quad_capacity, growth.new_capacity);
        assert!(!arena.quad_buffer.usage().contains(BufferUsages::MAP_WRITE));
    }
}

/// Required growth invalidates terrain only when both memory placements fail.
#[test]
fn required_growth_keeps_the_generation_after_a_successful_host_visible_fallback() {
    use std::{cell::Cell, rc::Rc};
    for fail_fallback in [false, true] {
        let (device, _, mut arena) = memory_arena(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS);
        let failures = crate::gpu_allocation::FailureFlag::new(&device);
        let previous = arena.quad_buffer.id();
        let attempts = Rc::new(Cell::new(0));
        let injected = crate::gpu_allocation::inject({
            let attempts = Rc::clone(&attempts);
            move |label, _| {
                if label != "packed chunk quads" {
                    return false;
                }
                attempts.set(attempts.get() + 1);
                attempts.get() == 1 || fail_fallback
            }
        });
        let grown = begin_arena_migration(
            &mut arena,
            &device,
            ArenaStream::Quads,
            ArenaGrowthPlan {
                new_capacity: 64,
                gpu_copy_bytes: PACKED_QUAD_BYTES,
            },
            Requirement::Required,
        );
        drop(injected);
        assert_eq!(attempts.get(), 2);
        assert_eq!(grown, !fail_fallback);
        assert_eq!(failures.failed(), fail_fallback);
        assert_eq!(arena.quad_buffer.id(), previous);
        assert_eq!(arena.migration.is_some(), !fail_fallback);
    }
}
