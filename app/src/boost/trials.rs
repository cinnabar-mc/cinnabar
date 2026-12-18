use std::{num::NonZeroU16, time::Duration};

use diagnostics::benchmark::Frames;
use launcher::menu::boost::{Goal, Measurement, Profile, ResultSummary};
use render_api::FrameRateLimit;

const WARMUP: Duration = Duration::from_secs(2);
const SAMPLE: Duration = Duration::from_secs(3);
const APPLY_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_INTERVALS: usize = 8_192;
const BATTERY_CAP: u16 = 30;
const VISUALS_FLOOR: u16 = 30;
const MIN_AVERAGE_FRACTION: f64 = 0.99;
const MAX_P99_FACTOR: f64 = 1.15;

#[derive(Clone, Copy)]
pub(super) struct Reading {
    pub measurement: Measurement,
    pub refresh_millihertz: Option<u32>,
}

pub(super) struct Pass {
    pub profile: Profile,
    requested_at: Duration,
    warmup_at: Option<Duration>,
    sample_at: Option<Duration>,
    intervals: Vec<f64>,
}

impl Pass {
    pub(super) fn new(profile: Profile, now: Duration) -> Self {
        Self {
            profile,
            requested_at: now,
            warmup_at: None,
            sample_at: None,
            intervals: Vec::new(),
        }
    }

    pub(super) fn update(
        &mut self,
        now: Duration,
        delta: Duration,
        applied: bool,
        refresh_millihertz: Option<u32>,
    ) -> Result<Option<Reading>, &'static str> {
        if !applied {
            if self.warmup_at.is_some() || now - self.requested_at >= APPLY_TIMEOUT {
                return Err("Boost stopped because the tested settings could not stay active.");
            }
            return Ok(None);
        }
        let warmup = *self.warmup_at.get_or_insert(now);
        if now - warmup < WARMUP {
            return Ok(None);
        }
        let Some(sample_at) = self.sample_at else {
            self.sample_at = Some(now);
            return Ok(None);
        };
        if !delta.is_zero() {
            self.intervals.push(delta.as_secs_f64() * 1_000.0);
        }
        if (now - sample_at < SAMPLE || self.intervals.len() < 3)
            && self.intervals.len() < MAX_INTERVALS
        {
            return Ok(None);
        }
        if now - sample_at < SAMPLE {
            return Err("Boost could not collect enough usable frame intervals.");
        }
        let frames = Frames::new("Boost", &self.intervals)
            .map_err(|_| "Boost could not measure frame cadence.")?;
        Ok(Some(Reading {
            measurement: Measurement {
                profile: self.profile,
                average_fps: frames.avg_fps,
                low_fps: frames.low_1pct_fps,
                p99_ms: frames.p99_ms,
            },
            refresh_millihertz,
        }))
    }
}

pub(super) fn profiles(goal: Goal, baseline: Profile) -> Vec<Profile> {
    let cap = match goal {
        Goal::MaximumFps => FrameRateLimit::Unlimited,
        Goal::Stable60 | Goal::Stable120 => cap_at(goal.target().unwrap()),
        Goal::BatterySaver => match baseline.cap {
            FrameRateLimit::Fixed(fps) if fps.get() < BATTERY_CAP => baseline.cap,
            _ => cap_at(BATTERY_CAP),
        },
        Goal::BestVisuals => baseline.cap,
    };
    let mut resolutions = vec![
        ui::MAX_RENDER_SCALE_PERCENT,
        75,
        50,
        25,
        baseline.resolution,
    ];
    if goal == Goal::BatterySaver {
        let ceiling = baseline.resolution.min(75);
        resolutions.retain(|resolution| *resolution <= ceiling);
        resolutions.push(ceiling);
        resolutions.push(ui::MIN_RENDER_SCALE_PERCENT);
    }
    resolutions.sort_unstable_by(|a, b| b.cmp(a));
    resolutions.dedup();
    std::iter::once(baseline)
        .chain(
            resolutions
                .into_iter()
                .map(|resolution| Profile { resolution, cap })
                .filter(|profile| *profile != baseline),
        )
        .collect()
}

