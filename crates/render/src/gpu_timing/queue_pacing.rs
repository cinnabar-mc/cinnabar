//! Feeds measured DX12 frame completion to input pacing, as Metal's frame markers do.
//! Other Windows backends expose no shared clock, so their pacing gets no GPU feedback.

use super::GpuTimestamps;
use crate::{device_poll::FrameCompletion, input_pacing::InputPacer};
use bevy::prelude::Res;
use render_scene::gpu_times::ticks_to_duration;
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

/// A decoded frame's first and last GPU timestamps, under input pacing's frame number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SettledFrame {
    pub(super) frame: u64,
    pub(super) begin: u64,
    pub(super) end: u64,
}

/// The queue's timestamp counter and the CPU clock, read together.
struct ClockSample {
    ticks: u64,
    at: Instant,
}

/// When a paced frame left the GPU and how long it ran there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Completion {
    frame: u64,
    end: Instant,
    elapsed: Duration,
}

impl GpuTimestamps {
    /// Labels this frame's timing slot, if it claimed one, with input pacing's frame number.
    fn label_paced_frame(&mut self, frame: u64) {
        let slot = self.frame.slot.load(Ordering::Acquire) as usize;
        if let Some(slot) = self.slots.get_mut(slot) {
            slot.paced_frame = Some(frame);
        }
    }

    /// Takes the newest decoded frame, placed on the CPU clock by `clock`. A timestamp ahead of
    /// that sample is corrupt and is dropped.
    fn take_completion(
        &mut self,
        clock: impl FnOnce() -> Option<ClockSample>,
    ) -> Option<Completion> {
        let settled = self.settled.take()?;
        let clock = clock()?;
        let age = clock.ticks.checked_sub(settled.end)?;
        Some(Completion {
            frame: settled.frame,
            end: clock
                .at
                .checked_sub(ticks_to_duration(age, self.period_ns))?,
            elapsed: ticks_to_duration(settled.end.checked_sub(settled.begin)?, self.period_ns),
        })
    }
}

/// Marks the frame queued right after its submission, which may run in the render frame tail.
fn mark_submission(pacer: Option<Res<InputPacer>>, completion: FrameCompletion) {
    if let Some(pacer) = pacer {
        let pacer = pacer.clone();
        completion.after_submit(move || {
            pacer.gpu_submitted();
        });
    }
}

#[cfg(target_os = "windows")]
pub(super) fn install(render_app: &mut bevy::app::SubApp) {
    use bevy::{
        prelude::IntoScheduleConfigs,
        render::{Render, RenderSystems},
    };
    render_app.add_systems(
        Render,
        (
            feed_input_pacing
                .in_set(RenderSystems::PrepareResources)
                .after(super::begin_gpu_frame),
            mark_submission.in_set(crate::device_poll::FrameSubmissions),
        ),
    );
}

/// Reports the frame decoded by `begin_gpu_frame` and labels the one now recording.
#[cfg(target_os = "windows")]
fn feed_input_pacing(
    timestamps: Option<bevy::prelude::ResMut<GpuTimestamps>>,
    pacer: Option<Res<InputPacer>>,
    queue: Res<bevy::render::renderer::RenderQueue>,
) {
    let (Some(mut timestamps), Some(pacer)) = (timestamps, pacer) else {
        return;
    };
    timestamps.label_paced_frame(pacer.rendering_frame());
    if let Some(done) = timestamps.take_completion(|| sample_clock(&queue)) {
        pacer.gpu_frame_completed(done.frame, done.end, done.elapsed);
    }
}

/// Reads both clocks of the submission queue; `None` outside DX12.
#[cfg(target_os = "windows")]
fn sample_clock(queue: &bevy::render::renderer::RenderQueue) -> Option<ClockSample> {
    // SAFETY: the guard is only read, and nothing is destroyed or submitted through it.
    let native = unsafe { queue.as_hal::<wgpu::hal::api::Dx12>() }?;
    let (mut ticks, mut cpu) = (0_u64, 0_u64);
    // Taken before the call, so a delay inside it can only release input earlier.
    let at = Instant::now();
    // SAFETY: the queue is alive and both outputs are valid for writes.
    unsafe {
        native
            .as_raw()
            .GetClockCalibration(&raw mut ticks, &raw mut cpu)
    }
    .ok()?;
    Some(ClockSample { ticks, at })
}

#[cfg(test)]
#[path = "queue_pacing/tests.rs"]
mod tests;
