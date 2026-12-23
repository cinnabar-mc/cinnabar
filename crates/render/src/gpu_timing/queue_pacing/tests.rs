use super::*;
use crate::{gpu_timing::tests::noop_device, input_pacing::PacingClock};
use bevy::{ecs::system::RunSystemOnce, prelude::World};
use std::sync::Arc;

/// Never advances; these tests only count submissions.
struct StoppedClock(Instant);

impl PacingClock for StoppedClock {
    fn now(&self) -> Instant {
        self.0
    }

    fn wait_until(&self, _: Instant, _: bool, _: &mut dyn FnMut() -> bool) {}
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

    timestamps.settled = settled;
    assert_eq!(
        timestamps.take_completion(clock(8_000)),
        Some(Completion {
            frame: 7,
            end: at - Duration::from_nanos(3_000),
            elapsed: Duration::from_nanos(4_000),
        })
    );
    assert_eq!(timestamps.take_completion(clock(9_000)), None);

    timestamps.settled = settled;
    assert_eq!(
        timestamps.take_completion(clock(4_999)),
        None,
        "an end in the future is corrupt"
    );
    timestamps.settled = settled;
    assert_eq!(timestamps.take_completion(|| None), None, "no shared clock");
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
