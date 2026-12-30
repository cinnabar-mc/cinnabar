//! Feeds measured DX12 frame completion to input pacing, as Metal's frame markers do.
//! Other Windows backends expose no shared clock, so their pacing gets no GPU feedback.

use super::GpuTimestamps;
use crate::{device_poll::FrameCompletion, input_pacing::InputPacer};
use bevy::{prelude::Res, render::renderer::RenderAdapterInfo};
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

/// How long one clock reading serves. GPU and CPU clocks drift apart by microseconds per second,
/// far inside input pacing's margin.
const CALIBRATION_INTERVAL: Duration = Duration::from_secs(2);
/// How far past `now` a held reading may place a finished frame before it is taken again. The
/// clocks drift, and a frame that just ended has no slack.
const FORWARD_DRIFT: Duration = Duration::from_micros(500);
/// Oldest completion a held reading may place; an older one means the GPU counter restarted.
const MAX_COMPLETION_AGE: Duration = Duration::from_secs(1);

/// The queue's timestamp counter and the CPU clock, read together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClockSample {
    ticks: u64,
    at: Instant,
}

impl ClockSample {
    /// When the counter reads `ticks`, before or after this reading.
    fn place(self, ticks: u64, period_ns: f32) -> Option<Instant> {
        let distance = ticks_to_duration(ticks.abs_diff(self.ticks), period_ns);
        if ticks >= self.ticks {
            self.at.checked_add(distance)
        } else {
            self.at.checked_sub(distance)
        }
    }
}

/// The clock reading reused across frames, because taking one enters the driver.
#[derive(Default)]
struct ClockCalibration(Option<ClockSample>);

impl ClockCalibration {
    /// Places a finished frame's `ticks` on the CPU clock, never after `now`. Takes a new reading
    /// through `sample` when the held one is too old or puts the frame further ahead than
    /// [`FORWARD_DRIFT`] or in the distant past. Ticks ahead of a new reading are corrupt and
    /// give `None`.
    fn place(
        &mut self,
        ticks: u64,
        period_ns: f32,
        now: Instant,
        sample: impl FnOnce() -> Option<ClockSample>,
    ) -> Option<Instant> {
        let held = self
            .0
            .filter(|held| now.saturating_duration_since(held.at) < CALIBRATION_INTERVAL)
            .and_then(|held| held.place(ticks, period_ns))
            .filter(|end| {
                end.saturating_duration_since(now) <= FORWARD_DRIFT
                    && now.saturating_duration_since(*end) <= MAX_COMPLETION_AGE
            })
            .map(|end| end.min(now));
        if held.is_some() {
            return held;
        }
        self.0 = sample();
        self.0
            .filter(|fresh| ticks <= fresh.ticks)?
            .place(ticks, period_ns)
    }
}

/// When the performance counter read `counter`, given that it reads `now_counter` at `now`.
fn counter_instant(
    counter: u64,
    now_counter: u64,
    frequency: u64,
    now: Instant,
) -> Option<Instant> {
    let nanos = (u128::from(now_counter.checked_sub(counter)?) * 1_000_000_000)
        .checked_div(u128::from(frequency))?;
    now.checked_sub(Duration::from_nanos(u64::try_from(nanos).ok()?))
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

    /// Takes the newest decoded frame, placed on the CPU clock by `calibration`.
    fn take_completion(
        &mut self,
        calibration: &mut ClockCalibration,
        now: Instant,
        sample: impl FnOnce() -> Option<ClockSample>,
    ) -> Option<Completion> {
        let settled = self.settled.take()?;
        let elapsed = settled.end.checked_sub(settled.begin)?;
        Some(Completion {
            frame: settled.frame,
            end: calibration.place(settled.end, self.period_ns, now, sample)?,
            elapsed: ticks_to_duration(elapsed, self.period_ns),
        })
    }
}