pub(super) fn recommendation(goal: Goal, readings: &[Reading]) -> ResultSummary {
    let baseline = readings[0];
    let target = goal.target();
    let quality_floor = match goal {
        Goal::BestVisuals => Some(VISUALS_FLOOR),
        Goal::BatterySaver => Some(BATTERY_CAP),
        _ => target,
    };
    let candidates = readings.iter().copied().filter(|reading| {
        let cap = reading.measurement.profile.cap;
        match goal {
            Goal::Stable60 | Goal::Stable120 => cap == cap_at(target.unwrap()),
            Goal::BatterySaver => {
                reading.measurement.profile.resolution
                    <= baseline.measurement.profile.resolution.min(75)
                    && matches!(cap, FrameRateLimit::Fixed(fps) if fps.get() <= BATTERY_CAP)
            }
            _ => true,
        }
    });
    let fastest = candidates
        .clone()
        .max_by(|a, b| {
            let (a, b) = (a.measurement, b.measurement);
            a.average_fps
                .total_cmp(&b.average_fps)
                .then_with(|| b.p99_ms.total_cmp(&a.p99_ms))
                .then_with(|| a.profile.resolution.cmp(&b.profile.resolution))
        })
        .unwrap_or(baseline);
    let qualifying = quality_floor.and_then(|floor| {
        candidates
            .filter(|reading| {
                let measurement = reading.measurement;
                let floor = match measurement.profile.cap {
                    FrameRateLimit::Fixed(cap) if goal == Goal::BatterySaver => {
                        floor.min(cap.get())
                    }
                    _ => floor,
                };
                measurement.average_fps >= f64::from(floor) * MIN_AVERAGE_FRACTION
                    && measurement.p99_ms <= 1_000.0 / f64::from(floor) * MAX_P99_FACTOR
            })
            .max_by_key(|reading| reading.measurement.profile.resolution)
    });
    let after = if goal == Goal::MaximumFps
        && fastest.measurement.average_fps < baseline.measurement.average_fps * 1.03
    {
        baseline
    } else {
        qualifying.unwrap_or(fastest)
    };
    let outcome = match goal {
        Goal::MaximumFps if after.measurement.profile == baseline.measurement.profile => {
            "No clear FPS gain in the tested profiles."
        }
        Goal::MaximumFps => "Highest measured FPS among the tested profiles.",
        Goal::Stable60 | Goal::Stable120 => match (
            qualifying,
            target.is_some_and(|fps| display_limited(after, fps)),
        ) {
            (Some(_), true) => {
                "Client cadence met the target. This profile reported lower refresh."
            }
            (Some(_), false) => "Target cadence met in this run.",
            (None, true) => "Target missed. This profile reported refresh below the target.",
            (None, false) => "The tested profiles fell short of the target cadence.",
        },
        Goal::BatterySaver => {
            "The tested profile uses a cap of at most 30 FPS. Battery life was not measured."
        }
        Goal::BestVisuals if qualifying.is_some() => {
            "Highest tested resolution sustaining the 30 FPS floor."
        }
        Goal::BestVisuals => "No tested resolution sustained the 30 FPS floor.",
    };
    let can_apply = baseline.measurement.profile != after.measurement.profile
        && (qualifying.is_some() || matches!(goal, Goal::MaximumFps | Goal::BatterySaver));
    ResultSummary {
        goal,
        before: baseline.measurement,
        after: after.measurement,
        outcome,
        refresh_unknown: target.is_some() && after.refresh_millihertz.is_none(),
        can_apply,
    }
}

fn display_limited(reading: Reading, target: u16) -> bool {
    reading
        .refresh_millihertz
        .is_some_and(|refresh| refresh < u32::from(target) * 990)
}

fn cap_at(fps: u16) -> FrameRateLimit {
    FrameRateLimit::Fixed(NonZeroU16::new(fps).unwrap())
}

#[cfg(test)]
mod tests;
