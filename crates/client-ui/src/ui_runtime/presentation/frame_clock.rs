//! The clock a frame build reads, which records how long the built frame stays current.
//!
//! A build reads the time only through [`FrameClock`]. Reading the raw time marks the frame as
//! changing next frame; the bounded queries record the instant their answer next changes. The
//! earliest such instant is how long the frame, with every other input unchanged, would be built
//! again exactly.

use json_ui::HudCadence;
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Seconds before a surface's own end at which the clock counts as on it, against rounding.
const END_SLACK: f64 = 1e-6;

/// One build's clock, in milliseconds.
#[derive(Debug)]
pub struct FrameClock {
    now: u64,
    display: Option<HudCadence>,
    /// `now` in seconds; tests may set sub-millisecond times.
    now_seconds: f64,
    /// Draw-only glyph changes can be patched while the other deadlines still hold.
    pub(super) glyph_seed: Option<u64>,
    /// The frame repeats while the clock reads less than this; [`u64::MAX`] holds forever.
    /// Atomic only so the presentation stays `Sync`; one thread builds a frame.
    holds_until: AtomicU64,
    /// Where the read that set `holds_until` happened, for diagnostics.
    #[cfg(debug_assertions)]
    changed_by: std::sync::Mutex<Option<&'static std::panic::Location<'static>>>,
}

impl Clone for FrameClock {
    fn clone(&self) -> Self {
        Self {
            now: self.now,
            display: self.display,
            now_seconds: self.now_seconds,
            glyph_seed: self.glyph_seed,
            holds_until: AtomicU64::new(self.holds_until.load(Relaxed)),
            #[cfg(debug_assertions)]
            changed_by: std::sync::Mutex::new(self.changed_by()),
        }
    }
}

impl Default for FrameClock {
    fn default() -> Self {
        Self::new(0)
    }
}

impl super::UiPresentationRuntime {
    /// Changes only continuous motion deadlines. An unknown display retains the default cadence.
    pub fn set_hud_refresh(&mut self, refresh: Option<render_model::FrameRate>) -> bool {
        let display = refresh.map(|rate| HudCadence::from_millihertz(rate.millihertz()));
        if self.time.clock.display == display {
            return false;
        }
        self.time.clock.display = display;
        self.forget_built_frame();
        true
    }
}

impl FrameClock {
    /// A clock at `now_millis` that nothing has read yet.
    pub const fn new(now_millis: u64) -> Self {
        Self {
            now: now_millis,
            display: None,
            now_seconds: now_millis as f64 / 1_000.0,
            glyph_seed: None,
            holds_until: AtomicU64::new(u64::MAX),
            #[cfg(debug_assertions)]
            changed_by: std::sync::Mutex::new(None),
        }
    }

    /// Clears the previous build's deadlines while retaining the display cadence and allocations.
    pub fn restart(&mut self, now_millis: u64) {
        self.now = now_millis;
        self.now_seconds = now_millis as f64 / 1_000.0;
        self.glyph_seed = None;
        *self.holds_until.get_mut() = u64::MAX;
        #[cfg(debug_assertions)]
        {
            *self
                .changed_by
                .get_mut()
                .unwrap_or_else(|poison| poison.into_inner()) = None;
        }
    }

    /// The time itself. Whatever reads it may draw differently next frame.
    #[track_caller]
    pub fn millis(&self) -> u64 {
        self.changes_every_frame();
        self.now
    }

    /// [`Self::millis`] in seconds.
    #[track_caller]
    pub fn seconds(&self) -> f64 {
        self.changes_every_frame();
        self.now_seconds
    }

    /// Menu motion and preview animation report their own bounds at publication.
    pub(super) fn menu_seconds(&self) -> f64 {
        self.now_seconds
    }

    /// Shared continuous HUD sample. Separate start, end and input deadlines still win.
    #[track_caller]
    pub(super) fn hud_millis(&self) -> u64 {
        let sample = self.hud_sample(self.now);
        self.holds_until(self.cadence().next(self.now));
        sample
    }

