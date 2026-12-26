use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Every byte the 64-byte test slots hold.
const CAPACITY: usize = FRAME.slots * 64;
/// Larger than the whole test pool, so its tail always takes the queue path.
const OVERSIZED: usize = CAPACITY + 88;

/// Uses NOOP's real buffer copies to check final bytes without driver scheduling assumptions.
fn setup() -> (RenderDevice, RenderQueue, Staging, wgpu::Buffer) {
    setup_shape(Shape {
        slot_bytes: 64,
        ..FRAME
    })
}

/// Uses the same ordering fixture with either tiny slots or the complete production frame pool.
fn setup_shape(shape: Shape) -> (RenderDevice, RenderQueue, Staging, wgpu::Buffer) {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let staging = Staging::new(&device, shape);
    let target = device.wgpu_device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("upload ordering destination"),
        size: (shape.slots as u64 * shape.slot_bytes).max(2 * OVERSIZED as u64),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    (device, queue, staging, target)
}

/// Submits the upload prefix, then reads actual destination bytes after a nonblocking NOOP poll.
fn finish(
    device: &RenderDevice,
    queue: &RenderQueue,
    staging: &Staging,
    target: &wgpu::Buffer,
) -> Vec<u8> {
    let mut encoder = device.create_command_encoder(&Default::default());
    staging.encode_pending(&mut encoder);
    let mapped = Arc::new(AtomicBool::new(false));
    let complete = mapped.clone();
    encoder.map_buffer_on_submit(target, wgpu::MapMode::Read, .., move |result| {
        result.unwrap();
        complete.store(true, Ordering::Release);
    });
    queue.submit([encoder.finish()]);
    device.poll(wgpu::PollType::Poll).unwrap();
    assert!(mapped.load(Ordering::Acquire));
    let bytes = target
        .slice(..)
        .get_mapped_range()
        .expect("readback buffer is mapped")
        .to_vec();
    target.unmap();
    bytes
}

/// A batch larger than the pool stages what fits; only the overflow takes the queue path.
#[test]
fn batches_larger_than_the_pool_queue_only_the_overflow() {
    let (device, queue, staging, target) = setup();
    let bytes: Vec<u8> = (0..OVERSIZED).map(|byte| byte as u8).collect();
    let mut queued = Vec::new();
    staging.write_batch_or(&device, &queue, &[(&target, 0, bytes.as_slice())], |rest| {
        queued.extend(rest.iter().map(|&(_, offset, bytes)| (offset, bytes.len())));
        for &(buffer, offset, bytes) in rest {
            queue.write_buffer(buffer, offset, bytes);
        }
    });
    assert_eq!(queued, [(CAPACITY as u64, OVERSIZED - CAPACITY)]);
    let stats = staging.lock().stats;
    assert_eq!(stats.staged_bytes, CAPACITY as u64);
    assert_eq!(stats.fallback_writes, 1);
    assert_eq!(stats.fallback_bytes, (OVERSIZED - CAPACITY) as u64);
    assert_eq!(stats.overflow_submissions, 0);
    let written = finish(&device, &queue, &staging, &target);
    assert_eq!(&written[..OVERSIZED], &bytes[..]);
}

#[test]
fn generated_batches_keep_slice_batch_bytes_and_overflow_order() {
    let bytes: Vec<u8> = (0..OVERSIZED).map(|byte| byte as u8).collect();
    let (device, queue, staging, target) = setup();
    staging.write_generated(&device, &queue, 3, |index| match index {
        0 => (&target, 0, bytes.as_slice()),
        1 => (&target, 8, &[99; 8]),
        _ => (&target, 0, &[]),
    });
    let actual = finish(&device, &queue, &staging, &target);
    let (device, queue, staging, target) = setup();
    staging.write_batch(
        &device,
        &queue,
        &[
            (&target, 0, bytes.as_slice()),
            (&target, 8, &[99; 8]),
            (&target, 0, &[]),
        ],
    );
    let expected = finish(&device, &queue, &staging, &target);
    assert_eq!(actual, expected);
}

