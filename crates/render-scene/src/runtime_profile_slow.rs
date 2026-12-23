//! Always-on attribution using bounded counters, with no formatting on fast frames.

use crate::RuntimeStage;
use crate::runtime_profile::budget_map::NAMED_IN_UPDATE;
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
const LOG_INTERVAL: Duration = Duration::from_secs(1);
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
    /// Nanoseconds per stage recorded before the main frame ended.
    pub(crate) stages: [u64; STAGES],
}

impl HardHitch {
    pub(crate) const ZERO: Self = Self {
        main: Duration::ZERO,
        between_updates: Duration::ZERO,
        stages: [0; STAGES],
    };

    pub(crate) fn add(&mut self, later: &Self) {
        self.main += later.main;
        self.between_updates += later.between_updates;
        for (total, nanos) in self.stages.iter_mut().zip(later.stages) {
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
}

impl Default for SlowFrameRecorder {
    /// Allocates only fixed-size timing state when the client starts.
    fn default() -> Self {
        Self {
            totals: std::array::from_fn(|_| AtomicU64::new(0)),
            interval_nanos: AtomicU64::new(0),
            violations: AtomicU8::new(0),
            frame: crate::runtime_profile::initialized_mutex(FrameWindow::default()),
            history: crate::runtime_profile::initialized_mutex(FrameHistory::default()),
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
            RuntimeStage::MainFrame | RuntimeStage::RenderFrame | RuntimeStage::GpuFrame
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

    /// Nanoseconds the named stages inside `MainUpdate` have taken since launch.
    pub(crate) fn named_update_nanos(&self) -> u64 {
        self.totals
            .iter()
            .zip(NAMED_IN_UPDATE)
            .filter(|(_, named)| *named)
            .map(|(total, _)| total.load(Ordering::Relaxed))
            .sum()
    }

    /// Marks the open frame as one that advanced the fixed-rate simulation.
    pub(crate) fn mark_simulation_tick(&self) {
        self.history().mark_simulation_tick();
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
                    if hard_hitch {
                        self.counts.hard_hitches += 1;
                        self.hard_hitch = Some(HardHitch {
                            main,
                            between_updates: interval.saturating_sub(main),
                            stages,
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
                    let window = delta(totals, self.baseline);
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

/// Lists the largest measured spans first; nested and concurrent spans are not additive.
fn stage_fields(samples: [u64; STAGES]) -> String {
    let mut stages: [_; STAGES] =
        std::array::from_fn(|index| (RuntimeStage::ALL[index], samples[index]));
    stages.sort_unstable_by_key(|(_, nanos)| std::cmp::Reverse(*nanos));
    let mut line = String::new();
    for (stage, nanos) in stages {
        if stage == RuntimeStage::MainFrame || nanos == 0 {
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
mod tests {
    use super::*;
    use crate::runtime_profile::history::HardHitchMeans;

    /// Taking a slow-frame snapshot must not allocate while the recorder is locked.
    #[test]
    fn slow_frame_snapshot_does_not_allocate() {
        let now = Instant::now();
        let mut frame = FrameWindow {
            started: Some(now),
            main: Some((Duration::from_millis(30), [0; STAGES])),
            ..FrameWindow::default()
        };
        let (_, allocations) = test_alloc::count(|| {
            frame.advance(
                now + Duration::from_millis(40),
                [0; STAGES],
                true,
                false,
                &at_hz(60.0),
                0,
            )
        });
        assert_eq!(allocations, 0);
    }

    /// Builds deterministic display budgets for the requested refresh rate.
    fn at_hz(hz: f64) -> FrameBudgets {
        FrameBudgets::for_interval(Duration::from_secs_f64(1.0 / hz))
    }

    /// Formats a duration for budget assertions.
    fn ms(duration: Duration) -> String {
        format!("{:.2}", duration.as_secs_f64() * 1e3)
    }

    #[test]
    fn thresholds_scale_with_refresh_rate() {
        let (high, low, fast) = (at_hz(120.0), at_hz(60.0), at_hz(240.0));
        assert_eq!(ms(high.slow), "9.17");
        assert_eq!(ms(low.slow), "18.33");
        assert_eq!(ms(fast.slow), "4.58");
        assert_eq!(
            [high.main_cpu, high.render_cpu, high.gpu].map(ms),
            ["4.00", "4.00", "6.00"]
        );
        assert_eq!(
            [low.main_cpu, low.render_cpu, low.gpu].map(ms),
            ["8.00", "8.00", "12.00"]
        );
        assert_eq!(
            [fast.main_cpu, fast.render_cpu, fast.gpu].map(ms),
            ["2.00", "2.00", "3.00"]
        );
        assert_eq!([ms(high.hitch), ms(high.hard_hitch)], ["12.50", "16.67"]);
    }

    #[test]
    fn display_interval_uses_monitor_or_slower_cap() {
        let interval = FrameBudgets::display_interval;
        assert_eq!(ms(interval(Some(120_000), None)), "8.33");
        assert_eq!(ms(interval(None, None)), "16.67");
        assert_eq!(ms(interval(Some(0), None)), "16.67");
        let cap = Duration::from_secs_f64(1.0 / 30.0);
        assert_eq!(interval(Some(144_000), Some(cap)), cap);
        assert_eq!(
            ms(interval(Some(60_000), Some(Duration::from_millis(5)))),
            "16.67"
        );
    }

    #[test]
    fn interval_trigger_follows_refresh_rate() {
        let now = Instant::now();
        for (budgets, interval, slow) in [
            (at_hz(120.0), 9.0, false),
            (at_hz(120.0), 9.3, true),
            (at_hz(60.0), 18.0, false),
            (at_hz(60.0), 18.5, true),
        ] {
            let mut frame = FrameWindow::default();
            assert_eq!(
                frame.advance(now, [0; STAGES], true, false, &budgets, 0),
                (None, None)
            );
            frame.main = Some((Duration::from_millis(1), [0; STAGES]));
            let (event, _) = frame.advance(
                now + Duration::from_secs_f64(interval / 1e3),
                [0; STAGES],
                true,
                false,
                &budgets,
                0,
            );
            assert_eq!(
                event.is_some(),
                slow,
                "{interval} ms at {:?}",
                budgets.interval
            );
            assert_eq!(frame.counts.interval, u64::from(slow));
        }
    }

    #[test]
    fn stage_budget_violations_trigger_within_the_interval() {
        let recorder = SlowFrameRecorder::default();
        recorder.set_interval(Duration::from_secs_f64(1.0 / 120.0));
        let now = Instant::now();
        assert!(recorder.begin_frame(now, true, false).0.is_none());
        assert!(
            recorder
                .record(RuntimeStage::RenderFrame, Duration::from_millis(3))
                .is_none()
        );
        let gpu = recorder.record(RuntimeStage::GpuFrame, Duration::from_millis(7));
        assert_eq!(gpu.map(|event| event.reasons()).as_deref(), Some("gpu"));
        recorder.record(RuntimeStage::MainFrame, Duration::from_millis(5));
        let event = recorder
            .begin_frame(now + Duration::from_millis(6), true, false)
            .0
            .unwrap();
        assert_eq!(event.reasons(), "main");
        recorder.record(RuntimeStage::RenderFrame, Duration::from_millis(5));
        recorder.record(RuntimeStage::MainFrame, Duration::from_millis(1));
        let event = recorder
            .begin_frame(now + Duration::from_millis(12), true, false)
            .0
            .unwrap();
        assert_eq!(event.reasons(), "render");
        recorder.record(RuntimeStage::MainFrame, Duration::from_millis(1));
        assert!(
            recorder
                .begin_frame(now + Duration::from_millis(18), true, false)
                .0
                .is_none()
        );
        let counts = recorder.counts();
        assert_eq!(
            [
                counts.slow,
                counts.main,
                counts.render,
                counts.gpu,
                counts.interval
            ],
            [3, 1, 1, 1, 0]
        );
    }

    #[test]
    fn late_completion_callbacks_do_not_count_as_slow_frames() {
        let recorder = SlowFrameRecorder::default();
        let interval = Duration::from_secs_f64(1.0 / 120.0);
        recorder.set_interval(interval);
        let now = Instant::now();
        assert!(recorder.begin_frame(now, true, false).0.is_none());
        for latency in [interval, Duration::from_millis(100)] {
            assert!(
                recorder
                    .record(RuntimeStage::GpuFrame, Duration::from_millis(2))
                    .is_none()
            );
            assert!(
                recorder
                    .record(RuntimeStage::GpuFrameCompletionLatency, latency)
                    .is_none()
            );
        }
        recorder.record(RuntimeStage::MainFrame, Duration::from_millis(1));
        assert!(
            recorder
                .begin_frame(now + interval, true, false)
                .0
                .is_none()
        );
        assert_eq!(recorder.counts(), SlowFrameCounts::default());
    }

    /// Several read-back GPU frames can land before one main-frame boundary.
    #[test]
    fn each_gpu_frame_over_budget_is_its_own_event() {
        let recorder = SlowFrameRecorder::default();
        recorder.set_interval(Duration::from_secs_f64(1.0 / 120.0));
        let now = Instant::now();
        recorder.begin_frame(now, true, false);
        for _ in 0..2 {
            assert!(
                recorder
                    .record(RuntimeStage::GpuFrame, Duration::from_millis(7))
                    .is_some()
            );
        }
        assert!(
            recorder
                .record(RuntimeStage::GpuFrame, Duration::from_millis(5))
                .is_none()
        );
        recorder.record(RuntimeStage::MainFrame, Duration::from_millis(1));
        assert!(
            recorder
                .begin_frame(now + Duration::from_millis(6), true, false)
                .0
                .is_none(),
            "GPU overruns are not folded into the CPU interval's event"
        );
        let counts = recorder.counts();
        assert_eq!([counts.slow, counts.gpu], [2, 2]);

        let mut frame = FrameWindow {
            started: Some(now),
            main: Some((Duration::from_millis(1), [0; STAGES])),
            gpu_pending: true,
            ..FrameWindow::default()
        };
        let budgets = at_hz(120.0);
        let advance = frame.advance(
            now + Duration::from_millis(6),
            [0; STAGES],
            true,
            false,
            &budgets,
            0,
        );
        assert!(advance.0.is_none());
        assert!(advance.1.unwrap().to_string().contains("violations=gpu"));
    }

    #[test]
    fn fast_frames_do_not_format_and_slow_frames_are_rate_limited() {
        let budgets = at_hz(60.0);
        let now = Instant::now();
        let mut frame = FrameWindow::default();
        let advance = |frame: &mut FrameWindow, at: u64, stages| {
            frame.advance(
                now + Duration::from_millis(at),
                stages,
                at.is_multiple_of(2),
                false,
                &budgets,
                0,
            )
        };
        assert_eq!(advance(&mut frame, 0, [0; STAGES]), (None, None));
        frame.main = Some((Duration::from_millis(4), [0; STAGES]));
        assert_eq!(advance(&mut frame, 8, [0; STAGES]), (None, None));
        let mut stages = [0; STAGES];
        stages[RuntimeStage::UiPublication as usize] = 23_000_000;
        frame.main = Some((Duration::from_millis(25), stages));
        let (_, line) = advance(&mut frame, 36, stages);
        let line = line.unwrap().to_string();
        assert!(line.contains("main_ms=25.000 between_updates_ms=3.000"));
        assert!(line.contains("violations=interval+main"));
        assert!(line.contains("ui_publication:23.000"));
        frame.main = Some((Duration::from_millis(2), [0; STAGES]));
        let (event, line) = advance(&mut frame, 66, stages);
        assert_eq!(event.unwrap().reasons, INTERVAL);
        assert!(line.is_none());
        frame.main = Some((Duration::from_millis(2), [0; STAGES]));
        let (_, line) = advance(&mut frame, 1100, stages);
        let line = line.unwrap().to_string();
        assert!(line.contains("suppressed=1"));
        assert!(line.contains("slow_frames=3"));
        assert!(line.contains("main_ms=2.000 between_updates_ms=1032.000"));
        assert_eq!([frame.counts.hitches, frame.counts.hard_hitches], [3, 1]);
    }

    /// Drives a 60 Hz recorder with explicit frame, main and stage times in milliseconds.
    struct Drive {
        recorder: SlowFrameRecorder,
        now: Instant,
    }

    impl Drive {
        fn new() -> Self {
            let recorder = SlowFrameRecorder::default();
            recorder.set_interval(Duration::from_secs_f64(1.0 / 60.0));
            let now = Instant::now();
            recorder.begin_frame(now, true, false);
            Self { recorder, now }
        }

        /// Closes the open frame; `focused` describes the next one.
        fn frame(
            &mut self,
            interval: u64,
            main: u64,
            stages: &[(RuntimeStage, u64)],
            focused: bool,
        ) {
            for (stage, millis) in stages {
                self.recorder.record(*stage, Duration::from_millis(*millis));
            }
            self.recorder
                .record(RuntimeStage::MainFrame, Duration::from_millis(main));
            self.now += Duration::from_millis(interval);
            self.recorder.begin_frame(self.now, focused, false);
        }

        fn recent(&self) -> RecentPerformance {
            self.recorder.recent_performance().unwrap()
        }
    }

    /// Ordinary and soft-hitch frames must not dilute or pollute the hard-hitch means.
    #[test]
    fn hard_hitch_means_cover_only_hard_hitches() {
        let mut drive = Drive::new();
        drive.frame(10, 5, &[(RuntimeStage::Audio, 3)], true);
        drive.frame(28, 20, &[(RuntimeStage::WorldStream, 15)], true);
        let recent = drive.recent();
        assert_eq!(recent.slow_frames.hitches, 1);
        assert_eq!(recent.hard_hitch_means, None);

        let first = [
            (RuntimeStage::Audio, 2),
            (RuntimeStage::Particles, 6),
            (RuntimeStage::UiPublication, 40),
            (RuntimeStage::WorldStream, 10),
            (RuntimeStage::MainUpdate, 60),
        ];
        drive.frame(100, 70, &first, true);
        let second = [
            (RuntimeStage::UiPublication, 4),
            (RuntimeStage::Particles, 2),
        ];
        drive.frame(50, 10, &second, true);
        drive.frame(10, 5, &[(RuntimeStage::Audio, 3)], true);
        let recent = drive.recent();
        assert_eq!(recent.slow_frames.hard_hitches, 2);
        assert_eq!(
            recent.hard_hitch_means,
            Some(HardHitchMeans {
                main: Duration::from_millis(40),
                between_updates: Duration::from_millis(35),
                slowest_stages: vec![
                    (RuntimeStage::UiPublication, Duration::from_millis(22)),
                    (RuntimeStage::WorldStream, Duration::from_millis(5)),
                    (RuntimeStage::Particles, Duration::from_millis(4)),
                ],
            })
        );
    }

    /// Work after the main frame belongs to the time between updates, not to a main stage.
    #[test]
    fn hard_hitch_stages_stop_at_the_end_of_the_main_frame() {
        let drive = Drive::new();
        drive
            .recorder
            .record(RuntimeStage::MainFrame, Duration::from_millis(5));
        drive
            .recorder
            .record(RuntimeStage::RenderSubmission, Duration::from_millis(60));
        drive
            .recorder
            .begin_frame(drive.now + Duration::from_millis(80), true, false);
        let means = drive.recent().hard_hitch_means.unwrap();
        assert_eq!(means.main, Duration::from_millis(5));
        assert_eq!(means.between_updates, Duration::from_millis(75));
        assert!(means.slowest_stages.is_empty());
    }

    /// A throttled background window stalls on purpose.
    #[test]
    fn background_hard_hitches_are_not_attributed() {
        let mut drive = Drive::new();
        for focused in [false, false, true] {
            drive.frame(200, 150, &[(RuntimeStage::PackReload, 140)], focused);
        }
        assert_eq!(drive.recorder.counts().hard_hitches, 3);
        assert_eq!(drive.recent().hard_hitch_means, None);
    }

    /// Stages of a hitch that left the window must not reappear in a later one.
    #[test]
    fn old_hard_hitches_leave_the_window() {
        let mut drive = Drive::new();
        drive.frame(200, 150, &[(RuntimeStage::PackReload, 140)], true);
        assert!(drive.recent().hard_hitch_means.is_some());
        for _ in 0..6_200 {
            drive.frame(10, 1, &[], true);
        }
        assert_eq!(drive.recent().hard_hitch_means, None);
        drive.frame(50, 30, &[(RuntimeStage::Audio, 20)], true);
        assert_eq!(
            drive.recent().hard_hitch_means,
            Some(HardHitchMeans {
                main: Duration::from_millis(30),
                between_updates: Duration::from_millis(20),
                slowest_stages: vec![(RuntimeStage::Audio, Duration::from_millis(20))],
            })
        );
    }

    #[test]
    fn attributing_a_hard_hitch_does_not_allocate() {
        let mut drive = Drive::new();
        let ((), allocations) = test_alloc::count(|| {
            drive.frame(100, 70, &[(RuntimeStage::UiPublication, 40)], true);
        });
        assert_eq!(allocations, 0);
        assert!(drive.recent().hard_hitch_means.is_some());
    }

    #[test]
    fn gameplay_recording_does_not_enable_aggregate_or_file_exports() {
        let profiler = crate::RuntimeStageProfiler::for_gameplay(false, None);
        profiler.begin_frame(true, false);
        drop(profiler.time(RuntimeStage::UiPublication));
        drop(profiler.time(RuntimeStage::MainFrame));
        assert!(!profiler.enabled());
        assert!(profiler.take_snapshot_if_due(Duration::ZERO).is_none());
    }
}