    /// Reads the exact build time for motion whose next sample is on the HUD grid.
    #[track_caller]
    pub(super) fn motion_millis(&self) -> u64 {
        self.hud_millis();
        self.now
    }

    /// The last continuous motion sample, without subscribing a settled surface to ticks.
    pub(super) fn hud_sample(&self, now: u64) -> u64 {
        self.cadence().sample(now)
    }

    /// Grid shared by screen clocks, held paints and texture retries.
    pub(super) fn cadence(&self) -> HudCadence {
        self.display.unwrap_or_default()
    }

    /// Slow displays roll once per refresh. Faster displays sample the glyph clock on refresh.
    pub(super) fn glyph_roll(&self, now: u64) -> u64 {
        let step = super::frame::OBFUSCATION_STEP_MILLIS;
        match self.display {
            Some(grid) if grid.next(0) >= step => grid.index(now),
            Some(grid) => grid.sample(now) / step,
            None => now / step,
        }
    }

    /// Subscribe a screen without draw-only glyph patches to the next visible glyph change.
    pub(super) fn watch_glyphs(&self, seed: u64) {
        let step = super::frame::OBFUSCATION_STEP_MILLIS;
        let next = seed.saturating_add(1).saturating_mul(step);
        self.holds_until(match self.display {
            Some(grid) if grid.next(0) >= step => grid.next(self.now),
            Some(grid) => grid.next(next - 1),
            None => next,
        });
    }

    /// A clock at exactly `seconds`, for tests that step screens by fractions of a millisecond.
    #[cfg(any(test, feature = "test-support"))]
    pub fn at_seconds(seconds: f64) -> Self {
        Self {
            now_seconds: seconds,
            ..Self::new((seconds * 1_000.0) as u64)
        }
    }

    /// Whether `at` is still ahead; the answer holds until `at`.
    #[track_caller]
    pub fn before(&self, at: u64) -> bool {
        if self.now < at {
            self.holds_until(at);
            true
        } else {
            false
        }
    }

    /// Whether the clock lies in `[start, end)`; the answer holds until the next edge ahead.
    #[track_caller]
    pub fn within(&self, start: u64, end: u64) -> bool {
        if self.now < start {
            self.holds_until(start);
            false
        } else {
            self.before(end)
        }
    }

    /// Whole `step`s elapsed since `origin` (zero before it); the count holds until the next
    /// step boundary.
    #[track_caller]
    pub fn steps_since(&self, origin: u64, step: u64) -> u64 {
        self.steps_until(origin, step, |steps| Some(steps.saturating_add(1)))
    }

    /// [`Self::steps_since`] for a caller whose use of the count stays the same until the later
    /// count `next_change` returns for the current one, or forever when it returns none.
    #[track_caller]
    pub fn steps_until(
        &self,
        origin: u64,
        step: u64,
        next_change: impl FnOnce(u64) -> Option<u64>,
    ) -> u64 {
        let step = step.max(1);
        let steps = self.now.saturating_sub(origin) / step;
        if let Some(next) = next_change(steps) {
            self.holds_until(origin.saturating_add(next.saturating_mul(step)));
        }
        steps
    }

