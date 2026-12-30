use super::*;
use crate::render_test_support::read_buffer;
use bevy::render::renderer::RenderQueue;

const SLOTS: usize = FRAME.slots;
const MAX_COPIES: usize = FRAME.max_copies;

/// Supplies validation and synchronous buffer copies without a hardware requirement.
fn setup(slot_bytes: u64) -> (RenderDevice, RenderQueue, Pool, wgpu::Buffer) {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let pool = Pool::new(
        &device,
        Shape {
            slot_bytes,
            ..FRAME
        },
    );
    let target = device.wgpu_device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("pooled upload destination"),
        size: 2 * SLOTS as u64 * slot_bytes,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    (device, queue, pool, target)
}

/// Identifies each retained slot buffer so tests can prove none was replaced.
fn buffers(pool: &Pool) -> Vec<wgpu::Buffer> {
    pool.slots.iter().map(|slot| slot.buffer.clone()).collect()
}

/// Staging slots are write-only. Read the destination after the actual copies execute.
fn uploaded(
    device: &RenderDevice,
    queue: &RenderQueue,
    pool: &mut Pool,
    target: &wgpu::Buffer,
) -> Vec<u8> {
    let mut encoder = device.create_command_encoder(&Default::default());
    pool.encode(&mut encoder);
    queue.submit([encoder.finish()]);
    read_buffer(device, queue, target, 0, target.size())
}

#[test]
fn completed_slots_reuse_buffers_and_empty_batches_create_no_work() {
    let (device, queue, mut pool, target) = setup(64);
    let retained = buffers(&pool);
    for value in 0..SLOTS * 2 {
        assert_eq!(pool.stage_prefix(&[(&target, 0, &[value as u8; 64])]), None);
        let mut encoder = device.create_command_encoder(&Default::default());
        pool.encode(&mut encoder);
        queue.submit([encoder.finish()]);
        device.poll(wgpu::PollType::Poll).unwrap();
        assert_eq!(buffers(&pool), retained);
        assert!(
            pool.slots
                .iter()
                .all(|slot| slot.state.load(Ordering::Acquire) == READY)
        );
    }
    assert_eq!(pool.stats.staged_writes, (SLOTS * 2) as u64);
    assert_eq!(pool.stats.staged_bytes, (SLOTS * 2 * 64) as u64);
    assert_eq!(pool.diagnostic_counts(), ([SLOTS, 0, 0, 0], 0));
    let stats = pool.stats;
    assert_eq!(pool.stage_prefix(&[(&target, 0, &[])]), None);
    assert!(!pool.has_copies());
    assert_eq!(pool.stats, stats);
}

#[test]
fn incomplete_slots_refuse_work_without_growth_or_polling() {
    let (device, queue, mut pool, target) = setup(64);
    let retained = buffers(&pool);
    let bytes = [1; 64];
    let writes = vec![(&target, 0, bytes.as_slice()); SLOTS];
    assert_eq!(pool.stage_prefix(&writes), None);
    let mut encoder = device.create_command_encoder(&Default::default());
    pool.encode(&mut encoder);
    let stats = pool.stats;
    assert_eq!(pool.stage_prefix(&[(&target, 256, &[5; 4])]), Some((0, 0)));
    assert_eq!(buffers(&pool), retained);
    assert!(
        pool.slots
            .iter()
            .all(|slot| slot.state.load(Ordering::Acquire) == PENDING)
    );
    assert!(!pool.has_copies());
    assert_eq!(pool.stats, stats);
    assert_eq!(pool.copies.capacity(), MAX_COPIES);
    assert_eq!(pool.diagnostic_counts(), ([0, 0, SLOTS, 0], 0));
    queue.submit([encoder.finish()]);
    device.poll(wgpu::PollType::Poll).unwrap();
}

/// A batch larger than the pool stages every byte that fits and reports where staging stopped.
#[test]
fn oversized_batches_stage_what_fits() {
    let (device, queue, mut pool, target) = setup(64);
    let large = vec![2; SLOTS * 64];
    let first = 16;
    assert_eq!(
        pool.stage_prefix(&[(&target, 0, &[1; 16]), (&target, 16, large.as_slice())]),
        Some((1, (SLOTS * 64 - first) as u64))
    );
    assert!(
        pool.slots
            .iter()
            .all(|slot| slot.offset == 64 && slot.state.load(Ordering::Acquire) == ACTIVE)
    );
    assert_eq!(pool.stats.staged_writes, 1);
    assert_eq!(pool.stats.staged_bytes, (SLOTS * 64) as u64);
    let staged = uploaded(&device, &queue, &mut pool, &target);
    assert_eq!(&staged[..16], &[1; 16]);
    assert!(staged[16..SLOTS * 64].iter().all(|byte| *byte == 2));
}

