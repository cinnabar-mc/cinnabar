//! Always-on attribution using bounded counters, with no formatting on fast frames.

use crate::RuntimeStage;
use crate::runtime_profile::history::{FrameHistory, FrameMeans, RecentPerformance};
use std::fmt::Write;
use std::{
    sync::{
        Mutex,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    time::Duration,
};
use web_time::Instant;

const STAGES: usize = RuntimeStage::ALL.len();
const SURFACE: usize = RuntimeStage::SurfacePreparation as usize;
const LOG_INTERVAL: Duration = Duration::from_secs(1);
/// Stages shorter than this cannot explain a slow frame, so its line leaves them out.
const MIN_LISTED_NANOS: u64 = 50_000;
/// Display rate assumed until the window reports its monitor.
const DEFAULT_REFRESH_HZ: f64 = 60.0;
/// Per-frame (p99) stage budgets at 120 Hz; other rates scale them by 120/H.
const MAIN_CPU_AT_120HZ: Duration = Duration::from_millis(4);
const RENDER_CPU_AT_120HZ: Duration = Duration::from_millis(4);
const GPU_AT_120HZ: Duration = Duration::from_millis(6);

const INTERVAL: u8 = 1;
const MAIN: u8 = 1 << 1;
const RENDER: u8 = 1 << 2;
const GPU: u8 = 1 << 3;
const REASONS: [(u8, &str); 4] = [
    (INTERVAL, "interval"),
    (MAIN, "main"),
    (RENDER, "render"),
    (GPU, "gpu"),
];

/// Per-frame limits for one display interval T.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameBudgets {
    pub interval: Duration,
    /// A start-to-start interval over 1.1T is a slow frame.
    pub slow: Duration,
    /// Over 1.5T is a hitch; 2T or more is a hard hitch.
    pub hitch: Duration,
    pub hard_hitch: Duration,
    pub main_cpu: Duration,
    pub render_cpu: Duration,
    pub gpu: Duration,
}

impl FrameBudgets {
    #[must_use]
    pub fn for_interval(interval: Duration) -> Self {
        let scale = interval.as_secs_f64() * 120.0;
        Self {
            interval,
            slow: interval.mul_f64(1.1),
            hitch: interval.mul_f64(1.5),
            hard_hitch: interval.saturating_mul(2),
            main_cpu: MAIN_CPU_AT_120HZ.mul_f64(scale),
            render_cpu: RENDER_CPU_AT_120HZ.mul_f64(scale),
            gpu: GPU_AT_120HZ.mul_f64(scale),
        }
    }

    /// The paced display interval: the monitor's refresh period, or a slower frame cap.
    #[must_use]
    pub fn display_interval(
        refresh_millihertz: Option<u32>,
        frame_cap: Option<Duration>,
    ) -> Duration {
        let refresh = Duration::from_secs_f64(
            refresh_millihertz
                .filter(|rate| *rate > 0)
                .map_or(1.0 / DEFAULT_REFRESH_HZ, |rate| 1_000.0 / f64::from(rate)),
        );
        frame_cap.map_or(refresh, |cap| cap.max(refresh))
    }

    fn for_nanos(nanos: u64) -> Self {
        Self::for_interval(if nanos == 0 {
            Self::display_interval(None, None)
        } else {
            Duration::from_nanos(nanos)
        })
    }
}

/// Cumulative slow-frame events; text is rate-limited, but every event is counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SlowFrameCounts {
    pub slow: u64,
    pub interval: u64,
    pub main: u64,
    pub render: u64,
    pub gpu: u64,
    pub hitches: u64,
    pub hard_hitches: u64,
}

impl SlowFrameCounts {
    fn record(&mut self, reasons: u8) {
        self.slow += 1;
        for (bit, count) in [
            (INTERVAL, &mut self.interval),
            (MAIN, &mut self.main),
            (RENDER, &mut self.render),
            (GPU, &mut self.gpu),
        ] {
            *count += u64::from(reasons & bit != 0);
        }
    }

    /// Adds the events in `later`.
    pub(crate) const fn add(&mut self, later: Self) {
        let Self {
            slow,
            interval,
            main,
            render,
            gpu,
            hitches,
            hard_hitches,
        } = later;
        self.slow += slow;
        self.interval += interval;
        self.main += main;
        self.render += render;
        self.gpu += gpu;
        self.hitches += hitches;
        self.hard_hitches += hard_hitches;
    }