    /// Records that what was read so far draws differently from `at` on.
    #[track_caller]
    pub fn holds_until(&self, at: u64) {
        if at < self.holds_until.load(Relaxed) {
            self.holds_until.store(at, Relaxed);
            tracing::trace!(
                target: "ui_clock",
                now = self.now, until = at, source = %std::panic::Location::caller(),
                "earlier UI frame deadline"
            );
            #[cfg(debug_assertions)]
            {
                *self
                    .changed_by
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) =
                    Some(std::panic::Location::caller());
            }
        }
    }

    /// Records that what was read so far may draw differently on every frame.
    #[track_caller]
    pub fn changes_every_frame(&self) {
        self.holds_until(self.now);
    }

    /// The time for a JSON-UI paint, whose animations read it. Report through
    /// [`EngineTime::holds_until`] how long the paint's output holds; a paint that does not
    /// report is taken to change every frame.
    pub fn engine(&self) -> EngineTime<'_> {
        EngineTime {
            clock: self,
            reported: Cell::new(false),
        }
    }

    /// Whether a frame built at this clock is still current at `now_millis`.
    pub fn holds_at(&self, now_millis: u64) -> bool {
        now_millis < self.holds_until.load(Relaxed)
    }

    /// Where the read that bounds how long the frame holds happened, for diagnostics.
    #[cfg(debug_assertions)]
    pub fn changed_by(&self) -> Option<&'static std::panic::Location<'static>> {
        *self
            .changed_by
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// The time handed to one JSON-UI paint, until the paint reports how long its output holds.
#[must_use = "an unreported paint is taken to change every frame"]
pub struct EngineTime<'a> {
    clock: &'a FrameClock,
    reported: Cell<bool>,
}

impl EngineTime<'_> {
    /// The shared HUD sample, or the last of a surface's `ends` reached since it, so easing that
    /// stops between samples settles on time.
    pub(super) fn hud_seconds(&self, ends: impl Iterator<Item = f64>) -> f64 {
        let reached = self.clock.now_seconds + END_SLACK;
        let sample = self.clock.hud_sample(self.clock.now) as f64 / 1000.0;
        ends.filter(|end| *end <= reached).fold(sample, f64::max)
    }

    /// Wakes an easing surface at the next HUD sample or the first of its `ends`. A settled
    /// surface has none and waits for input.
    #[track_caller]
    pub(super) fn hud_transition(self, ends: impl Iterator<Item = f64>) {
        self.reported.set(true);
        if let Some(end) = ends.min_by(f64::total_cmp) {
            self.clock.hud_millis();
            self.clock
                .holds_until(((end - END_SLACK) * 1_000.0).ceil() as u64);
        }
    }

    /// The paint's time in seconds.
    pub fn seconds(&self) -> f64 {
        self.clock.now_seconds
    }

    /// Reports the time in seconds until which the paint's output holds while its other inputs
    /// do, infinite once settled; none when it changes every frame.
    #[track_caller]
    pub fn holds_until(self, seconds: Option<f64>) {
        self.reported.set(true);
        match seconds {
            // Compare in the same units as the animator. Multiplication can round an
            // exact grid edge just above its millisecond, or a later end down to it.
            Some(seconds) => {
                let ms = (seconds * 1_000.0) as u64;
                let later = ms as f64 / 1_000.0 < seconds;
                self.clock.holds_until(ms.saturating_add(u64::from(later)));
            }
            None => self.clock.changes_every_frame(),
        }
    }
}

