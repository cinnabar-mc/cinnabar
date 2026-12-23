//! The last minute of focused frame timing, kept in fixed buffers for player reports.

use super::{RuntimeStage, RuntimeStageProfiler};
use crate::SlowFrameCounts;
use std::{collections::VecDeque, time::Duration};
use web_time::Instant;

/// How far back a report looks.
pub const HISTORY_WINDOW: Duration = Duration::from_secs(60);
/// Samples kept per series; above about 1,000 fps the window covers less than a minute.
const SAMPLES: usize = 1 << 16;
const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(1);
/// One checkpoint per second of the window, plus the baseline before it.
const CHECKPOINTS: usize = HISTORY_WINDOW.as_secs() as usize + 1;
const STAGES: usize = RuntimeStage::ALL.len();
/// Stages listed as the slowest.
const SLOWEST: usize = 5;

/// Median and 99th percentile of one per-frame measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Percentiles {
    pub median: Duration,
    pub p99: Duration,
}

/// Focused start-to-start frame intervals over the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameIntervals {
    pub average_fps: f64,
    /// Average rate over the slowest 1% of frames.
    pub one_percent_low_fps: f64,
    pub times: Percentiles,
}

/// Timing over the last [`HISTORY_WINDOW`], or as much of it as was recorded.
#[derive(Clone, Debug, PartialEq)]
pub struct RecentPerformance {
    pub covered: Duration,
    pub frames: Option<FrameIntervals>,
    pub main: Option<Percentiles>,
    pub render: Option<Percentiles>,
    /// `None` when the adapter cannot time GPU frames.
    pub gpu: Option<Percentiles>,
    /// Frame-thread stages by mean time per frame, slowest first; nested stages overlap.
    pub slowest_stages: Vec<(RuntimeStage, Duration)>,
    pub slow_frames: SlowFrameCounts,
}

/// Measurements stamped with the frame boundary they followed.
#[derive(Debug)]
struct Series(VecDeque<(Instant, u32)>);

impl Default for Series {
    fn default() -> Self {
        Self(VecDeque::with_capacity(SAMPLES))
    }
}

impl Series {
    /// Evicts the oldest sample rather than growing.
    fn push(&mut self, at: Instant, elapsed: Duration) {
        if self.0.len() == SAMPLES {
            self.0.pop_front();
        }
        self.0
            .push_back((at, u32::try_from(elapsed.as_micros()).unwrap_or(u32::MAX)));
    }

    fn expire(&mut self, now: Instant) {
        while self
            .0
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) > HISTORY_WINDOW)
        {
            self.0.pop_front();
        }
    }

    fn sorted(&self) -> Vec<u32> {
        let mut samples: Vec<_> = self.0.iter().map(|(_, micros)| *micros).collect();
        samples.sort_unstable();
        samples
    }
}

/// Nearest-rank percentiles of ascending samples.
fn percentiles(sorted: &[u32]) -> Option<Percentiles> {
    let rank = |percent: usize| {
        let index = (sorted.len() * percent).div_ceil(100).max(1) - 1;
        sorted
            .get(index)
            .map(|micros| Duration::from_micros(u64::from(*micros)))
    };
    Some(Percentiles {
        median: rank(50)?,
        p99: rank(99)?,
    })
}

fn frame_intervals(sorted: &[u32]) -> Option<FrameIntervals> {
    let fps = |samples: &[u32]| {
        let total: u64 = samples.iter().map(|micros| u64::from(*micros)).sum();
        samples.len() as f64 * 1e6 / total.max(1) as f64
    };
    let slowest = sorted.len() - sorted.len().div_ceil(100);
    Some(FrameIntervals {
        times: percentiles(sorted)?,
        average_fps: fps(sorted),
        one_percent_low_fps: fps(&sorted[slowest..]),
    })
}

/// Cumulative counters at one moment; two of them bound a window.
#[derive(Clone, Copy, Debug)]
struct Checkpoint {
    at: Instant,
    frames: u64,
    stages: [u64; STAGES],
    counts: SlowFrameCounts,
}

#[derive(Debug)]
pub(crate) struct FrameHistory {
    frames: Series,
    main: Series,
    render: Series,
    gpu: Series,
    checkpoints: VecDeque<Checkpoint>,
    /// The latest boundary, and whether the frame it began is focused and visible.
    current: Option<(Instant, bool)>,
    frame_count: u64,
}

impl Default for FrameHistory {
    /// Allocates every buffer up front so recording never does.
    fn default() -> Self {
        Self {
            frames: Series::default(),
            main: Series::default(),
            render: Series::default(),
            gpu: Series::default(),
            checkpoints: VecDeque::with_capacity(CHECKPOINTS),
            current: None,
            frame_count: 0,
        }
    }
}