#[test]
fn copy_metadata_exhaustion_stages_nothing_more_without_growing() {
    // Slots with bytes to spare, so only the copy records can run out.
    let slot_bytes = (MAX_COPIES.div_ceil(SLOTS) as u64 + 1) * wgpu::MAP_ALIGNMENT;
    let (_, _, mut pool, target) = setup(slot_bytes);
    let bytes = [1; 4];
    let writes = vec![(&target, 0, bytes.as_slice()); MAX_COPIES];
    assert_eq!(pool.stage_prefix(&writes), None);
    let stats = pool.stats;
    // Not abutting the newest copy, so it needs a record of its own.
    assert_eq!(pool.stage_prefix(&[(&target, 8, &[2; 4])]), Some((0, 0)));
    assert_eq!(pool.copies.len(), MAX_COPIES);
    assert_eq!(pool.copies.capacity(), MAX_COPIES);
    assert_eq!(pool.stats, stats);
}

#[test]
fn failed_mapping_slots_are_quarantined_without_replacement() {
    let (_, _, mut pool, target) = setup(64);
    let retained = buffers(&pool);
    pool.slots[0].state.store(FAILED, Ordering::Release);
    let bytes = [1; 64];
    let writes = vec![(&target, 0, bytes.as_slice()); SLOTS - 1];
    assert_eq!(pool.stage_prefix(&writes), None);
    assert_eq!(pool.stage_prefix(&[(&target, 192, &[4; 4])]), Some((0, 0)));
    assert!(pool.copies.iter().all(|copy| copy.slot != 0));
    assert_eq!(pool.slots[0].state.load(Ordering::Acquire), FAILED);
    assert_eq!(pool.slots[0].offset, 0);
    assert_eq!(pool.diagnostic_counts(), ([0, SLOTS - 1, 0, 1], SLOTS - 1));
    assert_eq!(buffers(&pool), retained);
}

/// Staging into a destroyed slot retires it with its copies; the others still encode.
#[test]
fn destroyed_slots_are_retired_instead_of_panicking() {
    let (device, queue, mut pool, target) = setup(64);
    assert_eq!(
        pool.stage_prefix(&[(&target, 0, &[1; 64]), (&target, 128, &[2; 16])]),
        None
    );
    // The abutting write extends the copy in an active slot, the retry opens a ready one.
    let next: BufferWrite<'_> = (&target, 144, &[3; 16]);
    for destroyed in [1, 2] {
        pool.destroy_slot(destroyed);
        assert_eq!(pool.stage_prefix(&[next]), Some((0, 0)));
        let slot = &pool.slots[destroyed];
        assert_eq!(slot.state.load(Ordering::Acquire), FAILED);
        assert_eq!(slot.offset, 0);
        assert_eq!(pool.copies.len(), 1);
        assert_eq!(pool.copies[0].slot, 0);
    }
    assert_eq!(pool.stage_prefix(&[next]), None);
    assert_eq!(pool.copies[1].slot, 3);
    let bytes = uploaded(&device, &queue, &mut pool, &target);
    assert_eq!(&bytes[..64], &[1; 64]);
    assert_eq!(&bytes[144..160], &[3; 16]);
    assert_eq!(pool.diagnostic_counts(), ([SLOTS - 2, 0, 0, 2], 0));
}

#[test]
fn four_byte_payload_sizes_keep_the_next_mapped_offset_aligned() {
    let (device, queue, mut pool, target) = setup(192);
    assert_eq!(
        pool.stage_prefix(&[(&target, 0, &[1; 132]), (&target, 136, &[2; 20])]),
        None
    );
    assert_eq!(pool.copies[0].source, 0);
    assert_eq!(pool.copies[1].source, 136);
    for copy in &pool.copies {
        assert_eq!(copy.source % wgpu::MAP_ALIGNMENT, 0);
    }
    let bytes = uploaded(&device, &queue, &mut pool, &target);
    assert_eq!(&bytes[..132], &[1; 132]);
    assert_eq!(&bytes[136..156], &[2; 20]);
}

/// Abutting records become one copy even when a record ends mid mapping granule.
#[test]
fn abutting_writes_share_one_copy() {
    let (device, queue, mut pool, target) = setup(256);
    assert_eq!(
        pool.stage_prefix(&[
            (&target, 0, &[1; 12]),
            (&target, 12, &[2; 20]),
            (&target, 32, &[3; 8]),
        ]),
        None
    );
    assert_eq!(pool.copies.len(), 1);
    assert_eq!((pool.copies[0].offset, pool.copies[0].bytes), (0, 40));
    let expected: Vec<u8> = [vec![1; 12], vec![2; 20], vec![3; 8]].concat();
    assert_eq!(
        &uploaded(&device, &queue, &mut pool, &target)[..40],
        expected
    );
    assert_eq!(pool.stats.staged_writes, 3);
}

