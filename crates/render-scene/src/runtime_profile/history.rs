//! The last minute of focused frame timing, kept in fixed buffers for player reports.

use super::{RuntimeStage, RuntimeStageProfiler, budget_map::StageMeans};
use crate::{SlowFrameCounts, runtime_profile_slow::HardHitch};
use render_model::{RefreshCapFrames, UiPublication, UiPublicationCounts};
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
/// Stages listed for hard hitches.
const HARD_HITCH_SLOWEST: usize = 3;

/// Median and 99th percentile of one per-frame measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Percentiles {
    pub median: Duration,
    pub p99: Duration,
}

/// The spread of one measurement over the frames that have it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameTimes {
    pub frames: usize,
    pub mean: Duration,
    pub times: Percentiles,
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
    /// Focused time measured; background time inside the window is left out.
    pub covered: Duration,
    pub frames: Option<FrameIntervals>,
    pub main: Option<Percentiles>,
    /// `main` split by whether the frame advanced the fixed-rate simulation.
    pub main_non_tick: Option<FrameTimes>,
    pub main_tick: Option<FrameTimes>,
    /// Each frame's interval less its main update.
    pub between_updates: Option<FrameTimes>,
    pub render: Option<Percentiles>,
    /// `None` when the adapter cannot time GPU frames.
    pub gpu: Option<Percentiles>,
    pub stage_means: StageMeans,
    /// Frame-thread stages by mean time per frame, slowest first; nested stages overlap.
    pub slowest_stages: Vec<(RuntimeStage, Duration)>,
    pub slow_frames: SlowFrameCounts,
    /// `None` without a hard hitch in the window.
    pub hard_hitch_means: Option<HardHitchMeans>,
    /// How the focused frames' UI was published, whichever screen it showed.
    pub ui_publications: UiPublicationCounts,
}

/// Mean times per hard hitch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardHitchMeans {
    pub main: Duration,
    /// The rest of the interval, such as waiting for the render thread.
    pub between_updates: Duration,
    /// Render-thread wait for a drawable, which overlaps the other times.
    pub surface_wait: Duration,
    /// Stages timed before the main frame ended, slowest first; nested stages overlap.
    pub slowest_stages: Vec<(RuntimeStage, Duration)>,
}

/// Mean times of recent focused frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameMeans {
    pub frames: usize,
    pub interval: Duration,
    pub main: Option<Duration>,
    pub render: Option<Duration>,
    /// `None` when no GPU frame was timed.
    pub gpu: Option<Duration>,
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    /// The frame boundary the measurement followed.
    at: Instant,
    micros: u32,
    /// Whether the frame advanced the fixed-rate simulation.
    tick: bool,
}

#[derive(Debug)]
struct Series(VecDeque<Sample>);

impl Default for Series {
    fn default() -> Self {
        Self(VecDeque::with_capacity(SAMPLES))
    }
}

impl Series {
    /// Evicts the oldest sample rather than growing.
    fn push(&mut self, at: Instant, elapsed: Duration, tick: bool) {
        if self.0.len() == SAMPLES {
            self.0.pop_front();
        }
        self.0.push_back(Sample {
            at,
            micros: u32::try_from(elapsed.as_micros()).unwrap_or(u32::MAX),
            tick,
        });
    }

    fn expire(&mut self, now: Instant) {
        while self
            .0
            .front()
            .is_some_and(|sample| now.saturating_duration_since(sample.at) > HISTORY_WINDOW)
        {
            self.0.pop_front();
        }
    }

    /// The count and mean of samples stamped at or after `since`.
    fn mean_since(&self, since: Instant) -> Option<(usize, Duration)> {
        let (count, total) = self
            .0
            .iter()
            .rev()
            .take_while(|sample| sample.at >= since)
            .fold((0_usize, 0_u64), |(count, total), sample| {
                (count + 1, total + u64::from(sample.micros))
            });
        (count > 0).then(|| (count, Duration::from_micros(total / count as u64)))
    }

    /// The nearest-rank median of samples stamped at or after `since`.
    fn median_since(&self, since: Instant) -> Option<Duration> {
        let mut samples: Vec<_> = self
            .0
            .iter()
            .rev()
            .take_while(|sample| sample.at >= since)
            .map(|sample| sample.micros)
            .collect();
        let middle = samples.len().checked_sub(1)? / 2;
        let (_, median, _) = samples.select_nth_unstable(middle);
        Some(Duration::from_micros(u64::from(*median)))
    }

