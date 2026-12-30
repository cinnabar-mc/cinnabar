use super::*;
use crate::{
    gpu_timing::tests::noop_device,
    input_pacing::{PacingClock, WakeSignal},
};
use bevy::{ecs::system::RunSystemOnce, prelude::World};
use std::sync::Arc;

/// Never advances; these tests only count submissions.
struct StoppedClock(Instant);

impl PacingClock for StoppedClock {
    fn now(&self) -> Instant {
        self.0
    }

    fn wait_until(&self, _: Instant, _: bool, _: &WakeSignal, _: &mut dyn FnMut() -> bool) {}
}

/// GPU ticks last one nanosecond on the noop device.
#[test]
fn a_settled_frame_is_placed_on_the_cpu_clock_once() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
    let at = Instant::now() + Duration::from_secs(1);
    let clock = |ticks| move || Some(ClockSample { ticks, at });
    let settled = Some(SettledFrame {
        frame: 7,
        begin: 1_000,
        end: 5_000,
    });
    let mut calibration = ClockCalibration::default();

    timestamps.settled = settled;
    assert_eq!(
        timestamps.take_completion(&mut calibration, at, clock(8_000)),
        Some(Completion {
            frame: 7,
            end: at - Duration::from_nanos(3_000),
            elapsed: Duration::from_nanos(4_000),
        })
    );
    assert_eq!(
        timestamps.take_completion(&mut calibration, at, clock(9_000)),
        None
    );

    timestamps.settled = settled;
    assert_eq!(
        timestamps.take_completion(&mut ClockCalibration::default(), at, clock(4_999)),
        None,
        "an end in the future is corrupt"
    );
    timestamps.settled = settled;
    assert_eq!(
        timestamps.take_completion(&mut ClockCalibration::default(), at, || None),
        None,
        "no shared clock"
    );
}

/// A GPU counter of one-nanosecond ticks and the driver calls that read it.
struct FakeCounter {
    /// When the counter reads zero.
    origin: Instant,
    reads: usize,
}

impl FakeCounter {
    /// Places a frame that ended a millisecond before `now`, checking it lands exactly there.
    fn place(&mut self, calibration: &mut ClockCalibration, now: Instant) {
        let ended = now - Duration::from_millis(1);
        let ticks = |at: Instant| u64::try_from((at - self.origin).as_nanos()).unwrap();
        let sample = ClockSample {
            ticks: ticks(now),
            at: now,
        };
        let placed = calibration.place(ticks(ended), 1.0, now, || {
            self.reads += 1;
            Some(sample)
        });
        assert_eq!(placed, Some(ended));
    }
}

/// Reading the clocks enters the driver, so a frame may only do it once per interval.
#[test]
fn one_clock_reading_places_every_frame_until_it_ages_out() {
    const FRAME: Duration = Duration::from_millis(5);
    let start = Instant::now();
    let mut counter = FakeCounter {
        origin: start - Duration::from_millis(1),
        reads: 0,
    };
    let mut calibration = ClockCalibration::default();
    let frames = u32::try_from(CALIBRATION_INTERVAL.as_millis() / FRAME.as_millis()).unwrap();
    for frame in 0..frames {
        counter.place(&mut calibration, start + FRAME * frame);
    }
    assert_eq!(counter.reads, 1);
    counter.place(&mut calibration, start + CALIBRATION_INTERVAL);
    assert_eq!(counter.reads, 2, "the interval refreshes the reading");
}

/// A counter that restarts, forwards or backwards, must not place frames until the interval ends.
#[test]
fn a_reading_that_no_longer_fits_is_taken_again_at_once() {
    let start = Instant::now();
    let mut calibration = ClockCalibration::default();
    let hour = Duration::from_secs(3_600);
    let mut now = start + hour * 3;
    for (restarts, origin) in [start, start + hour, start].into_iter().enumerate() {
        let mut counter = FakeCounter { origin, reads: 0 };
        for _ in 0..3 {
            counter.place(&mut calibration, now);
            now += Duration::from_millis(5);
        }
        assert_eq!(counter.reads, 1, "restart {restarts}");
    }
}