/// Unstaged bytes that overlap older staged copies land after them; later staged bytes land last.
#[test]
fn overlapping_fallback_preserves_pooled_fallback_and_later_pooled_bytes() {
    for shape in [
        Shape {
            slot_bytes: 64,
            ..FRAME
        },
        FRAME,
    ] {
        let (device, queue, staging, target) = setup_shape(shape);
        let capacity = (shape.slots as u64 * shape.slot_bytes) as usize;
        staging.write_batch(&device, &queue, &[(&target, 0, &vec![1; capacity])]);
        staging.write_batch(&device, &queue, &[(&target, 8, &[2; 16])]);
        let stats = staging.lock().stats;
        assert_eq!(stats.fallback_bytes, 16);
        assert_eq!(stats.overflow_submissions, 1);
        staging.write_batch(&device, &queue, &[(&target, 16, &[3; 4])]);
        let bytes = finish(&device, &queue, &staging, &target);
        assert_eq!(&bytes[..8], &[1; 8]);
        assert_eq!(&bytes[8..16], &[2; 8]);
        assert_eq!(&bytes[16..20], &[3; 4]);
        assert_eq!(&bytes[20..24], &[2; 4]);
        assert!(bytes[24..capacity].iter().all(|byte| *byte == 1));
    }
}

/// Bytes a destroyed slot refuses land after older staged bytes and before later ones.
#[test]
fn destroyed_slots_fall_back_in_write_order() {
    let (device, queue, staging, target) = setup();
    staging.lock().destroy_slot(1);
    // The first slot takes the head, so only the tail is queued.
    staging.write_batch(&device, &queue, &[(&target, 0, &[1; 96])]);
    assert_eq!(staging.stats().staged_bytes, 64);
    assert_eq!(staging.stats().fallback_bytes, 32);
    assert_eq!(staging.stats().overflow_submissions, 0);
    staging.lock().destroy_slot(2);
    staging.write_batch(&device, &queue, &[(&target, 8, &[2; 16])]);
    assert_eq!(staging.stats().fallback_bytes, 48);
    assert_eq!(staging.stats().overflow_submissions, 1);
    staging.write_batch(&device, &queue, &[(&target, 16, &[3; 4])]);
    assert_eq!(staging.stats().fallback_bytes, 48);
    let bytes = finish(&device, &queue, &staging, &target);
    assert_eq!(&bytes[..8], &[1; 8]);
    assert_eq!(&bytes[8..16], &[2; 8]);
    assert_eq!(&bytes[16..20], &[3; 4]);
    assert_eq!(&bytes[20..24], &[2; 4]);
    assert!(bytes[24..96].iter().all(|byte| *byte == 1));
}

/// An ordering flush drops other destroyed slots instead of unmapping them, which is an error.
#[test]
fn destroyed_active_slots_do_not_fail_the_ordering_flush() {
    let (device, queue, staging, target) = setup();
    staging.write_batch(
        &device,
        &queue,
        &[(&target, 0, &[1; 64]), (&target, 128, &[2; 16])],
    );
    staging.lock().destroy_slot(0);
    staging.lock().destroy_slot(1);
    // The first write extends the second slot; the next overlaps the first slot's copy.
    staging.write_batch(
        &device,
        &queue,
        &[(&target, 144, &[3; 16]), (&target, 8, &[4; 8])],
    );
    assert_eq!(staging.stats().overflow_submissions, 1);
    assert_eq!(staging.stats().encoded_copies, 0);
    assert_eq!(staging.lock().diagnostic_counts().0[3], 2);
    let bytes = finish(&device, &queue, &staging, &target);
    assert_eq!(&bytes[144..160], &[3; 16]);
    assert_eq!(&bytes[8..16], &[4; 8]);
}