    fn sorted(&self) -> Vec<u32> {
        self.sorted_where(|_| true)
    }

    fn sorted_where(&self, keep: impl Fn(&Sample) -> bool) -> Vec<u32> {
        let mut samples: Vec<_> = self
            .0
            .iter()
            .filter(|sample| keep(sample))
            .map(|sample| sample.micros)
            .collect();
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

fn frame_times(sorted: &[u32]) -> Option<FrameTimes> {
    let times = percentiles(sorted)?;
    let total: u64 = sorted.iter().map(|micros| u64::from(*micros)).sum();
    Some(FrameTimes {
        frames: sorted.len(),
        mean: Duration::from_micros(total / sorted.len() as u64),
        times,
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

/// Counters summed over closed focused frames only.
#[derive(Clone, Copy, Debug)]
struct Totals {
    frames: u64,
    stages: [u64; STAGES],
    counts: SlowFrameCounts,
    hard_hitches: HardHitch,
    ui_publications: UiPublicationCounts,
}

/// Focused totals at one moment; two of them bound a window.
#[derive(Clone, Copy, Debug)]
struct Checkpoint {
    at: Instant,
    focused: Totals,
}

/// A frame boundary with the recorder's counters there, which include background frames.
#[derive(Debug)]
struct Boundary {
    at: Instant,
    /// Whether the frame it began is focused and visible.
    foreground: bool,
    /// Whether that frame has advanced the fixed-rate simulation.
    tick: bool,
    /// That frame's main update, once finished.
    main: Option<Duration>,
    /// How that frame's UI was published, once it was.
    ui_publication: Option<UiPublication>,
    stages: [u64; STAGES],
    counts: SlowFrameCounts,
}

#[derive(Debug)]
pub(crate) struct FrameHistory {
    frames: Series,
    main: Series,
    between_updates: Series,
    render: Series,
    gpu: Series,
    checkpoints: VecDeque<Checkpoint>,
    current: Option<Boundary>,
    focused: Totals,
}

impl Default for FrameHistory {
    /// Allocates every buffer up front so recording never does.
    fn default() -> Self {
        Self {
            frames: Series::default(),
            main: Series::default(),
            between_updates: Series::default(),
            render: Series::default(),
            gpu: Series::default(),
            checkpoints: VecDeque::with_capacity(CHECKPOINTS),
            current: None,
            focused: Totals {
                frames: 0,
                stages: [0; STAGES],
                counts: SlowFrameCounts::default(),
                hard_hitches: HardHitch::ZERO,
                ui_publications: UiPublicationCounts::default(),
            },
        }
    }
}

impl FrameHistory {
    /// Keeps whole-frame measurements of focused frames; other stages only have totals.
    pub(crate) fn record(&mut self, stage: RuntimeStage, elapsed: Duration) {
        let Some(frame) = self.current.as_mut().filter(|frame| frame.foreground) else {
            return;
        };
        let series = match stage {
            RuntimeStage::MainFrame => {
                frame.main = Some(elapsed);
                &mut self.main
            }
            RuntimeStage::RenderFrame => &mut self.render,
            RuntimeStage::GpuFrame => &mut self.gpu,
            _ => return,
        };
        series.push(frame.at, elapsed, frame.tick);
    }

    /// Marks the open frame, before its main update is recorded.
    pub(crate) fn mark_simulation_tick(&mut self) {
        if let Some(frame) = &mut self.current {
            frame.tick = true;
        }
    }

    /// Keeps how the open frame's UI was published until the frame closes.
    pub(crate) fn record_ui_publication(&mut self, publication: UiPublication) {
        if let Some(frame) = &mut self.current {
            frame.ui_publication = Some(publication);
        }
    }

    /// Closes the previous frame. Background frames are throttled on purpose, so an interval
    /// counts only when the window was in front at both ends. `hard_hitch` is that frame's
    /// attribution, given exactly when `counts` gained a hard hitch.
    pub(crate) fn begin_frame(
        &mut self,
        now: Instant,
        foreground: bool,
        stages: &[u64; STAGES],
        counts: SlowFrameCounts,
        hard_hitch: Option<&HardHitch>,
    ) {
        if let Some(started) = &self.current
            && started.foreground
            && foreground
        {
            let interval = now.saturating_duration_since(started.at);
            self.frames.push(now, interval, started.tick);
            if let Some(main) = started.main {
                self.between_updates
                    .push(now, interval.saturating_sub(main), started.tick);
            }
            self.focused.frames += 1;
            for (index, total) in self.focused.stages.iter_mut().enumerate() {
                *total += stages[index].saturating_sub(started.stages[index]);
            }
            self.focused.counts.add(counts.since(started.counts));
            if let Some(hard_hitch) = hard_hitch {
                self.focused.hard_hitches.add(hard_hitch);
            }
            if let Some(publication) = started.ui_publication {
                self.focused.ui_publications.record(publication);
            }
        }
        self.current = Some(Boundary {
            at: now,
            foreground,
            tick: false,
            main: None,
            ui_publication: None,
            stages: *stages,
            counts,
        });
        for series in [
            &mut self.frames,
            &mut self.main,
            &mut self.between_updates,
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
            self.checkpoints.push_back(Checkpoint {
                at: now,
                focused: self.focused,
            });
        }
    }

    /// Averages the focused frames recorded since `since`, without allocating.
    pub(crate) fn frame_means(&self, since: Instant) -> Option<FrameMeans> {
        let (frames, interval) = self.frames.mean_since(since)?;
        let mean = |series: &Series| series.mean_since(since).map(|(_, mean)| mean);
        Some(FrameMeans {
            frames,
            interval,
            main: mean(&self.main),
            render: mean(&self.render),
            gpu: mean(&self.gpu),
        })
    }

    /// Typical focused frames since the first checkpoint at or after `since`.
    pub(crate) fn refresh_cap_frames(&self, since: Instant) -> Option<RefreshCapFrames> {
        const SURFACE: usize = RuntimeStage::SurfacePreparation as usize;
        let base = self
            .checkpoints
            .iter()
            .find(|checkpoint| checkpoint.at >= since)?;
        let frames = self.focused.frames - base.focused.frames;
        let surface = self.focused.stages[SURFACE] - base.focused.stages[SURFACE];
        Some(RefreshCapFrames {
            frames: usize::try_from(frames).unwrap_or(usize::MAX),
            interval: self.frames.median_since(base.at)?,
            main: self.main.median_since(base.at),
            render: self.render.median_since(base.at),
            gpu: self.gpu.median_since(base.at),
            between_updates: self.between_updates.median_since(base.at),
            surface_wait: Duration::from_nanos(surface.checked_div(frames)?),
        })
    }

    /// Summarises the closed focused frames in the retained window.
    pub(crate) fn summary(&self) -> Option<RecentPerformance> {
        let now = self.current.as_ref()?.at;
        let base = &self
            .checkpoints
            .iter()
            .find(|checkpoint| now.saturating_duration_since(checkpoint.at) <= HISTORY_WINDOW)?
            .focused;
        let frames = (self.focused.frames - base.frames).max(1);
        let intervals = self.frames.sorted();
        let between_updates = frame_times(&self.between_updates.sorted());
        let main_split = |tick| frame_times(&self.main.sorted_where(|sample| sample.tick == tick));
        let covered: u64 = intervals.iter().map(|micros| u64::from(*micros)).sum();
        Some(RecentPerformance {
            // The oldest interval may start just before the window.
            covered: Duration::from_micros(covered).min(HISTORY_WINDOW),
            frames: frame_intervals(&intervals),
            main: percentiles(&self.main.sorted()),
            main_non_tick: main_split(false),
            main_tick: main_split(true),
            between_updates,
            render: percentiles(&self.render.sorted()),
            gpu: percentiles(&self.gpu.sorted()),
            stage_means: StageMeans::new(
                std::array::from_fn(|stage| {
                    Duration::from_nanos((self.focused.stages[stage] - base.stages[stage]) / frames)
                }),
                between_updates.map_or(Duration::ZERO, |times| times.mean),
            ),
            slowest_stages: slowest_stages(&self.focused.stages, &base.stages, frames, SLOWEST),
            slow_frames: self.focused.counts.since(base.counts),
            hard_hitch_means: self.focused.hard_hitch_means(base),
            ui_publications: self.focused.ui_publications.since(base.ui_publications),
        })
    }
}

impl Totals {
    fn hard_hitch_means(&self, base: &Self) -> Option<HardHitchMeans> {
        let count = self.counts.hard_hitches - base.counts.hard_hitches;
        let divisor = u32::try_from(count).unwrap_or(u32::MAX);
        let (total, base) = (&self.hard_hitches, &base.hard_hitches);
        (count > 0).then(|| HardHitchMeans {
            main: (total.main - base.main) / divisor,
            between_updates: (total.between_updates - base.between_updates) / divisor,
            surface_wait: (total.surface_wait - base.surface_wait) / divisor,
            slowest_stages: slowest_stages(&total.stages, &base.stages, count, HARD_HITCH_SLOWEST),
        })
    }
}

/// Up to `limit` stages by mean time over `frames` frames since `base`, slowest first.
fn slowest_stages(
    total: &[u64; STAGES],
    base: &[u64; STAGES],
    frames: u64,
    limit: usize,
) -> Vec<(RuntimeStage, Duration)> {
    let mut slowest: Vec<_> = RuntimeStage::ALL
        .into_iter()
        .filter(|stage| stage.is_frame_work())
        .map(|stage| {
            let total = total[stage as usize] - base[stage as usize];
            (stage, Duration::from_nanos(total / frames))
        })
        .filter(|(_, mean)| !mean.is_zero())
        .collect();
    slowest.sort_by_key(|(_, mean)| std::cmp::Reverse(*mean));
    slowest.truncate(limit);
    slowest
}

impl RuntimeStageProfiler {
    /// The last minute of timing, or `None` before the first frame or without gameplay attribution.
    #[must_use]
    pub fn recent_performance(&self) -> Option<RecentPerformance> {
        self.state.slow.as_ref()?.recent_performance()
    }

    /// Records how the current main frame's UI was published.
    pub fn record_ui_publication(&self, publication: UiPublication) {
        if let Some(slow) = &self.state.slow {
            slow.record_ui_publication(publication);
        }
    }

    /// Mean times of the focused frames since `since`, or `None` without any.
    #[must_use]
    pub fn frame_means(&self, since: Instant) -> Option<FrameMeans> {
        self.state.slow.as_ref()?.frame_means(since)
    }

    /// Typical focused frames since about `since`, for detecting a refresh-rate cap.
    #[must_use]
    pub fn refresh_cap_frames(&self, since: Instant) -> Option<RefreshCapFrames> {
        self.state.slow.as_ref()?.refresh_cap_frames(since)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FrameLane;
    use render_model::UiRebuildCause;

    const NO_STAGES: [u64; STAGES] = [0; STAGES];

    /// Runs `count` focused frames of `interval` and returns the last boundary.
    fn run(history: &mut FrameHistory, start: Instant, count: u32, interval: Duration) -> Instant {
        let mut now = start;
        for _ in 0..count {
            now += interval;
            history.begin_frame(now, true, &NO_STAGES, SlowFrameCounts::default(), None);
        }
        now
    }

    fn started(now: Instant) -> FrameHistory {
        let mut history = FrameHistory::default();
        history.begin_frame(now, true, &NO_STAGES, SlowFrameCounts::default(), None);
        history
    }

    fn frames(history: &FrameHistory) -> FrameIntervals {
        history.summary().unwrap().frames.unwrap()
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
        let recent = history.summary().unwrap();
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
        let mut stages = NO_STAGES;
        let mut counts = SlowFrameCounts::default();
        for foreground in [false, false, true] {
            now += Duration::from_millis(200);
            history.record(RuntimeStage::MainFrame, Duration::from_millis(150));
            stages[RuntimeStage::WorldStream as usize] += 100_000_000;
            counts.slow += 1;
            counts.hitches += 1;
            history.begin_frame(now, foreground, &stages, counts, None);
        }
        stages[RuntimeStage::Audio as usize] += 11_000_000;
        counts.slow += 1;
        history.begin_frame(now + Duration::from_millis(10), true, &stages, counts, None);

        let recent = history.summary().unwrap();
        assert_eq!(recent.covered, Duration::from_millis(110));
        assert_eq!(recent.frames.unwrap().times.p99, Duration::from_millis(10));
        assert_eq!(
            recent.slowest_stages,
            [(RuntimeStage::Audio, Duration::from_millis(1))],
            "11 focused frames share the focused work"
        );
        assert_eq!(
            recent.slow_frames,
            SlowFrameCounts {
                slow: 1,
                ..SlowFrameCounts::default()
            }
        );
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
        history.begin_frame(start, true, &stages, before, None);
        for frame in 1..=3 {
            history.begin_frame(
                start + Duration::from_millis(10 * frame),
                true,
                &stages,
                before,
                None,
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
        history.begin_frame(
            start + Duration::from_millis(40),
            true,
            &stages,
            after,
            None,
        );
        let recent = history.summary().unwrap();
        assert_eq!(
            recent.slowest_stages,
            [
                (RuntimeStage::WorldStream, Duration::from_millis(2)),
                (RuntimeStage::Audio, Duration::from_millis(1)),
            ]
        );
        assert_eq!(recent.slow_frames.hitches, 2);
    }

    /// Simulation ticks land on a few frames, whose extra work a combined median would hide.
    #[test]
    fn tick_frames_are_measured_apart_from_the_rest() {
        let start = Instant::now();
        let mut history = started(start);
        let mut now = start;
        for frame in 0..10 {
            let tick = frame % 5 == 0;
            if tick {
                history.mark_simulation_tick();
            }
            let main = Duration::from_millis(if tick { 6 } else { 2 });
            history.record(RuntimeStage::MainFrame, main);
            now += Duration::from_millis(8);
            history.begin_frame(now, true, &NO_STAGES, SlowFrameCounts::default(), None);
        }
        let recent = history.summary().unwrap();
        let times = |frames, millis| {
            let time = Duration::from_millis(millis);
            Some(FrameTimes {
                frames,
                mean: time,
                times: Percentiles {
                    median: time,
                    p99: time,
                },
            })
        };
        assert_eq!(recent.main_non_tick, times(8, 2));
        assert_eq!(recent.main_tick, times(2, 6));
        assert_eq!(
            recent.between_updates,
            Some(FrameTimes {
                frames: 10,
                mean: Duration::from_micros(5_200),
                times: Percentiles {
                    median: Duration::from_millis(6),
                    p99: Duration::from_millis(6),
                },
            })
        );
    }

    /// The gap needs both ends of a frame, so an unfinished or background frame has none.
    #[test]
    fn time_between_updates_needs_a_finished_focused_frame() {
        let start = Instant::now();
        let mut history = started(start);
        let mut now = run(&mut history, start, 1, Duration::from_millis(8));
        assert_eq!(history.summary().unwrap().between_updates, None);
        for foreground in [false, true] {
            history.record(RuntimeStage::MainFrame, Duration::from_millis(2));
            now += Duration::from_millis(200);
            history.begin_frame(
                now,
                foreground,
                &NO_STAGES,
                SlowFrameCounts::default(),
                None,
            );
        }
        assert_eq!(history.summary().unwrap().between_updates, None);
    }

    /// Main work no top-level stage timed must show up without anyone listing it.
    #[test]
    fn untimed_main_work_is_reported_as_unattributed() {
        let start = Instant::now();
        let mut history = started(start);
        let mut stages = NO_STAGES;
        for (stage, millis) in [
            (RuntimeStage::MainFrame, 10),
            (RuntimeStage::MainUpdate, 7),
            (RuntimeStage::WorldStream, 4),
        ] {
            stages[stage as usize] = millis * 1_000_000;
        }
        history.record(RuntimeStage::MainFrame, Duration::from_millis(10));
        history.begin_frame(
            start + Duration::from_millis(12),
            true,
            &stages,
            SlowFrameCounts::default(),
            None,
        );
        let means = history.summary().unwrap().stage_means;
        assert_eq!(
            means.unattributed(FrameLane::Main),
            Some(Duration::from_millis(3))
        );
        assert_eq!(
            means.lane_total(FrameLane::FrameOverhead),
            Some(Duration::from_millis(2))
        );
    }

    /// Only closed focused frames inside the window count, each once.
    #[test]
    fn ui_publications_cover_only_focused_frames_in_the_window() {
        let start = Instant::now();
        let mut history = started(start);
        let built = |cause: UiRebuildCause| UiPublication::Built(cause.into());
        let mut now = start;
        let mut frame = |history: &mut FrameHistory, publication, foreground| {
            history.record_ui_publication(publication);
            now += Duration::from_millis(10);
            history.begin_frame(
                now,
                foreground,
                &NO_STAGES,
                SlowFrameCounts::default(),
                None,
            );
        };
        frame(&mut history, built(UiRebuildCause::Viewport), true);
        for _ in 0..6_200 {
            frame(&mut history, UiPublication::PoseOnly, true);
        }
        let before = history.summary().unwrap().ui_publications;
        assert_eq!(before.built, 0, "the first build left the window");
        assert_eq!(before.repeated, 0);

        frame(&mut history, built(UiRebuildCause::PlayerState), true);
        frame(&mut history, UiPublication::Repeated, true);
        for foreground in [false, false, true] {
            frame(&mut history, built(UiRebuildCause::Animation), foreground);
        }
        history.record_ui_publication(UiPublication::Repeated);
        let counts = history.summary().unwrap().ui_publications;
        assert_eq!([counts.built, counts.repeated], [1, 1]);
        assert_eq!(counts.caused_by(UiRebuildCause::PlayerState), 1);
        assert_eq!(counts.caused_by(UiRebuildCause::Animation), 0);
        assert_eq!(counts.caused_by(UiRebuildCause::Viewport), 0);
    }

    #[test]
    fn recording_never_allocates() {
        let start = Instant::now();
        let mut history = FrameHistory::default();
        let (_, allocations) = test_alloc::count(|| {
            let mut now = start;
            for _ in 0..SAMPLES + 10 {
                now += Duration::from_micros(500);
                history.begin_frame(now, true, &NO_STAGES, SlowFrameCounts::default(), None);
                history.mark_simulation_tick();
                history
                    .record_ui_publication(UiPublication::Built(UiRebuildCause::Animation.into()));
                history.record(RuntimeStage::MainFrame, Duration::from_micros(300));
                history.record(RuntimeStage::GpuFrame, Duration::from_micros(400));
            }
        });
        assert_eq!(allocations, 0);
    }

    /// Means must describe only the requested focused frames, without allocating on the frame path.
    #[test]
    fn frame_means_cover_only_focused_frames_since_the_start_time() {
        let start = Instant::now();
        let mut history = started(start);
        history.record(RuntimeStage::GpuFrame, Duration::from_millis(90));
        let since =
            run(&mut history, start, 5, Duration::from_millis(50)) + Duration::from_nanos(1);
        assert_eq!(history.frame_means(since), None);
        let mut now = since;
        for millis in [10, 20, 30] {
            now += Duration::from_millis(millis);
            history.begin_frame(now, true, &NO_STAGES, SlowFrameCounts::default(), None);
            history.record(RuntimeStage::MainFrame, Duration::from_millis(millis / 2));
            history.record(RuntimeStage::RenderFrame, Duration::from_millis(4));
        }
        for foreground in [false, false, true] {
            now += Duration::from_millis(400);
            history.begin_frame(
                now,
                foreground,
                &NO_STAGES,
                SlowFrameCounts::default(),
                None,
            );
            if !foreground {
                history.record(RuntimeStage::MainFrame, Duration::from_millis(300));
            }
        }
        let (means, allocations) = test_alloc::count(|| history.frame_means(since));
        assert_eq!(allocations, 0);
        assert_eq!(
            means,
            Some(FrameMeans {
                frames: 3,
                interval: Duration::from_millis(20),
                main: Some(Duration::from_millis(10)),
                render: Some(Duration::from_millis(4)),
                gpu: None,
            })
        );
        history.record(RuntimeStage::GpuFrame, Duration::from_millis(6));
        assert_eq!(
            history.frame_means(since).unwrap().gpu,
            Some(Duration::from_millis(6))
        );
    }

    /// The surface wait must cover the same frames as the medians, not the whole minute.
    #[test]
    fn refresh_cap_frames_describe_only_the_requested_stretch() {
        let start = Instant::now();
        let mut history = started(start);
        let mut stages = NO_STAGES;
        let mut now = start;
        let mut since = start;
        for (count, interval, surface) in [(200, 20, 1), (300, 10, 4)] {
            since = now;
            for _ in 0..count {
                history.record(RuntimeStage::MainFrame, Duration::from_millis(3));
                history.record(RuntimeStage::RenderFrame, Duration::from_millis(2));
                history.record(RuntimeStage::GpuFrame, Duration::from_millis(1));
                now += Duration::from_millis(interval);
                stages[RuntimeStage::SurfacePreparation as usize] += surface * 1_000_000;
                history.begin_frame(now, true, &stages, SlowFrameCounts::default(), None);
            }
        }
        assert_eq!(
            history.refresh_cap_frames(since),
            Some(RefreshCapFrames {
                frames: 300,
                interval: Duration::from_millis(10),
                main: Some(Duration::from_millis(3)),
                render: Some(Duration::from_millis(2)),
                gpu: Some(Duration::from_millis(1)),
                between_updates: Some(Duration::from_millis(7)),
                surface_wait: Duration::from_millis(4),
            })
        );
        assert_eq!(
            history.refresh_cap_frames(now + Duration::from_nanos(1)),
            None
        );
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