/// The clocks drift between readings, so a frame that just ended can seem to end after `now`.
/// Dropping it, or entering the driver for a new reading each frame, would starve the pacer.
#[test]
fn small_forward_drift_keeps_the_reading_and_the_completion() {
    const HELD: u64 = 1_000_000_000;
    let at = Instant::now();
    let now = at + Duration::from_secs(1);
    let end = HELD + 1_000_000_000;
    for (ahead_micros, reads, placed) in [
        (0, 0, now),
        (300, 0, now),
        (500, 0, now),
        (501, 1, now - Duration::from_micros(20)),
    ] {
        let mut calibration = ClockCalibration(Some(ClockSample { ticks: HELD, at }));
        let ticks = end + ahead_micros * 1_000;
        let mut taken = 0;
        let result = calibration.place(ticks, 1.0, now, || {
            taken += 1;
            Some(ClockSample {
                ticks: ticks + 20_000,
                at: now,
            })
        });
        assert_eq!((result, taken), (Some(placed), reads), "{ahead_micros} µs");
    }
}

/// `CINNABAR_INPUT_PACING=0` predicts nothing, so it must not pay for a driver call either.
#[test]
fn only_enabled_pacing_reads_the_clocks() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let now = Instant::now() + Duration::from_secs(1);
    for enabled in [false, true] {
        let pacer = InputPacer::new(Arc::new(StoppedClock(now)), enabled);
        let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
        timestamps.begin(1, |_, _, _| unreachable!("no readback yet"));
        timestamps.settled = Some(SettledFrame {
            frame: 0,
            begin: 1_000,
            end: 5_000,
        });
        let mut reads = 0;
        feed(
            &mut timestamps,
            &pacer,
            &mut ClockCalibration::default(),
            now,
            || {
                reads += 1;
                Some(ClockSample {
                    ticks: 8_000,
                    at: now,
                })
            },
        );
        assert_eq!(reads, usize::from(enabled));
        assert_eq!(timestamps.slots[0].paced_frame.is_some(), enabled);
    }
}

/// The anchor is the counter the driver returned, not when its call happened to return.
#[test]
fn a_counter_reading_maps_to_the_instant_it_was_taken() {
    const TEN_MHZ: u64 = 10_000_000;
    let now = Instant::now() + Duration::from_secs(1);
    let boot = 1_u64 << 60;
    assert_eq!(
        counter_instant(boot, boot + 3_000, TEN_MHZ, now),
        Some(now - Duration::from_micros(300))
    );
    assert_eq!(counter_instant(boot, boot, TEN_MHZ, now), Some(now));
    assert_eq!(counter_instant(boot + 1, boot, TEN_MHZ, now), None);
    assert_eq!(counter_instant(boot, boot + 1, 0, now), None);
}

