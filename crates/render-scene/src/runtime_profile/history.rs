//! The last minute of focused frame timing, kept in fixed buffers for player reports. Gameplay
//! is summarised apart from menus and loading screens, which run under their own frame cap.

use super::replay::{Counters, ReplayCounts, Snapshot};
use super::{
    RuntimeStage, RuntimeStageProfiler,
    budget_map::{FrameLane, StageMeans, StageScope},
};
use crate::{SlowFrameCounts, runtime_profile_slow::HardHitch};
use render_model::{FrameRateContext, RefreshCapFrames, UiPublication, UiPublicationCounts};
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
/// Stages listed as the slowest of ordinary frames; hard hitches list all of theirs.
const SLOWEST: usize = 5;
/// One entry per [`FrameRateContext`].
const CONTEXTS: usize = FrameRateContext::Gameplay as usize + 1;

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

/// Menu and loading frames inside the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuFrames {
    pub covered: Duration,
    pub intervals: FrameIntervals,
}

/// Timing over the last [`HISTORY_WINDOW`], or as much of it as was recorded.
#[derive(Clone, Debug, PartialEq)]
pub struct RecentPerformance {
    /// The frames everything but `menus` describes: gameplay, or menus and loading screens when
    /// the window holds no gameplay.
    pub context: FrameRateContext,
    /// Menu and loading frames left out of the rest; `None` without any.
    pub menus: Option<MenuFrames>,
    /// Focused time measured; background time inside the window is left out.
    pub covered: Duration,
    pub frames: Option<FrameIntervals>,
    pub main: Option<Percentiles>,
    /// `main` split by whether the frame advanced the fixed-rate simulation.
    pub main_non_tick: Option<FrameTimes>,
    pub main_tick: Option<FrameTimes>,
    /// Inclusive main-stage means over measured tick frames, slowest first.
    pub tick_stages: Vec<(RuntimeStage, Duration)>,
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
    pub fast_replay: ReplayCounts,
    pub raw_hal: ReplayCounts,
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
    /// Render-thread and between-update stages timed after it, which explain `between_updates`.
    pub stages_after_main: Vec<(RuntimeStage, Duration)>,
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
    context: FrameRateContext,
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
    fn push(&mut self, at: Instant, elapsed: Duration, frame: &Boundary) {
        if self.0.len() == SAMPLES {
            self.0.pop_front();
        }
        self.0.push_back(Sample {
            at,
            micros: u32::try_from(elapsed.as_micros()).unwrap_or(u32::MAX),
            tick: frame.tick,
            context: frame.context,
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

/// The time `intervals` add up to; the oldest may start just before the window.
fn covered(intervals: &[u32]) -> Duration {
    let total: u64 = intervals.iter().map(|micros| u64::from(*micros)).sum();
    Duration::from_micros(total).min(HISTORY_WINDOW)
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

/// Counters summed over closed focused frames of one context only.
#[derive(Clone, Copy, Debug)]
struct Totals {
    frames: u64,
    tick_frames: u64,
    tick_stages: [u64; STAGES],
    stages: [u64; STAGES],
    counts: SlowFrameCounts,
    hard_hitches: HardHitch,
    ui_publications: UiPublicationCounts,
}

/// Focused totals at one moment; two of them bound a window.
#[derive(Clone, Copy, Debug)]
struct Checkpoint {
    replay: Snapshot,
    at: Instant,
    focused: [Totals; CONTEXTS],
}

/// A frame boundary with the recorder's counters there, which include background frames.
#[derive(Debug)]
struct Boundary {
    at: Instant,
    /// Whether the frame it began is focused and visible.
    foreground: bool,
    /// Whether that frame has advanced the fixed-rate simulation.
    tick: bool,
    /// Gameplay only while all of that frame has been.
    context: FrameRateContext,
    /// That frame's main update, once finished.
    main: Option<Duration>,
    /// How that frame's UI was published, once it was.
    ui_publication: Option<UiPublication>,
    stages: [u64; STAGES],
    counts: SlowFrameCounts,
}

#[derive(Debug)]
pub(crate) struct FrameHistory {
    pub(crate) replay: std::sync::Arc<Counters>,
    frames: Series,
    main: Series,
    between_updates: Series,
    /// Schedule time alone feeds dynamic resolution and refresh-cap detection.
    render: Series,
    /// The report also counts deferred submission, present and poll on the render thread.
    render_thread: Series,
    awaiting_tail: bool,
    gpu: Series,
    checkpoints: VecDeque<Checkpoint>,
    current: Option<Boundary>,
    context: FrameRateContext,
    focused: [Totals; CONTEXTS],
}

impl Default for FrameHistory {
    /// Allocates every buffer up front so recording never does.
    fn default() -> Self {
        Self {
            replay: Default::default(),
            frames: Series::default(),
            main: Series::default(),
            between_updates: Series::default(),
            render: Series::default(),
            render_thread: Series::default(),
            awaiting_tail: false,
            gpu: Series::default(),
            checkpoints: VecDeque::with_capacity(CHECKPOINTS),
            current: None,
            context: FrameRateContext::Gameplay,
            focused: [Totals {
                frames: 0,
                tick_frames: 0,
                tick_stages: [0; STAGES],
                stages: [0; STAGES],
                counts: SlowFrameCounts::default(),
                hard_hitches: HardHitch::ZERO,
                ui_publications: UiPublicationCounts::default(),
            }; CONTEXTS],
        }
    }
}

impl FrameHistory {
    /// Keeps whole-frame measurements of focused frames; other stages only have totals.
    pub(crate) fn record(&mut self, stage: RuntimeStage, elapsed: Duration) {
        // The render thread closes its tail before its next frame, but the main thread may
        // already have opened a new frame with a different focus or menu state.
        if stage == RuntimeStage::RenderTail {
            if std::mem::take(&mut self.awaiting_tail)
                && let Some(sample) = self.render_thread.0.back_mut()
            {
                let micros = u32::try_from(elapsed.as_micros()).unwrap_or(u32::MAX);
                sample.micros = sample.micros.saturating_add(micros);
            }
            return;
        }
        if stage == RuntimeStage::RenderFrame {
            self.awaiting_tail = self.current.as_ref().is_some_and(|frame| frame.foreground);
        }
        let Some(frame) = self.current.as_mut().filter(|frame| frame.foreground) else {
            return;
        };
        let series = match stage {
            RuntimeStage::MainFrame => {
                frame.main = Some(elapsed);
                &mut self.main
            }
            RuntimeStage::RenderFrame => {
                self.render_thread.push(frame.at, elapsed, frame);
                &mut self.render
            }
            RuntimeStage::GpuFrame => &mut self.gpu,
            _ => return,
        };
        series.push(frame.at, elapsed, frame);
    }

    /// Sets what the player sees from now on. A frame that shows a menu at all is a menu frame.
    pub(crate) fn set_context(&mut self, context: FrameRateContext) {
        self.context = context;
        if context == FrameRateContext::Menus
            && let Some(frame) = &mut self.current
        {
            frame.context = context;
        }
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
            self.frames.push(now, interval, started);
            if let Some(main) = started.main {
                self.between_updates
                    .push(now, interval.saturating_sub(main), started);
            }
            let focused = &mut self.focused[started.context as usize];
            focused.frames += 1;
            let tick = started.tick && started.main.is_some();
            focused.tick_frames += u64::from(tick);
            for (index, total) in focused.stages.iter_mut().enumerate() {
                let delta = stages[index].saturating_sub(started.stages[index]);
                *total += delta;
                if tick {
                    focused.tick_stages[index] += delta;
                }
            }
            focused.counts.add(counts.since(started.counts));
            if let Some(hard_hitch) = hard_hitch {
                focused.hard_hitches.add(hard_hitch);
            }
            if let Some(publication) = started.ui_publication {
                focused.ui_publications.record(publication);
            }
        }
        self.current = Some(Boundary {
            at: now,
            foreground,
            tick: false,
            context: self.context,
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
            &mut self.render_thread,
            &mut self.gpu,
        ] {
            series.expire(now);
        }
        if self.checkpoints.back().is_none_or(|last| {
            now.saturating_duration_since(last.at) >= CHECKPOINT_INTERVAL
                || self.frames_since(last) >= (SAMPLES / 2) as u64
        }) {
            if self.checkpoints.len() == CHECKPOINTS {
                self.checkpoints.pop_front();
            }
            self.checkpoints.push_back(Checkpoint {
                replay: self.replay.snapshot(),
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
        let since = |total: fn(&Totals) -> u64| -> u64 {
            let contexts = self.focused.iter().zip(&base.focused);
            contexts.map(|(now, base)| total(now) - total(base)).sum()
        };
        let frames = since(|totals| totals.frames);
        let surface = since(|totals| totals.stages[SURFACE]);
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

    /// Both contexts consume space in the same interval ring.
    fn frames_since(&self, checkpoint: &Checkpoint) -> u64 {
        self.focused
            .iter()
            .zip(&checkpoint.focused)
            .map(|(now, before)| now.frames - before.frames)
            .sum()
    }

    /// Summarises the closed focused frames in the retained window, gameplay before menus.
    pub(crate) fn summary(&self) -> Option<RecentPerformance> {
        let now = self.current.as_ref()?.at;
        // Start at the first checkpoint whose complete interval still fits in the ring.
        // Intervals are stamped at their end, individual stage samples at their start.
        let base = self.checkpoints.iter().find(|checkpoint| {
            now.saturating_duration_since(checkpoint.at) <= HISTORY_WINDOW
                && self.frames_since(checkpoint) <= self.frames.0.len() as u64
        })?;
        let intervals_in = |series: &Series, context| {
            series.sorted_where(|sample| sample.context == context && sample.at > base.at)
        };
        let menus = intervals_in(&self.frames, FrameRateContext::Menus);
        let gameplay = intervals_in(&self.frames, FrameRateContext::Gameplay);
        let (context, intervals, menus) = if gameplay.is_empty() && !menus.is_empty() {
            (FrameRateContext::Menus, menus, Vec::new())
        } else {
            (FrameRateContext::Gameplay, gameplay, menus)
        };
        let in_window =
            |sample: &Sample| sample.context == context && sample.at >= base.at && sample.at < now;
        let sorted = |series: &Series| series.sorted_where(in_window);
        let between_updates = frame_times(&intervals_in(&self.between_updates, context));
        let main_split = |tick| {
            frame_times(
                &self
                    .main
                    .sorted_where(|sample| in_window(sample) && sample.tick == tick),
            )
        };
        let (fast_replay, raw_hal) = self.replay.snapshot().since(base.replay);
        let (focused, base) = (
            &self.focused[context as usize],
            &base.focused[context as usize],
        );
        let frames = (focused.frames - base.frames).max(1);
        Some(RecentPerformance {
            fast_replay,
            raw_hal,
            context,
            menus: frame_intervals(&menus).map(|intervals| MenuFrames {
                covered: covered(&menus),
                intervals,
            }),
            covered: covered(&intervals),
            frames: frame_intervals(&intervals),
            main: percentiles(&sorted(&self.main)),
            main_non_tick: main_split(false),
            main_tick: main_split(true),
            tick_stages: slowest_stages(
                &focused.tick_stages,
                &base.tick_stages,
                (focused.tick_frames - base.tick_frames).max(1),
                |stage| stage.lane() == FrameLane::Main && stage != RuntimeStage::MainFrame,
            ),
            between_updates,
            render: percentiles(&sorted(&self.render_thread)),
            gpu: percentiles(&sorted(&self.gpu)),
            stage_means: StageMeans::new(
                std::array::from_fn(|stage| {
                    Duration::from_nanos((focused.stages[stage] - base.stages[stage]) / frames)
                }),
                between_updates.map_or(Duration::ZERO, |times| times.mean),
            ),
            slowest_stages: {
                let mut slowest = slowest_stages(
                    &focused.stages,
                    &base.stages,
                    frames,
                    RuntimeStage::is_frame_work,
                );
                slowest.truncate(SLOWEST);
                slowest
            },
            slow_frames: focused.counts.since(base.counts),
            hard_hitch_means: focused.hard_hitch_means(base),
            ui_publications: focused.ui_publications.since(base.ui_publications),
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
            slowest_stages: slowest_stages(
                &total.stages,
                &base.stages,
                count,
                RuntimeStage::is_frame_work,
            ),
            stages_after_main: slowest_stages(
                &total.stages_after_main,
                &base.stages_after_main,
                count,
                |stage| {
                    matches!(stage.lane(), FrameLane::FrameOverhead | FrameLane::Render)
                        && stage.scope() != StageScope::LaneTotal
                },
            ),
        })
    }
}

/// The measured stages that `listed` keeps, by mean time over `frames` frames since `base`,
/// slowest first.
fn slowest_stages(
    total: &[u64; STAGES],
    base: &[u64; STAGES],
    frames: u64,
    listed: fn(RuntimeStage) -> bool,
) -> Vec<(RuntimeStage, Duration)> {
    let mut slowest: Vec<_> = RuntimeStage::ALL
        .into_iter()
        .filter(|stage| listed(*stage))
        .map(|stage| {
            let total = total[stage as usize] - base[stage as usize];
            (stage, Duration::from_nanos(total / frames))
        })
        .filter(|(_, mean)| !mean.is_zero())
        .collect();
    slowest.sort_by_key(|(_, mean)| std::cmp::Reverse(*mean));
    slowest
}

impl RuntimeStageProfiler {
    /// The last minute of timing, or `None` before the first frame or without gameplay attribution.
    #[must_use]
    pub fn recent_performance(&self) -> Option<RecentPerformance> {
        self.state.slow.as_ref()?.recent_performance()
    }

    /// Sets whether gameplay or menus and loading screens are shown, before the main frame ends.
    pub fn set_frame_context(&self, context: FrameRateContext) {
        if let Some(slow) = &self.state.slow {
            slow.set_context(context);
        }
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
mod tests;