impl FrameHistory {
    /// Keeps whole-frame measurements of focused frames; other stages only have totals.
    pub(crate) fn record(&mut self, stage: RuntimeStage, elapsed: Duration) {
        let Some((at, true)) = self.current else {
            return;
        };
        match stage {
            RuntimeStage::MainFrame => self.main.push(at, elapsed),
            RuntimeStage::RenderFrame => self.render.push(at, elapsed),
            RuntimeStage::GpuFrame => self.gpu.push(at, elapsed),
            _ => {}
        }
    }

    /// Closes the previous frame. Background frames are throttled on purpose, so an interval
    /// counts only when the window was in front at both ends.
    pub(crate) fn begin_frame(
        &mut self,
        now: Instant,
        foreground: bool,
        stages: &[u64; STAGES],
        counts: SlowFrameCounts,
    ) {
        if let Some((started, true)) = self.current
            && foreground
        {
            self.frames
                .push(now, now.saturating_duration_since(started));
        }
        self.frame_count += u64::from(self.current.is_some());
        self.current = Some((now, foreground));
        for series in [
            &mut self.frames,
            &mut self.main,
            &mut self.render,
            &mut self.gpu,
        ] {
            series.expire(now);
        }
        if self
            .checkpoints
            .back()
            .is_none_or(|last| now.saturating_duration_since(last.at) >= CHECKPOINT_INTERVAL)
        {
            if self.checkpoints.len() == CHECKPOINTS {
                self.checkpoints.pop_front();
            }
            self.checkpoints
                .push_back(self.checkpoint(now, stages, counts));
        }
    }

    fn checkpoint(
        &self,
        at: Instant,
        stages: &[u64; STAGES],
        counts: SlowFrameCounts,
    ) -> Checkpoint {
        Checkpoint {
            at,
            frames: self.frame_count,
            stages: *stages,
            counts,
        }
    }

    /// Summarises the retained window against the current cumulative counters.
    pub(crate) fn summary(
        &self,
        stages: &[u64; STAGES],
        counts: SlowFrameCounts,
    ) -> Option<RecentPerformance> {
        let (now, _) = self.current?;
        let base = self
            .checkpoints
            .iter()
            .find(|checkpoint| now.saturating_duration_since(checkpoint.at) <= HISTORY_WINDOW)?;
        let frames = (self.frame_count - base.frames).max(1);
        let mut slowest: Vec<_> = RuntimeStage::ALL
            .into_iter()
            .filter(|stage| is_frame_work(*stage))
            .map(|stage| {
                let total = stages[stage as usize].saturating_sub(base.stages[stage as usize]);
                (stage, Duration::from_nanos(total / frames))
            })
            .filter(|(_, mean)| !mean.is_zero())
            .collect();
        slowest.sort_by_key(|(_, mean)| std::cmp::Reverse(*mean));
        slowest.truncate(SLOWEST);
        Some(RecentPerformance {
            covered: now.saturating_duration_since(base.at),
            frames: frame_intervals(&self.frames.sorted()),
            main: percentiles(&self.main.sorted()),
            render: percentiles(&self.render.sorted()),
            gpu: percentiles(&self.gpu.sorted()),
            slowest_stages: slowest,
            slow_frames: counts.since(base.counts),
        })
    }
}

/// Whether a stage names frame-thread work, not a whole frame, a phase, a wait or a worker.
/// GPU passes are excluded because ordinary play times only the whole GPU frame.
fn is_frame_work(stage: RuntimeStage) -> bool {
    stage.gpu_index().is_none()
        && !matches!(
            stage,
            RuntimeStage::MainFrame
                | RuntimeStage::MainPreUpdate
                | RuntimeStage::MainFixedUpdate
                | RuntimeStage::MainUpdate
                | RuntimeStage::MainPostUpdate
                | RuntimeStage::RenderFrame
                | RuntimeStage::SurfacePreparation
                | RuntimeStage::InputAge
                | RuntimeStage::InputPacingWait
                | RuntimeStage::FramePacingLateness
                | RuntimeStage::WorldService
                | RuntimeStage::TransparentWorker
        )
}

