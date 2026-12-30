//! Driver batches overlap and can include unfinished frames or reports from a prior swapchain.

use super::{ReflexBackend, ReflexError, ReflexFrameReport, transition};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

pub(super) const WINDOW: Duration = Duration::from_secs(60);
pub(super) const POLL_FRAMES: u8 = 32;
pub(super) const CAPACITY: usize = 256;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct ReflexLatency {
    pub median: Duration,
    pub p99: Duration,
    pub queue_median: Duration,
    pub samples: usize,
}

#[derive(Default)]
pub(super) struct History {
    frames: u8,
    pending: VecDeque<(u64, Instant)>,
    complete: VecDeque<(Instant, Duration, Duration)>,
    error: Option<ReflexError>,
}

impl History {
    /// Only drawables tagged in this configuration can contribute driver samples.
    pub(super) fn tag(&mut self, id: u64, now: Instant) {
        if self.pending.len() == CAPACITY {
            self.pending.pop_front();
        }
        self.pending.push_back((id, now));
    }

    /// Limits queries even when the driver returns an empty batch.
    pub(super) fn due(&mut self) -> bool {
        self.frames = (self.frames + 1) % POLL_FRAMES;
        self.frames == 0
    }

    /// An incomplete report leaves its ID pending. A complete report consumes it once.
    pub(super) fn poll(
        &mut self,
        driver: &dyn ReflexBackend,
        now: Instant,
    ) -> Option<(Instant, ReflexLatency)> {
        let reports = driver.timings();
        transition(&mut self.error, reports.as_ref().err().copied(), "timings");
        for report in reports.unwrap_or_default() {
            let Some((latency, queue)) = durations(report) else {
                continue;
            };
            let Some(index) = self
                .pending
                .iter()
                .position(|(id, _)| *id == report.frame_id)
            else {
                continue;
            };
            let (_, at) = self.pending.remove(index)?;
            if self.complete.len() == CAPACITY {
                self.complete.pop_front();
            }
            self.complete.push_back((at, latency, queue));
        }
        self.complete
            .retain(|(at, _, _)| now.saturating_duration_since(*at) <= WINDOW);
        let mut latency = [Duration::ZERO; CAPACITY];
        let mut queue = [Duration::ZERO; CAPACITY];
        let samples = self.complete.len();
        let mut latest = None;
        for (i, &(at, input, wait)) in self.complete.iter().enumerate() {
            latest = latest.max(Some(at));
            latency[i] = input;
            queue[i] = wait;
        }
        let latest = latest?;
        let middle = (samples - 1) / 2;
        latency[..samples].sort_unstable();
        queue[..samples].sort_unstable();
        Some((
            latest,
            ReflexLatency {
                median: latency[middle],
                p99: latency[(samples * 99).div_ceil(100) - 1],
                queue_median: queue[middle],
                samples,
            },
        ))
    }
}

/// Timestamps are in a driver clock domain. Zero means the field is not available yet.
fn durations(report: ReflexFrameReport) -> Option<(Duration, Duration)> {
    let pair = |start: u64, end: u64| {
        if start == 0 || end == 0 {
            return None;
        }
        end.checked_sub(start).map(Duration::from_micros)
    };
    if report.frame_id == 0 {
        return None;
    }
    Some((
        pair(report.input_sample_time_us, report.gpu_render_end_time_us)?,
        pair(
            report.os_render_queue_start_time_us,
            report.os_render_queue_end_time_us,
        )?,
    ))
}
