//! Chooses when current-frame occlusion can repay its depth and compute work.

pub(super) const PROBE_INTERVAL: u64 = 64;
/// Hidden work, in percent, that starts culling in a view drawn without it.
const ENABLE_PERCENT: u64 = 60;
/// Culling stops only below this hidden percentage; shares in between keep the current choice.
const DISABLE_PERCENT: u64 = 40;
/// Decides the first sample, which has no earlier choice to keep.
const FIRST_PERCENT: u64 = 50;
/// Consecutive low samples needed to stop culling.
const DISABLE_SAMPLES: u32 = 2;
/// Frames a choice holds before measured shares may reverse it.
const MIN_DWELL: u64 = PROBE_INTERVAL;

/// Small views keep direct drawing; inactive large views occasionally measure occlusion.
#[derive(Default)]
pub(super) struct VisibilityAdmission {
    profitable: bool,
    next_probe: u64,
    observed: u64,
    /// Frame of the last choice made from a hidden share.
    chosen: Option<u64>,
    low_samples: u32,
}

impl VisibilityAdmission {
    /// Requests a fresh depth test, never permission to cull using an older view's bits.
    pub(super) fn select(&mut self, frame: u64, candidates: usize) -> bool {
        const MIN_CANDIDATES: usize = 64;
        if candidates < MIN_CANDIDATES {
            return false;
        }
        self.select_work(frame)
    }

    /// Admits work when candidate size is available only from completed GPU feedback.
    pub(super) fn select_work(&mut self, frame: u64) -> bool {
        if self.profitable || frame >= self.next_probe {
            self.next_probe = frame.saturating_add(PROBE_INTERVAL);
            true
        } else {
            false
        }
    }

    /// Applies a calibrated verdict to future pass selection, replacing any share-based choice.
    pub(super) fn observe_profitability(&mut self, frame: u64, profitable: bool) {
        if frame > self.observed {
            self.observed = frame;
            self.profitable = profitable;
            self.chosen = None;
            self.low_samples = 0;
        }
    }

    /// Uses completed candidate and hidden work only to admit passes, never to hide geometry.
    pub(super) fn observe(&mut self, frame: u64, candidates: u64, hidden: u64) {
        if frame <= self.observed || candidates == 0 {
            return;
        }
        self.observed = frame;
        let reaches =
            |percent| u128::from(hidden) * 100 >= u128::from(candidates) * u128::from(percent);
        self.low_samples = if reaches(DISABLE_PERCENT) {
            0
        } else {
            self.low_samples.saturating_add(1)
        };
        let profitable = match self.chosen {
            None => reaches(FIRST_PERCENT),
            Some(chosen) if frame - chosen < MIN_DWELL => return,
            Some(_) if self.profitable => self.low_samples < DISABLE_SAMPLES,
            Some(_) => reaches(ENABLE_PERCENT),
        };
        if self.chosen.is_none() || profitable != self.profitable {
            self.chosen = Some(frame);
            self.profitable = profitable;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEVER: [u64; 0] = [];

    /// Whether `frame` culls by verdict; the repeated call excludes a periodic probe.
    fn culls(policy: &mut VisibilityAdmission, frame: u64) -> bool {
        policy.select_work(frame);
        policy.select_work(frame)
    }

    /// Samples a hidden percentage every `cadence` frames and returns the frames whose verdict
    /// differs from the one before, ignoring the first sample's initial choice.
    fn flips(
        policy: &mut VisibilityAdmission,
        frames: std::ops::RangeInclusive<u64>,
        cadence: u64,
        hidden: impl Fn(u64) -> u64,
    ) -> Vec<u64> {
        let first = *frames.start();
        let mut previous = None;
        let mut flips = Vec::new();
        for frame in frames {
            if (frame - first).is_multiple_of(cadence) {
                policy.observe(frame, 100, hidden((frame - first) / cadence));
            }
            let current = culls(policy, frame);
            if previous.is_some_and(|previous| previous != current) {
                flips.push(frame);
            }
            previous = Some(current);
        }
        flips
    }

    #[test]
    fn views_oscillating_around_the_midpoint_keep_their_first_choice() {
        for cadence in [1, PROBE_INTERVAL] {
            for (even, odd, culling) in [(48, 52, false), (52, 48, true)] {
                let mut policy = VisibilityAdmission::default();
                let changed = flips(&mut policy, 1..=500, cadence, |sample| {
                    if sample % 2 == 0 { even } else { odd }
                });
                assert_eq!(changed, NEVER, "{even}% then {odd}% every {cadence} frames");
                assert_eq!(culls(&mut policy, 501), culling);
            }
        }
    }

    #[test]
    fn open_views_stop_culling_and_occluded_views_start_it_exactly_once() {
        let mut policy = VisibilityAdmission::default();
        assert_eq!(flips(&mut policy, 1..=500, PROBE_INTERVAL, |_| 90), NEVER);
        assert!(culls(&mut policy, 500));
        let opened = flips(&mut policy, 513..=1000, PROBE_INTERVAL, |_| 5);
        assert_eq!(opened, [513 + PROBE_INTERVAL], "a second low sample stops");
        assert!(!culls(&mut policy, 1000));
        let mut occluded = VisibilityAdmission::default();
        occluded.observe(1, 100, 5);
        assert!(!culls(&mut occluded, 1), "an open view stops at once");
        assert_eq!(
            flips(&mut occluded, 2..=500, PROBE_INTERVAL, |_| 90),
            [2 + PROBE_INTERVAL],
            "the first sample past the dwell starts culling"
        );
        assert!(culls(&mut occluded, 500));
    }

    #[test]
    fn one_open_sample_between_occluded_ones_does_not_stop_culling() {
        let mut policy = VisibilityAdmission::default();
        let changed = flips(&mut policy, 1..=1000, PROBE_INTERVAL, |sample| {
            if sample % 2 == 0 { 80 } else { 10 }
        });
        assert_eq!(changed, NEVER);
        assert!(culls(&mut policy, 1000));
    }

    #[test]
    fn moving_views_keep_fresh_occlusion_only_when_it_hides_enough_work() {
        let mut policy = VisibilityAdmission::default();
        assert!(!policy.select(1, 8));
        assert!(policy.select(2, 128));
        policy.observe(2, 128, 100);
        for frame in 3..20 {
            assert!(policy.select(frame, 128));
        }
        policy.observe(19, 128, 8);
        assert!(policy.select(82, 128));
        policy.observe(83, 128, 8);
        assert!(!policy.select(84, 128));
        policy.observe(2, 128, 128);
        assert!(
            !policy.select(85, 128),
            "old feedback must not re-enable work"
        );
        assert!(policy.select(147, 128));
        policy.observe(147, 128, 100);
        assert!(policy.select(148, 128));
        assert!(!policy.select(149, 16));
    }
}
