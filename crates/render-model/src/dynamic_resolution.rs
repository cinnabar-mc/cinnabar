//! Clock-free world resolution control from measured frame times.

use std::time::Duration;

/// Percentages offered below the ceiling; each step removes 22-28% of the pixels.
const LADDER: [u8; 5] = [85, 75, 65, 57, 50];
/// The ceiling and every ladder entry.
const MAX_LEVELS: usize = LADDER.len() + 1;
/// Smaller steps cost a reallocation for little gain.
const LARGEST_FIRST_STEP_PERCENT: u16 = 90;

/// Shares of the frame budget.
const MISSED_INTERVAL: f64 = 1.08;
const GPU_OVER: f64 = 0.92;
const CPU_FITS: f64 = 0.90;
const GPU_TARGET: f64 = 0.85;
/// Shares of the earlier time that count as an improvement.
const USEFUL_INTERVAL: f64 = 0.97;
const USEFUL_GPU: f64 = 0.95;

const MAX_DROP_LEVELS: usize = 2;
const DROP_AFTER: Duration = Duration::from_millis(500);
const RAISE_AFTER: Duration = Duration::from_secs(5);
/// Clocks and display gaps can hide GPU headroom, so a steady level is retried after this long.
const PROBE_AFTER: Duration = Duration::from_secs(30);
const RAISE_TRIAL: Duration = Duration::from_secs(10);
/// Covers resized textures, late GPU readbacks and recovering occlusion history.
const SETTLE: Duration = Duration::from_millis(250);
const FIRST_BACKOFF: Duration = Duration::from_secs(30);
const MAX_BACKOFF: Duration = Duration::from_secs(240);

/// What bounds the world resolution; any change restarts at the ceiling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResolutionLimits {
    pub ceiling: u8,
    pub floor: u8,
    pub output: [u32; 2],
    pub budget: Duration,
}

/// Mean frame times over [`DynamicResolution::WINDOW`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameEvidence {
    pub interval: Duration,
    /// The longer of the main and render threads, which overlap.
    pub cpu: Duration,
    pub gpu: Option<Duration>,
}

/// A repeated failure's growing delay, forgotten after a long stretch without one.
#[derive(Clone, Copy, Debug, Default)]
struct Backoff {
    until: Duration,
    delay: Duration,
}

impl Backoff {
    fn extend(&mut self, now: Duration) {
        self.delay = if self.delay.is_zero() || now > self.until + MAX_BACKOFF {
            FIRST_BACKOFF
        } else {
            (self.delay * 2).min(MAX_BACKOFF)
        };
        self.until = now + self.delay;
    }
}

/// A drop's starting point, kept until its effect is measured.
#[derive(Clone, Copy, Debug)]
struct DropTrial {
    from: usize,
    interval: Duration,
    gpu: Duration,
}

/// Lowers world resolution only while the GPU alone misses the frame budget, then restores it.
#[derive(Debug, Default)]
pub struct DynamicResolution {
    limits: Option<ResolutionLimits>,
    /// Descending percentages, of which the first `count` are used.
    levels: [u8; MAX_LEVELS],
    count: usize,
    level: usize,
    changed_at: Duration,
    over_since: Option<Duration>,
    steady_since: Option<Duration>,
    raised_at: Option<Duration>,
    drop_trial: Option<DropTrial>,
    raises: Backoff,
    drops: Backoff,
}

impl DynamicResolution {
    /// The span each [`FrameEvidence`] averages.
    pub const WINDOW: Duration = Duration::from_millis(500);
    /// How often evidence is worth measuring.
    pub const EVALUATION: Duration = Duration::from_millis(250);
    /// Fewer frames in a window is a stall, not a load.
    pub const MIN_FRAMES: usize = 4;