impl RuntimeStageProfiler {
    /// The last minute of timing, or `None` before the first frame or without gameplay attribution.
    #[must_use]
    pub fn recent_performance(&self) -> Option<RecentPerformance> {
        self.state.slow.as_ref()?.recent_performance()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_STAGES: [u64; STAGES] = [0; STAGES];

    /// Runs `count` focused frames of `interval` and returns the last boundary.
    fn run(history: &mut FrameHistory, start: Instant, count: u32, interval: Duration) -> Instant {
        let mut now = start;
        for _ in 0..count {
            now += interval;
            history.begin_frame(now, true, &NO_STAGES, SlowFrameCounts::default());
        }
        now
    }

    fn started(now: Instant) -> FrameHistory {
        let mut history = FrameHistory::default();
        history.begin_frame(now, true, &NO_STAGES, SlowFrameCounts::default());
        history
    }

    fn frames(history: &FrameHistory) -> FrameIntervals {
        history
            .summary(&NO_STAGES, SlowFrameCounts::default())
            .unwrap()
            .frames
            .unwrap()
    }

    #[test]
    fn one_percent_low_averages_only_the_slowest_frames() {
        let start = Instant::now();
        let mut history = started(start);
        let now = run(&mut history, start, 198, Duration::from_millis(10));
        run(&mut history, now, 2, Duration::from_millis(50));
        let frames = frames(&history);
        assert!((frames.one_percent_low_fps - 20.0).abs() < 1e-6);
        assert!((frames.average_fps - 200.0 / 2.08).abs() < 1e-6);
        assert_eq!(frames.times.median, Duration::from_millis(10));
        assert_eq!(frames.times.p99, Duration::from_millis(10));
    }

    #[test]
    fn samples_older_than_the_window_are_dropped() {
        let start = Instant::now();
        let mut history = started(start);
        let now = run(&mut history, start, 20, Duration::from_millis(500));
        run(&mut history, now, 6_100, Duration::from_millis(10));
        let recent = history
            .summary(&NO_STAGES, SlowFrameCounts::default())
            .unwrap();
        assert!((recent.frames.unwrap().average_fps - 100.0).abs() < 1e-6);
        assert!(recent.covered <= HISTORY_WINDOW);
        assert!(recent.covered >= HISTORY_WINDOW - CHECKPOINT_INTERVAL);
    }

    /// An unfocused window is throttled, which must not read as slow frames.
    #[test]
    fn background_frames_are_not_measured() {
        let start = Instant::now();
        let mut history = started(start);
        let mut now = run(&mut history, start, 10, Duration::from_millis(10));
        for foreground in [false, false, true] {
            now += Duration::from_millis(200);
            history.record(RuntimeStage::MainFrame, Duration::from_millis(150));
            history.begin_frame(now, foreground, &NO_STAGES, SlowFrameCounts::default());
        }
        assert_eq!(frames(&history).times.p99, Duration::from_millis(10));
        assert_eq!(history.main.0.len(), 1, "only the focused frame's own work");
    }

    #[test]
    fn stages_and_slow_frames_cover_only_the_window() {
        let start = Instant::now();
        let mut history = FrameHistory::default();
        let mut stages = NO_STAGES;
        stages[RuntimeStage::PackReload as usize] = 9_000_000_000;
        let before = SlowFrameCounts {
            hitches: 7,
            ..SlowFrameCounts::default()
        };
        history.begin_frame(start, true, &stages, before);
        for frame in 1..=4 {
            history.begin_frame(
                start + Duration::from_millis(10 * frame),
                true,
                &stages,
                before,
            );
        }
        for (stage, millis) in [
            (RuntimeStage::MainFrame, 40),
            (RuntimeStage::Audio, 4),
            (RuntimeStage::WorldStream, 8),
            (RuntimeStage::GpuOpaque, 80),
        ] {
            stages[stage as usize] += millis * 1_000_000;
        }
        let after = SlowFrameCounts {
            hitches: 9,
            ..before
        };
        let recent = history.summary(&stages, after).unwrap();
        assert_eq!(
            recent.slowest_stages,
            [
                (RuntimeStage::WorldStream, Duration::from_millis(2)),
                (RuntimeStage::Audio, Duration::from_millis(1)),
            ]
        );
        assert_eq!(recent.slow_frames.hitches, 2);
    }

    #[test]
    fn recording_never_allocates() {
        let start = Instant::now();
        let mut history = FrameHistory::default();
        let (_, allocations) = test_alloc::count(|| {
            let mut now = start;
            for _ in 0..SAMPLES + 10 {
                now += Duration::from_micros(500);
                history.begin_frame(now, true, &NO_STAGES, SlowFrameCounts::default());
                history.record(RuntimeStage::GpuFrame, Duration::from_micros(400));
            }
        });
        assert_eq!(allocations, 0);
    }

    #[test]
    fn a_gameplay_profiler_reports_recent_work() {
        let profiler = RuntimeStageProfiler::for_gameplay(false, None);
        assert!(profiler.recent_performance().is_none());
        profiler.begin_frame(true, false);
        profiler.record(
            RuntimeStage::MainFrame,
            Instant::now(),
            Duration::from_millis(3),
        );
        profiler.begin_frame(true, false);
        let recent = profiler.recent_performance().unwrap();
        assert_eq!(recent.main.unwrap().median, Duration::from_millis(3));
        assert!(recent.gpu.is_none());
        assert!(
            RuntimeStageProfiler::new(true)
                .recent_performance()
                .is_none()
        );
    }
}