    /// Events counted after `earlier`.
    #[must_use]
    pub const fn since(self, earlier: Self) -> Self {
        Self {
            slow: self.slow - earlier.slow,
            interval: self.interval - earlier.interval,
            main: self.main - earlier.main,
            render: self.render - earlier.render,
            gpu: self.gpu - earlier.gpu,
            hitches: self.hitches - earlier.hitches,
            hard_hitches: self.hard_hitches - earlier.hard_hitches,
        }
    }
}

/// One slow frame, kept in the bounded trace even when its text is suppressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlowFrameEvent {
    pub frame_id: u64,
    pub hard_hitch: bool,
    pub reasons: u8,
    pub frame: Duration,
}

impl SlowFrameEvent {
    pub fn reasons(&self) -> String {
        reason_list(self.reasons)
    }
}

/// Where one or more hard-hitch frames spent their time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HardHitch {
    pub(crate) main: Duration,
    pub(crate) between_updates: Duration,
    /// Drawable-acquisition waits that ended by the frame's close; they overlap the other times.
    pub(crate) surface_wait: Duration,
    /// Nanoseconds per stage recorded before the main frame ended, then until the next began.
    pub(crate) stages: [u64; STAGES],
    pub(crate) stages_after_main: [u64; STAGES],
}

impl HardHitch {
    pub(crate) const ZERO: Self = Self {
        main: Duration::ZERO,
        between_updates: Duration::ZERO,
        surface_wait: Duration::ZERO,
        stages: [0; STAGES],
        stages_after_main: [0; STAGES],
    };

    pub(crate) fn add(&mut self, later: &Self) {
        self.main += later.main;
        self.between_updates += later.between_updates;
        self.surface_wait += later.surface_wait;
        for (total, nanos) in self.stages.iter_mut().zip(later.stages) {
            *total += nanos;
        }
        let after = self.stages_after_main.iter_mut();
        for (total, nanos) in after.zip(later.stages_after_main) {
            *total += nanos;
        }
    }
}

#[derive(Debug)]
pub struct SlowFrameRecorder {
    totals: [AtomicU64; STAGES],
    /// Display interval in nanoseconds; zero until the window reports one.
    interval_nanos: AtomicU64,
    /// Render budget violations since the last frame boundary.
    violations: AtomicU8,
    frame: Mutex<FrameWindow>,
    history: Mutex<FrameHistory>,
    pub(crate) replay: std::sync::Arc<crate::runtime_profile::replay::Counters>,
}

impl Default for SlowFrameRecorder {
    /// Allocates only fixed-size timing state when the client starts.
    fn default() -> Self {
        let history = FrameHistory::default();
        Self {
            replay: std::sync::Arc::clone(&history.replay),
            totals: std::array::from_fn(|_| AtomicU64::new(0)),
            interval_nanos: AtomicU64::new(0),
            violations: AtomicU8::new(0),
            frame: crate::runtime_profile::initialized_mutex(FrameWindow::default()),
            history: crate::runtime_profile::initialized_mutex(history),
        }
    }
}

#[derive(Debug)]
struct FrameWindow {
    started: Option<Instant>,
    baseline: [u64; STAGES],
    main: Option<(Duration, [u64; STAGES])>,
    focused: bool,
    occluded: bool,
    last_log: Option<Instant>,
    suppressed: u64,
    sequence: u64,
    counts: SlowFrameCounts,
    /// The frame just closed, when it was a hard hitch.
    hard_hitch: Option<HardHitch>,
    /// GPU overruns since the last line, counted on arrival.
    gpu_pending: bool,
}

impl Default for FrameWindow {
    fn default() -> Self {
        Self {
            started: None,
            baseline: [0; STAGES],
            main: None,
            focused: false,
            occluded: false,
            last_log: None,
            suppressed: 0,
            sequence: 0,
            counts: SlowFrameCounts::default(),
            hard_hitch: None,
            gpu_pending: false,
        }
    }
}

impl SlowFrameRecorder {
    /// Counts GPU execution overruns separately from the current CPU frame.
    /// Completion latency stays informational because polling can delay callbacks.
    pub fn record(&self, stage: RuntimeStage, elapsed: Duration) -> Option<SlowFrameEvent> {
        let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        self.totals[stage as usize].fetch_add(nanos, Ordering::Relaxed);
        if matches!(
            stage,
            RuntimeStage::MainFrame
                | RuntimeStage::RenderFrame
                | RuntimeStage::RenderTail
                | RuntimeStage::GpuFrame
        ) {
            self.history().record(stage, elapsed);
        }
        match stage {
            RuntimeStage::MainFrame => {
                let totals = self.snapshot();
                let mut frame = self
                    .frame
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                frame.main = Some((elapsed, delta(totals, frame.baseline)));
            }
            RuntimeStage::RenderFrame if elapsed > self.budgets().render_cpu => {
                self.violations.fetch_or(RENDER, Ordering::Relaxed);
            }
            RuntimeStage::GpuFrame if elapsed > self.budgets().gpu => {
                let mut frame = self
                    .frame
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                frame.counts.record(GPU);
                frame.gpu_pending = true;
                return Some(SlowFrameEvent {
                    frame_id: 0,
                    hard_hitch: false,
                    reasons: GPU,
                    frame: elapsed,
                });
            }
            _ => {}
        }
        None
    }