    /// Advances on caller-supplied time and returns the percentage to render at. Missing evidence
    /// or GPU timing holds the level and restarts the timers.
    pub fn update(
        &mut self,
        now: Duration,
        limits: ResolutionLimits,
        evidence: Option<FrameEvidence>,
    ) -> u8 {
        if self.limits != Some(limits) {
            self.restart(now, limits);
            return self.percent();
        }
        let measured = evidence.and_then(|frame| Some((frame, frame.gpu?)));
        let Some((frame, gpu)) = measured else {
            self.over_since = None;
            self.steady_since = None;
            return self.percent();
        };
        if now >= self.evidence_from() {
            self.evaluate(now, limits.budget, frame, gpu);
        }
        self.percent()
    }

    /// Samples before this time describe an earlier size.
    #[must_use]
    pub fn evidence_from(&self) -> Duration {
        self.changed_at + SETTLE
    }

    fn percent(&self) -> u8 {
        self.levels[self.level]
    }

    fn restart(&mut self, now: Duration, limits: ResolutionLimits) {
        *self = Self {
            limits: Some(limits),
            changed_at: now,
            ..Self::default()
        };
        self.levels[0] = limits.ceiling;
        self.count = 1;
        let first = u16::from(limits.ceiling) * LARGEST_FIRST_STEP_PERCENT;
        for percent in LADDER {
            if percent >= limits.floor && u16::from(percent) * 100 <= first {
                self.levels[self.count] = percent;
                self.count += 1;
            }
        }
    }

    fn evaluate(&mut self, now: Duration, budget: Duration, frame: FrameEvidence, gpu: Duration) {
        if let Some(trial) = self.drop_trial
            && now >= self.evidence_from() + Self::WINDOW
        {
            self.drop_trial = None;
            if frame.interval > trial.interval.mul_f64(USEFUL_INTERVAL)
                && gpu > trial.gpu.mul_f64(USEFUL_GPU)
            {
                self.drops.extend(now);
                self.change(now, trial.from);
                return;
            }
        }
        let missed = frame.interval > budget.mul_f64(MISSED_INTERVAL);
        let over =
            missed && gpu > budget.mul_f64(GPU_OVER) && frame.cpu <= budget.mul_f64(CPU_FITS);
        self.over_since = over.then(|| self.over_since.unwrap_or(now));
        // A miss with room for a larger size is not the GPU's, so it must not block raising.
        let raise_fits = self.level > 0 && self.fits(self.level - 1, budget, gpu);
        self.steady_since = (!missed || raise_fits).then(|| self.steady_since.unwrap_or(now));
        let lasted = |since: Option<Duration>, span| {
            since.is_some_and(|since| now.saturating_sub(since) >= span)
        };
        if lasted(self.over_since, DROP_AFTER)
            && now >= self.drops.until
            && self.level + 1 < self.count
        {
            let lowest = (self.level + MAX_DROP_LEVELS).min(self.count - 1);
            let target = (self.level + 1..lowest)
                .find(|level| self.fits(*level, budget, gpu))
                .unwrap_or(lowest);
            if self
                .raised_at
                .is_some_and(|raised| now.saturating_sub(raised) <= RAISE_TRIAL)
            {
                self.raises.extend(now);
            }
            let trial = DropTrial {
                from: self.level,
                interval: frame.interval,
                gpu,
            };
            self.change(now, target);
            self.drop_trial = Some(trial);
        } else if self.level > 0
            && now >= self.raises.until
            && (lasted(self.steady_since, PROBE_AFTER)
                || lasted(self.steady_since, RAISE_AFTER) && raise_fits)
        {
            self.change(now, self.level - 1);
            self.raised_at = Some(now);
        }
    }

    /// Whether `level` leaves GPU room. Scales all GPU time by pixel count, which overestimates
    /// the cost of going up.
    fn fits(&self, level: usize, budget: Duration, gpu: Duration) -> bool {
        let side = f64::from(self.levels[level]) / f64::from(self.levels[self.level].max(1));
        gpu.mul_f64(side * side) <= budget.mul_f64(GPU_TARGET)
    }

    fn change(&mut self, now: Duration, level: usize) {
        self.level = level;
        self.changed_at = now;
        self.over_since = None;
        self.steady_since = None;
        self.raised_at = None;
        self.drop_trial = None;
    }
}

#[cfg(test)]
mod tests;