#[test]
fn empty_overlaps_do_not_flush_disjoint_fallback_work() {
    let (device, queue, staging, target) = setup();
    let oversized = [2; OVERSIZED];
    staging.write_batch(&device, &queue, &[(&target, 0, &[1; 16])]);
    staging.write_batch(
        &device,
        &queue,
        &[(&target, 8, &[]), (&target, 32, &oversized)],
    );
    let stats = staging.lock().stats;
    assert_eq!(stats.overflow_submissions, 0);
    assert_eq!(stats.fallback_writes, 1);
    assert_eq!(stats.fallback_bytes, (OVERSIZED - (CAPACITY - 16)) as u64);
    let bytes = finish(&device, &queue, &staging, &target);
    assert_eq!(&bytes[..16], &[1; 16]);
    assert!(bytes[32..32 + OVERSIZED].iter().all(|byte| *byte == 2));
}

/// The ordering flush submits after the pool lock is released, so it never blocks stagers.
#[test]
fn overlap_flush_submits_without_holding_the_pool_lock() {
    let (device, queue, staging, target) = setup();
    let staging = Arc::new(staging);
    staging.write_batch(&device, &queue, &[(&target, 0, &[1; CAPACITY])]);
    let callback_staging = Arc::clone(&staging);
    let callback_ran = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&callback_ran);
    queue.on_submitted_work_done(move || {
        assert!(callback_staging.0.try_lock().is_ok());
        observed.store(true, Ordering::Release);
    });
    staging.write_batch(&device, &queue, &[(&target, 8, &[2; 8])]);
    assert!(callback_ran.load(Ordering::Acquire));
    let bytes = finish(&device, &queue, &staging, &target);
    assert_eq!(&bytes[..8], &[1; 8]);
    assert_eq!(&bytes[8..16], &[2; 8]);
    assert!(bytes[16..CAPACITY].iter().all(|byte| *byte == 1));
}

/// A full pool hands the owner's own fallback only the unstaged writes, after older copies.
#[test]
fn custom_fallback_runs_after_older_overlapping_copies() {
    let (device, queue, staging, target) = setup();
    staging.write_batch(&device, &queue, &[(&target, 0, &[1; CAPACITY])]);
    let mut fallbacks = 0;
    staging.write_batch_or(&device, &queue, &[(&target, 8, &[2; 8])], |rest| {
        fallbacks += 1;
        assert_eq!(rest.len(), 1);
        queue.write_buffer(&target, rest[0].1, rest[0].2);
    });
    assert_eq!(fallbacks, 1);
    let bytes = finish(&device, &queue, &staging, &target);
    assert_eq!(&bytes[..8], &[1; 8]);
    assert_eq!(&bytes[8..16], &[2; 8]);
    assert_eq!(staging.lock().stats.overflow_submissions, 1);
}

#[test]
fn recurring_frame_overflow_grows_once_then_avoids_fallback() {
    let (device, queue, staging, _) = setup_shape(FRAME);
    let initial = staging.capacity_bytes();
    let bytes = vec![3; (initial + FRAME.slot_bytes) as usize];
    let target = device.wgpu_device().create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: bytes.len() as u64,
        usage: wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    staging.write_batch(&device, &queue, &[(&target, 0, &bytes)]);
    assert_eq!(staging.stats().fallback_writes, 1);
    let mut encoder = device.create_command_encoder(&Default::default());
    staging.encode_pending(&mut encoder);
    staging.lock().grow();
    queue.submit([encoder.finish()]);
    device.poll(wgpu::PollType::Poll).unwrap();
    assert!(staging.capacity_bytes() > initial);
    let before = staging.stats();
    staging.write_batch(&device, &queue, &[(&target, 0, &bytes)]);
    assert_eq!(staging.stats().fallback_writes, before.fallback_writes);
    assert_eq!(
        staging.stats().staged_bytes - before.staged_bytes,
        bytes.len() as u64
    );
}

#[test]
fn fragmented_frame_writes_fit_copy_metadata_without_queue_fallback() {
    let (device, queue, staging, target) = setup_shape(FRAME);
    let bytes = [1; 4];
    let writes: Vec<_> = (0..256).map(|_| (&target, 0, bytes.as_slice())).collect();
    staging.write_batch(&device, &queue, &writes);
    assert_eq!(staging.stats().fallback_writes, 0);
    assert_eq!(staging.stats().staged_writes, writes.len() as u64);
    assert_eq!(staging.stats().batches, 1);
    assert_eq!(staging.lock().diagnostic_counts().0[1], 1);
}