    pub fn set_interval(&self, interval: Duration) {
        let nanos = u64::try_from(interval.as_nanos()).unwrap_or(u64::MAX);
        self.interval_nanos.store(nanos, Ordering::Relaxed);
    }

    pub fn interval(&self) -> Duration {
        Duration::from_nanos(self.interval_nanos.load(Ordering::Relaxed))
    }

    fn budgets(&self) -> FrameBudgets {
        FrameBudgets::for_nanos(self.interval_nanos.load(Ordering::Relaxed))
    }

    pub fn counts(&self) -> SlowFrameCounts {
        self.frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .counts
    }

    /// Returns cumulative totals, allowing render and worker spans to overlap safely.
    fn snapshot(&self) -> [u64; STAGES] {
        std::array::from_fn(|index| self.totals[index].load(Ordering::Relaxed))
    }

    /// Nanoseconds the stages marked in `named` have taken since launch.
    pub(crate) fn named_nanos(&self, named: &[bool; STAGES]) -> u64 {
        self.totals
            .iter()
            .zip(named)
            .filter(|(_, named)| **named)
            .map(|(total, _)| total.load(Ordering::Relaxed))
            .sum()
    }

    /// Sets whether gameplay or menus and loading screens are shown.
    pub(crate) fn set_context(&self, context: render_model::FrameRateContext) {
        self.history().set_context(context);
    }

    /// Marks the open frame as one that advanced the fixed-rate simulation.
    pub(crate) fn mark_simulation_tick(&self) {
        self.history().mark_simulation_tick();
    }

    /// Keeps how the open frame's UI was published.
    pub(crate) fn record_ui_publication(&self, publication: render_model::UiPublication) {
        self.history().record_ui_publication(publication);
    }

    /// Attributes the preceding start-to-start interval before resetting its baseline.
    pub fn begin_frame(
        &self,
        now: Instant,
        focused: bool,
        occluded: bool,
    ) -> (Option<SlowFrameEvent>, Option<SlowFrameReport>) {
        let totals = self.snapshot();
        let budgets = self.budgets();
        let violations = self.violations.swap(0, Ordering::Relaxed);
        let mut frame = self
            .frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let outcome = frame.advance(now, totals, focused, occluded, &budgets, violations);
        let counts = frame.counts;
        let hard_hitch = frame.hard_hitch.take();
        drop(frame);
        self.history().begin_frame(
            now,
            focused && !occluded,
            &totals,
            counts,
            hard_hitch.as_ref(),
        );
        outcome
    }

    fn history(&self) -> std::sync::MutexGuard<'_, FrameHistory> {
        self.history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Summarises the retained history, or `None` before the first frame.
    pub fn recent_performance(&self) -> Option<RecentPerformance> {
        self.history().summary()
    }

    /// Averages the focused frames since `since`, or `None` without any.
    pub fn frame_means(&self, since: Instant) -> Option<FrameMeans> {
        self.history().frame_means(since)
    }

    /// Typical focused frames since about `since`, or `None` without any.
    pub fn refresh_cap_frames(&self, since: Instant) -> Option<render_model::RefreshCapFrames> {
        self.history().refresh_cap_frames(since)
    }
}