impl Drop for EngineTime<'_> {
    fn drop(&mut self) {
        if !self.reported.get() {
            self.clock.changes_every_frame();
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl super::UiPresentationRuntime {
    /// Sets the clock screens paint at, for tests that drive screens without a build.
    pub fn set_menu_seconds(&mut self, seconds: f64) {
        self.time.clock.restart((seconds * 1_000.0) as u64);
        self.time.clock.now_seconds = seconds;
    }

    /// The clock screens paint at, in seconds.
    pub fn menu_seconds(&self) -> f64 {
        self.time.clock.now_seconds
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fast display samples the slower glyph clock without adding a second wakeup.
    #[test]
    fn glyph_deadlines_match_the_first_refresh_with_a_new_seed() {
        for (rate, expected) in [(75_000, 75), (144_000, 100), (240_000, 100)] {
            let mut clock = FrameClock {
                display: Some(HudCadence::from_millihertz(rate)),
                ..FrameClock::default()
            };
            let mut seed = clock.glyph_roll(0);
            clock.watch_glyphs(seed);
            for now in 1..=1_000 {
                let current = clock.glyph_roll(now);
                assert_eq!(clock.holds_at(now), current == seed);
                if current != seed {
                    assert_eq!(clock.hud_sample(now), now);
                    clock.restart(now);
                    clock.watch_glyphs(current);
                    seed = current;
                }
            }
            assert_eq!(seed, expected);
        }
    }

    #[test]
    fn untouched_clock_holds_forever_and_raw_reads_change_next_frame() {
        let clock = FrameClock::new(100);
        assert!(clock.holds_at(u64::MAX - 1));
        assert_eq!(clock.millis(), 100);
        assert!(
            !clock.holds_at(100),
            "a raw read rebuilds even within the same millisecond"
        );
    }

    #[test]
    fn bounded_reads_hold_until_their_answer_changes() {
        let clock = FrameClock::new(100);
        assert!(clock.before(150));
        assert!(!clock.within(120, 130));
        assert!(clock.holds_at(119) && !clock.holds_at(120));
        let clock = FrameClock::new(100);
        assert_eq!(clock.steps_since(10, 50), 1);
        assert!(clock.holds_at(109) && !clock.holds_at(110));
        let clock = FrameClock::new(100);
        assert!(!clock.before(100) && clock.holds_at(u64::MAX - 1));
    }

    #[test]
    fn step_counts_hold_until_the_count_their_reader_names() {
        let clock = FrameClock::new(100);
        assert_eq!(clock.steps_until(10, 50, |_| None), 1);
        assert!(clock.holds_at(u64::MAX - 1));
        assert_eq!(clock.steps_until(10, 50, |steps| Some(steps + 3)), 1);
        assert!(clock.holds_at(209) && !clock.holds_at(210));
        let clock = FrameClock::new(5);
        assert_eq!(clock.steps_since(10, 50), 0, "zero before the origin");
        assert!(clock.holds_at(59) && !clock.holds_at(60));
    }

    #[test]
    fn unreported_paints_change_every_frame() {
        let clock = FrameClock::new(5);
        clock.engine().holds_until(Some(f64::INFINITY));
        assert!(clock.holds_at(u64::MAX - 1));
        let _ = clock.engine();
        assert!(!clock.holds_at(5));
        let clock = FrameClock::new(5);
        clock.engine().holds_until(None);
        assert!(!clock.holds_at(5));
    }

    /// An end between two samples is a deadline and then a sample of its own.
    #[test]
    fn easing_wakes_and_samples_at_an_end_between_hud_samples() {
        let ends = [1.201, 1.3];
        let clock = FrameClock::new(1_200);
        let time = clock.engine();
        assert_eq!(time.hud_seconds(ends.into_iter()), 1.2);
        time.hud_transition(ends.into_iter());
        assert!(clock.holds_at(1_200) && !clock.holds_at(1_201));
        // The frame after the end may come late, but still before the next sample.
        let clock = FrameClock::new(1_203);
        let time = clock.engine();
        assert_eq!(time.hud_seconds(ends.into_iter()), 1.201);
        time.hud_transition(ends.into_iter().skip(1));
        assert!(clock.holds_at(1_207) && !clock.holds_at(1_208));
        let clock = FrameClock::new(1_203);
        clock.engine().hud_transition(std::iter::empty());
        assert!(clock.holds_at(u64::MAX - 1));
    }

    /// The frame that builds is the first whose own time in seconds reaches the paint's end.
    #[test]
    fn paints_hold_until_the_first_millisecond_that_reaches_their_end() {
        for (seconds, first) in [
            (2.015, 2_015),
            (2.999_99, 3_000),
            (3.0, 3_000),
            (3.000_4, 3_001),
        ] {
            let clock = FrameClock::new(1_000);
            clock.engine().holds_until(Some(seconds));
            assert!(clock.holds_at(first - 1), "{seconds}");
            assert!(!clock.holds_at(first), "{seconds}");
            assert!(FrameClock::new(first).now_seconds >= seconds);
        }
        let clock = FrameClock::new(1_000);
        clock.engine().holds_until(Some(1.0));
        assert!(!clock.holds_at(1_000), "an end already reached builds next");
    }
}