/// Reports the newest decoded frame and labels the one now recording. Disabled pacing predicts
/// nothing from either, so it never reads the clocks.
fn feed(
    timestamps: &mut GpuTimestamps,
    pacer: &InputPacer,
    calibration: &mut ClockCalibration,
    now: Instant,
    sample: impl FnOnce() -> Option<ClockSample>,
) {
    if !pacer.enabled() {
        return;
    }
    timestamps.label_paced_frame(pacer.rendering_frame());
    if let Some(done) = timestamps.take_completion(calibration, now, sample) {
        pacer.gpu_frame_completed(done.frame, done.end, done.elapsed);
    }
}

/// Only DX12 can anchor the GPU queue model to a CPU clock. When adapter metadata is
/// unavailable, let the native clock probe decide.
pub(crate) fn queue_clock_available(info: Option<&RenderAdapterInfo>) -> bool {
    info.is_none_or(|info| info.backend == wgpu::Backend::Dx12)
}

/// Marks the frame queued right after its submission, which may run in the render frame tail.
fn mark_submission(
    pacer: Option<Res<InputPacer>>,
    info: Option<Res<RenderAdapterInfo>>,
    completion: FrameCompletion,
) {
    if let Some(pacer) =
        pacer.filter(|pacer| pacer.enabled() && queue_clock_available(info.as_deref()))
    {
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

/// Feeds the frame decoded by `begin_gpu_frame`, on the submission queue's own clocks.
#[cfg(target_os = "windows")]
fn feed_input_pacing(
    timestamps: Option<bevy::prelude::ResMut<GpuTimestamps>>,
    pacer: Option<Res<InputPacer>>,
    info: Option<Res<RenderAdapterInfo>>,
    queue: Res<bevy::render::renderer::RenderQueue>,
    mut calibration: bevy::prelude::Local<ClockCalibration>,
) {
    use bevy::prelude::DetectChanges as _;
    let (Some(mut timestamps), Some(pacer)) = (timestamps, pacer) else {
        return;
    };
    // A replacement device counts from its own origin.
    if queue.is_changed() {
        *calibration = ClockCalibration::default();
    }
    if !pacer.enabled() || !queue_clock_available(info.as_deref()) {
        return;
    }
    feed(
        &mut timestamps,
        &pacer,
        &mut calibration,
        Instant::now(),
        || sample_clock(&queue),
    );
}

/// Reads both clocks of the submission queue; `None` outside DX12.
#[cfg(target_os = "windows")]
fn sample_clock(queue: &bevy::render::renderer::RenderQueue) -> Option<ClockSample> {
    use windows_sys::Win32::System::Performance::{
        QueryPerformanceCounter, QueryPerformanceFrequency,
    };
    // SAFETY: the guard is only read, and nothing is destroyed or submitted through it.
    let native = unsafe { queue.as_hal::<wgpu::hal::api::Dx12>() }?;
    let (mut ticks, mut cpu) = (0_u64, 0_u64);
    // SAFETY: the queue is alive and both outputs are valid for writes.
    unsafe {
        native
            .as_raw()
            .GetClockCalibration(&raw mut ticks, &raw mut cpu)
    }
    .ok()?;
    let (mut counter, mut frequency) = (0_i64, 0_i64);
    // Read before the counter, so a delay between them can only release input earlier.
    let now = Instant::now();
    // SAFETY: both outputs are valid for writes.
    let read = unsafe {
        QueryPerformanceFrequency(&raw mut frequency) != 0
            && QueryPerformanceCounter(&raw mut counter) != 0
    };
    if !read {
        return None;
    }
    // `cpu` is the counter at the moment the GPU was sampled, however long the call took.
    let at = counter_instant(
        cpu,
        u64::try_from(counter).ok()?,
        u64::try_from(frequency).ok()?,
        now,
    )?;
    Some(ClockSample { ticks, at })
}

#[cfg(test)]
#[path = "queue_pacing/tests.rs"]
mod tests;