/// A write larger than one slot spans free slots instead of falling back.
#[test]
fn large_writes_split_across_slots_in_destination_order() {
    let (device, queue, mut pool, target) = setup(64);
    let bytes: Vec<u8> = (0..160_u8).collect();
    assert_eq!(pool.stage_prefix(&[(&target, 32, &bytes)]), None);
    assert_eq!(pool.copies.len(), 3);
    let mut offset = 32;
    for copy in &pool.copies {
        assert_eq!(copy.offset, offset);
        offset += copy.bytes;
    }
    assert_eq!(offset, 192);
    assert_eq!(
        &uploaded(&device, &queue, &mut pool, &target)[32..192],
        bytes
    );
    assert_eq!(pool.stats.staged_writes, 1);
    assert_eq!(pool.stats.staged_bytes, 160);
}

/// Growth adds slots only after misses, at most the per-frame step and never past the ceiling.
#[test]
fn growth_follows_misses_up_to_the_ceiling() {
    let (device, _, _, _) = setup(64);
    let mut pool = Pool::new(
        &device,
        Shape {
            slots: 2,
            max_slots: 5,
            growth_slots: 2,
            slot_bytes: 64,
            ..FRAME
        },
    );
    pool.grow();
    assert_eq!(pool.slots.len(), 2);
    pool.record_miss(1, 4 * 64);
    pool.grow();
    assert_eq!(pool.slots.len(), 4);
    pool.grow();
    assert_eq!(pool.slots.len(), 4);
    pool.record_miss(1, 4 * 64);
    pool.grow();
    assert_eq!(pool.slots.len(), 5);
    assert_eq!(pool.stats.grown_slots, 3);
    assert!(
        pool.slots
            .iter()
            .all(|slot| slot.state.load(Ordering::Acquire) == READY)
    );
}

/// Allocates the production frame shape and a destination large enough for one full frame.
fn frame_pool() -> (RenderDevice, RenderQueue, Pool, wgpu::Buffer) {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let target = device.wgpu_device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("maximum particle frame destination"),
        size: PARTICLE_FRAME_BYTES + FRAME_OTHER_BYTES,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let pool = Pool::new(&device, FRAME);
    (device, queue, pool, target)
}

/// Splits the particle cap across all material lists, with disjoint actor/UI data and alignment gaps.
fn frame_payloads() -> Vec<(u64, Vec<u8>)> {
    let instance_bytes = std::mem::size_of::<particles::ParticleInstance>();
    let opaque = particles::MAX_LIVE_PARTICLES / 3;
    let blend = particles::MAX_LIVE_PARTICLES / 5;
    let add = particles::MAX_LIVE_PARTICLES - opaque - blend;
    let mut offset = FRAME_OTHER_BYTES;
    let mut writes = vec![
        (0, vec![7; 4092]),
        (4096, vec![8; FRAME_OTHER_BYTES as usize - 4112]),
    ];
    for (index, count) in [opaque, blend, add].into_iter().enumerate() {
        let bytes = vec![index as u8 + 1; count * instance_bytes];
        writes.push((offset, bytes));
        offset += (count * instance_bytes) as u64;
    }
    assert_eq!(offset - FRAME_OTHER_BYTES, PARTICLE_FRAME_BYTES);
    writes
}

#[test]
fn maximum_particle_frames_stage_while_four_frames_await_completion_then_reuse() {
    let (device, queue, mut pool, target) = frame_pool();
    let retained = buffers(&pool);
    let payloads = frame_payloads();
    let writes: Vec<_> = payloads
        .iter()
        .map(|(offset, bytes)| (&target, *offset, bytes.as_slice()))
        .collect();
    let mut commands = Vec::new();
    let frames = FRAME.slots / FRAME_SLOTS_PER_FRAME as usize;
    for _ in 0..frames {
        assert_eq!(pool.stage_prefix(&writes), None);
        for copy in &pool.copies {
            assert_eq!(copy.source % wgpu::COPY_BUFFER_ALIGNMENT, 0);
        }
        assert!(pool.copies.len() <= FRAME.max_copies);
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.clear_buffer(&target, 0, None);
        pool.encode(&mut encoder);
        commands.push(encoder.finish());
    }
    assert_eq!(pool.diagnostic_counts(), ([0, 0, FRAME.slots, 0], 0));
    assert_eq!(pool.stage_prefix(&writes), Some((0, 0)));
    let mut expected = vec![0; target.size() as usize];
    for (offset, bytes) in &payloads {
        expected[*offset as usize..*offset as usize + bytes.len()].copy_from_slice(bytes);
    }
    for command in commands {
        queue.submit([command]);
        assert_eq!(
            read_buffer(&device, &queue, &target, 0, target.size()),
            expected
        );
    }
    assert_eq!(pool.stage_prefix(&writes), None);
    assert_eq!(buffers(&pool), retained);
    assert_eq!(pool.stats.grown_slots, 0);
    assert_eq!(
        pool.stats.staged_writes,
        ((frames + 1) * writes.len()) as u64
    );
}

