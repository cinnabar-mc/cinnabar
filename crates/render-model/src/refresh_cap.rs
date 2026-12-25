//! Detects a driver or display holding frames at the refresh rate with VSync off.

use std::time::Duration;

use crate::{FrameRate, PresentModeKind, PresentationIntent};

/// Slower reports are not real desktop refresh rates.
const MIN_REFRESH_MILLIHERTZ: u32 = 30_000;
/// A frame cap must exceed the refresh rate by this much, in percent, to be ruled out.
const CAP_CLEARANCE_PERCENT: u64 = 105;
/// Fewer frames may be a startup or resize transient.
const MIN_FRAMES: usize = 60;
/// How far a held median frame may sit from the refresh period, as a share of it.
const PERIOD_TOLERANCE: f64 = 0.04;
/// A processor whose median fills this share of the period may be setting the pace itself.
const BUSY_SHARE: f64 = 0.85;
/// A surface wait this long shows presentation blocking on its own.
const LONG_SURFACE_WAIT: Duration = Duration::from_micros(1_500);
/// A shorter surface wait counts when the main thread also waits [`LONG_UPDATE_GAP`].
const SHORT_SURFACE_WAIT: Duration = Duration::from_millis(1);
const LONG_UPDATE_GAP: Duration = Duration::from_micros(1_500);

/// What presentation was asked for while frames were measured.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RefreshCapRequest {
    pub intent: PresentationIntent,
    pub mode: PresentModeKind,
    /// The client's own frame-rate ceiling.
    pub frame_cap: Option<FrameRate>,
    pub refresh: Option<FrameRate>,
}

impl RefreshCapRequest {
    /// The refresh period frames are free to beat. `None` when VSync, the client's own cap or an
    /// unknown display could explain frames at the refresh rate.
    #[must_use]
    pub fn beatable_period(self) -> Option<Duration> {
        let refresh = self
            .refresh
            .filter(|rate| rate.millihertz() >= MIN_REFRESH_MILLIHERTZ)?;
        let tearing = self.mode == PresentModeKind::Immediate
            && matches!(
                self.intent,
                PresentationIntent::LowLatency | PresentationIntent::TearFree
            );
        let clear = self.frame_cap.is_none_or(|cap| {
            u64::from(cap.millihertz()) * 100
                > u64::from(refresh.millihertz()) * CAP_CLEARANCE_PERCENT
        });
        (tearing && clear).then(|| Duration::from_nanos(refresh.period_nanos()))
    }
}

/// Median times of one stretch of focused frames.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RefreshCapFrames {
    pub frames: usize,
    pub interval: Duration,
    pub main: Option<Duration>,
    pub render: Option<Duration>,
    pub gpu: Option<Duration>,
    /// The interval less its main update.
    pub between_updates: Option<Duration>,
    /// Mean wait for a drawable.
    pub surface_wait: Duration,
}

impl RefreshCapFrames {
    /// Whether presentation alone held these frames at `period`. An unmeasured processor may be
    /// the real limit, so it rules the answer out.
    #[must_use]
    pub fn held_at(&self, period: Duration) -> bool {
        let at_refresh =
            self.interval.abs_diff(period).as_secs_f64() <= period.as_secs_f64() * PERIOD_TOLERANCE;
        let idle = [self.main, self.render, self.gpu]
            .into_iter()
            .all(|time| time.is_some_and(|time| time < period.mul_f64(BUSY_SHARE)));
        let waiting = self.surface_wait >= LONG_SURFACE_WAIT
            || self.surface_wait >= SHORT_SURFACE_WAIT
                && self
                    .between_updates
                    .is_some_and(|gap| gap >= LONG_UPDATE_GAP);
        self.frames >= MIN_FRAMES && at_refresh && idle && waiting
    }
}

/// Keeps the latest reading through menus and background play, where frames prove nothing.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RefreshCapMonitor {
    period: Option<Duration>,
    /// When frames last became free to beat the refresh rate.
    since: Option<Duration>,
    next_evaluation: Duration,
    /// Consecutive readings against a held rate.
    misses: u32,
    held: bool,
}

impl RefreshCapMonitor {
    /// How much recent play one reading covers.
    pub const WINDOW: Duration = Duration::from_secs(5);
    pub const EVALUATION: Duration = Duration::from_secs(1);
    /// Misses that withdraw a detection, so one uneven stretch does not.
    pub const MISSES_TO_CLEAR: u32 = 5;

    #[must_use]
    pub const fn held(&self) -> bool {
        self.held
    }

    /// Takes a reading when one is due. `measurable` is whether only `request` limits frames now;
    /// `frames` measures the play since a time on `now`'s clock.
    pub fn update(
        &mut self,
        now: Duration,
        request: RefreshCapRequest,
        measurable: bool,
        frames: impl FnOnce(Duration) -> Option<RefreshCapFrames>,
    ) {
        let period = request.beatable_period();
        if self.period != period {
            *self = Self {
                period,
                ..Self::default()
            };
        }
        let Some(period) = period.filter(|_| measurable) else {
            self.since = None;
            return;
        };
        let since = *self.since.get_or_insert(now);
        if now < self.next_evaluation.max(since + Self::WINDOW) {
            return;
        }
        self.next_evaluation = now + Self::EVALUATION;
        let Some(frames) = frames(now - Self::WINDOW) else {
            return;
        };
        if frames.held_at(period) {
            self.held = true;
            self.misses = 0;
        } else {
            self.misses += 1;
            if self.misses >= Self::MISSES_TO_CLEAR {
                self.held = false;
                self.misses = 0;
            }
        }
    }
}

#[cfg(test)]
#[path = "refresh_cap/tests.rs"]
mod tests;