impl FrameWindow {
    /// Counts every slow interval and snapshots at most one report per second without formatting.
    fn advance(
        &mut self,
        now: Instant,
        totals: [u64; STAGES],
        focused: bool,
        occluded: bool,
        budgets: &FrameBudgets,
        violations: u8,
    ) -> (Option<SlowFrameEvent>, Option<SlowFrameReport>) {
        let outcome =
            self.started
                .zip(self.main.take())
                .map_or((None, None), |(started, (main, stages))| {
                    let interval = now.saturating_duration_since(started);
                    self.counts.hitches += u64::from(interval > budgets.hitch);
                    let hard_hitch = interval >= budgets.hard_hitch;
                    let window = delta(totals, self.baseline);
                    if hard_hitch {
                        self.counts.hard_hitches += 1;
                        self.hard_hitch = Some(HardHitch {
                            main,
                            between_updates: interval.saturating_sub(main),
                            surface_wait: Duration::from_nanos(window[SURFACE]),
                            stages,
                            stages_after_main: delta(window, stages),
                        });
                    }
                    let mut reasons = violations;
                    if interval > budgets.slow {
                        reasons |= INTERVAL;
                    }
                    if main > budgets.main_cpu {
                        reasons |= MAIN;
                    }
                    let event = (reasons != 0).then(|| {
                        self.counts.record(reasons);
                        SlowFrameEvent {
                            frame_id: self.sequence,
                            hard_hitch,
                            reasons,
                            frame: interval,
                        }
                    });
                    if std::mem::take(&mut self.gpu_pending) {
                        reasons |= GPU;
                    }
                    if reasons == 0 {
                        return (None, None);
                    }
                    if self
                        .last_log
                        .is_some_and(|last| now.saturating_duration_since(last) < LOG_INTERVAL)
                    {
                        self.suppressed += 1;
                        return (event, None);
                    }
                    self.last_log = Some(now);
                    let suppressed = std::mem::take(&mut self.suppressed);
                    (
                        event,
                        Some(SlowFrameReport {
                            sequence: self.sequence,
                            budgets: *budgets,
                            interval,
                            main,
                            reasons,
                            focused: self.focused,
                            occluded: self.occluded,
                            suppressed,
                            counts: self.counts,
                            stages,
                            window,
                        }),
                    )
                });
        self.sequence += 1;
        self.started = Some(now);
        self.baseline = totals;
        self.focused = focused;
        self.occluded = occluded;
        outcome
    }
}

/// Fixed-size report copied while locked and formatted by the diagnostics writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlowFrameReport {
    sequence: u64,
    budgets: FrameBudgets,
    interval: Duration,
    main: Duration,
    reasons: u8,
    focused: bool,
    occluded: bool,
    suppressed: u64,
    counts: SlowFrameCounts,
    stages: [u64; STAGES],
    window: [u64; STAGES],
}

impl std::fmt::Display for SlowFrameReport {
    /// Formats only owned samples, without accessing the live recorder.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "CINNABAR_SLOW_FRAME frame={} refresh_hz={:.2} threshold_ms={:.2} frame_ms={:.3} main_ms={:.3} between_updates_ms={:.3} violations={} focused={} occluded={} suppressed={} slow_frames={} hitches={} hard_hitches={} main_stages={} window_stages={} scope=overlapping",
            self.sequence,
            1.0 / self.budgets.interval.as_secs_f64(),
            self.budgets.slow.as_secs_f64() * 1e3,
            self.interval.as_secs_f64() * 1e3,
            self.main.as_secs_f64() * 1e3,
            self.interval.saturating_sub(self.main).as_secs_f64() * 1e3,
            reason_list(self.reasons),
            self.focused,
            self.occluded,
            self.suppressed,
            self.counts.slow,
            self.counts.hitches,
            self.counts.hard_hitches,
            stage_fields(self.stages),
            stage_fields(self.window)
        )
    }
}

/// Joins the violated budgets, for example `interval+gpu`.
fn reason_list(reasons: u8) -> String {
    let mut list = String::new();
    for (bit, name) in REASONS {
        if reasons & bit != 0 {
            if !list.is_empty() {
                list.push('+');
            }
            list.push_str(name);
        }
    }
    list
}

/// Computes window durations from cumulative counters without draining other consumers.
fn delta(totals: [u64; STAGES], baseline: [u64; STAGES]) -> [u64; STAGES] {
    std::array::from_fn(|index| totals[index].wrapping_sub(baseline[index]))
}

/// Lists the largest measured spans first, leaving out those under [`MIN_LISTED_NANOS`]; nested and
/// concurrent spans are not additive.
fn stage_fields(samples: [u64; STAGES]) -> String {
    let mut stages: [_; STAGES] =
        std::array::from_fn(|index| (RuntimeStage::ALL[index], samples[index]));
    stages.sort_unstable_by_key(|(_, nanos)| std::cmp::Reverse(*nanos));
    let mut line = String::new();
    for (stage, nanos) in stages {
        if stage == RuntimeStage::MainFrame || nanos < MIN_LISTED_NANOS {
            continue;
        }
        if !line.is_empty() {
            line.push(',');
        }
        let _ = write!(line, "{}:{:.3}", stage.name(), nanos as f64 / 1e6);
    }
    if line.is_empty() {
        line.push_str("none");
    }
    line
}

#[cfg(test)]
mod tests;