#[test]
fn maximum_frame_uses_ready_slots_and_keeps_failed_and_pending_storage_quarantined() {
    let (_, _, mut pool, target) = frame_pool();
    let unavailable = FRAME.slots - FRAME_SLOTS_PER_FRAME as usize;
    for (index, slot) in pool.slots.iter().take(unavailable).enumerate() {
        slot.state.store(
            if index % 2 == 0 { FAILED } else { PENDING },
            Ordering::Release,
        );
    }
    let payloads = frame_payloads();
    let writes: Vec<_> = payloads
        .iter()
        .map(|(offset, bytes)| (&target, *offset, bytes.as_slice()))
        .collect();
    assert_eq!(pool.stage_prefix(&writes), None);
    assert!(pool.copies.iter().all(|copy| copy.slot >= unavailable));
    let Some((index, staged)) = pool.stage_prefix(&writes) else {
        panic!("a second maximum frame must exceed the remaining capacity");
    };
    assert!(staged < payloads[index].1.len() as u64);
    assert_eq!(staged % wgpu::COPY_BUFFER_ALIGNMENT, 0);
    assert!(pool.copies.iter().all(|copy| copy.slot >= unavailable));
    assert!(pool.stats.staged_bytes <= FRAME_SLOT_BYTES * FRAME_SLOTS_PER_FRAME);
}

/// The frames ahead of a sudden fight are small, so the burst may use what they leave free.
#[test]
fn a_combat_burst_behind_quiet_frames_stages_whole() {
    const QUIET_FRAME_BYTES: usize = 64 * 1024;
    const BURST_BYTES: usize = 3 * 1024 * 1024;
    // The device holds its queue weakly, and creating an encoder needs it alive.
    let (device, _queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let target = device.wgpu_device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("combat burst destination"),
        size: BURST_BYTES as u64,
        usage: wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut pool = Pool::new(&device, FRAME);
    let quiet = vec![1; QUIET_FRAME_BYTES];
    let mut unfinished = Vec::new();
    for _ in 1..FRAME_IN_FLIGHT_FRAMES {
        assert_eq!(pool.stage_prefix(&[(&target, 0, &quiet)]), None);
        let mut encoder = device.create_command_encoder(&Default::default());
        pool.encode(&mut encoder);
        unfinished.push(encoder.finish());
    }
    let burst = vec![2; BURST_BYTES];
    assert_eq!(pool.stage_prefix(&[(&target, 0, &burst)]), None);
}

/// Slot growth that runs out of memory keeps the existing slots and retries after later misses.
#[test]
fn growth_without_memory_keeps_slots_and_retries() {
    let (device, _, _, _) = setup(64);
    let terrain = crate::gpu_allocation::FailureFlag::new(&device);
    let mut pool = Pool::new(
        &device,
        Shape {
            slots: 2,
            max_slots: 5,
            growth_slots: 2,
            slot_bytes: 64,
            ..FRAME
        },
    );
    {
        let _failure = crate::gpu_allocation::inject(|_, _| true);
        pool.record_miss(1, 4 * 64);
        pool.grow();
    }
    assert_eq!(pool.slots.len(), 2);
    assert_eq!(pool.stats.grown_slots, 0);
    assert!(
        !terrain.failed(),
        "optional growth must keep terrain drawable"
    );
    pool.record_miss(1, 4 * 64);
    pool.grow();
    assert_eq!(pool.slots.len(), 4);
}

/// Ready slots are fallbacks even when they precede an active fit.
#[test]
fn reservation_prefers_active_then_ready_then_largest_fragment() {
    let choose = |cursors: &[Option<u64>], bytes| {
        Pool::choose_piece(cursors.iter().copied(), 64, bytes)
            .map(|piece| (piece.slot, piece.start, piece.bytes))
    };
    let slots = [None, Some(0), Some(12), Some(8), Some(0)];
    assert_eq!(choose(&slots, 48), Some((2, 16, 48)));
    assert_eq!(choose(&slots, 60), Some((1, 0, 60)));
    assert_eq!(choose(&slots, 68), Some((1, 0, 64)));
    assert_eq!(
        choose(&[Some(32), None, Some(12), Some(16)], 52),
        Some((2, 16, 48))
    );
    assert_eq!(choose(&[None, Some(60)], 4), None);
}