/// The label must survive asynchronous readback, and must not leak into the slot's next frame.
#[test]
#[cfg(not(target_os = "macos"))]
fn a_readback_keeps_the_paced_frame_that_recorded_it() {
    use crate::{
        gpu_timing::{SLOTS, tests::complete_readback, timed},
        render_test_support::record,
    };
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    for label in [Some(41), None] {
        let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
        timestamps.begin(1, |_, _, _| unreachable!("no readback yet"));
        if let Some(frame) = label {
            timestamps.label_paced_frame(frame);
        }
        let mut world = World::new();
        world.insert_resource(timestamps);
        let (_, buffers) = record(&mut world, &device, |world, context| {
            timed(
                world,
                context,
                render_scene::RuntimeStage::GpuOpaque,
                |_| {},
            );
        });
        queue.submit(buffers);
        let mut timestamps = world.remove_resource::<GpuTimestamps>().unwrap();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        timestamps.encode_readback(&mut encoder);
        queue.submit([encoder.finish()]);
        // The noop device writes no timestamps, so store a pair before the slot is mapped.
        let ticks: Vec<u8> = [2_000_u64, 6_000]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect();
        queue.write_buffer(&timestamps.slots[0].buffer, 0, &ticks);
        queue.submit([]);
        timestamps.request_readback(&crate::device_poll::FrameWork::immediate(queue.clone()));
        complete_readback(&mut timestamps, &device, &queue);
        timestamps.begin(2, |_, _, _| {});
        assert_eq!(
            timestamps.settled,
            label.map(|frame| SettledFrame {
                frame,
                begin: 2_000,
                end: 6_000,
            })
        );
        assert!(
            timestamps
                .slots
                .iter()
                .skip(1)
                .all(|slot| slot.paced_frame.is_none())
        );
        // Slots are claimed in turn, so the ring comes back round to the decoded one.
        for frame in 3..SLOTS as u64 + 2 {
            timestamps.begin(frame, |_, _, _| unreachable!("nothing else was read back"));
        }
        assert_eq!(timestamps.frame.slot.load(Ordering::Acquire), 0);
        assert_eq!(timestamps.slots[0].paced_frame, None, "stale label");
    }
}

/// A full timing ring leaves the frame unmeasured, so there is no slot to label.
#[test]
fn only_a_claimed_timing_slot_is_labelled() {
    let (device, queue) = noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut timestamps = GpuTimestamps::new(&device, &queue, false).unwrap();
    timestamps.label_paced_frame(1);
    timestamps.begin(1, |_, _, _| unreachable!("no readback yet"));
    timestamps.label_paced_frame(2);
    let labels = timestamps.slots.each_ref().map(|slot| slot.paced_frame);
    assert_eq!(labels, [Some(2), None, None]);
}

/// Without this mark the model has no queue to predict; two marks would double its length.
#[test]
fn a_frame_is_queued_once_when_it_is_submitted() {
    let (_, queue) = noop_device(wgpu::Features::empty());
    let pacer = InputPacer::new(Arc::new(StoppedClock(Instant::now())), true);
    let mut world = World::new();
    world.insert_resource(queue);
    world.run_system_once(mark_submission).unwrap();
    world.insert_resource(pacer.clone());
    world.run_system_once(mark_submission).unwrap();
    assert_eq!(pacer.gpu_submitted(), 2, "one submission came before");
}

/// A disabled pacer has no prediction to advance at submission.
#[test]
fn disabled_pacing_leaves_the_submission_counter_untouched() {
    let (_, queue) = noop_device(wgpu::Features::empty());
    let pacer = InputPacer::new(Arc::new(StoppedClock(Instant::now())), false);
    let mut world = World::new();
    world.insert_resource(queue);
    world.insert_resource(pacer.clone());
    world.run_system_once(mark_submission).unwrap();
    assert_eq!(pacer.gpu_submitted(), 1);
}

/// A recovered adapter may expose a different clock. Only its DX12 frames enter the model.
#[test]
fn queue_feedback_follows_the_active_backend() {
    let (_, queue) = noop_device(wgpu::Features::empty());
    let pacer = InputPacer::new(Arc::new(StoppedClock(Instant::now())), true);
    let mut world = World::new();
    world.insert_resource(queue);
    world.insert_resource(pacer.clone());
    for backend in [
        wgpu::Backend::Vulkan,
        wgpu::Backend::Dx12,
        wgpu::Backend::Vulkan,
    ] {
        world.insert_resource(RenderAdapterInfo::new(wgpu::AdapterInfo::new(
            wgpu::DeviceType::DiscreteGpu,
            backend,
        )));
        world.run_system_once(mark_submission).unwrap();
    }
    assert_eq!(pacer.gpu_submitted(), 2, "only the DX12 frame was queued");
}
