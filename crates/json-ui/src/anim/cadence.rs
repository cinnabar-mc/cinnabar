//! Shared millisecond boundaries for display-paced paints and animation replay.

use super::Animator;

/// Sample k starts at floor(k * millis / samples), so a fractional period never drifts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HudCadence {
    millis: u64,
    samples: u64,
}

impl Default for HudCadence {
    fn default() -> Self {
        Self::fixed(Animator::HUD_STEP_MILLIS)
    }
}

impl HudCadence {
    /// Fixed intervals for callers without a display refresh clock.
    pub fn fixed(millis: u64) -> Self {
        Self {
            millis: millis.max(1),
            samples: 1,
        }
    }

    /// Keep the display's reported ratio down to the resolution of the input clock.
    pub fn from_millihertz(rate: u32) -> Self {
        const MILLIS_PER_KILOSECOND: u64 = 1_000_000;
        Self {
            millis: MILLIS_PER_KILOSECOND,
            samples: u64::from(rate).clamp(1, MILLIS_PER_KILOSECOND),
        }
    }

    /// Last sample whose rounded-down timestamp is at or before `now`.
    pub fn index(self, now: u64) -> u64 {
        // Keep per-control replay in native integer arithmetic at ordinary session times.
        if let Some(end) = now.checked_add(1).and_then(|t| t.checked_mul(self.samples)) {
            return (end - 1) / self.millis;
        }
        let numerator = (u128::from(now) + 1) * u128::from(self.samples) - 1;
        (numerator / u128::from(self.millis)) as u64
    }

    /// Timestamp of the given sample, saturating at the end of the clock.
    fn at(self, index: u64) -> u64 {
        if let Some(product) = index.checked_mul(self.millis) {
            return product / self.samples;
        }
        let millis = u128::from(index) * u128::from(self.millis) / u128::from(self.samples);
        millis.min(u128::from(u64::MAX)) as u64
    }

    /// Time to draw continuous motion at, independent of when each control started.
    pub fn sample(self, now: u64) -> u64 {
        self.at(self.index(now))
    }

    /// First display sample strictly after this millisecond.
    pub fn next(self, now: u64) -> u64 {
        self.at(self.index(now).saturating_add(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_refreshes_keep_their_phase_across_long_sessions() {
        for rate in [30_000, 59_940, 75_000, 144_000, 239_760] {
            let cadence = HudCadence::from_millihertz(rate);
            for k in [1_u64, 2, 3, 1_000_000, 9_876_543] {
                let boundary = k * 1_000_000 / u64::from(rate);
                assert_eq!(cadence.next(boundary - 1), boundary);
                assert_eq!(cadence.index(boundary), k);
                assert_eq!(cadence.sample(boundary), boundary);
            }
            assert_eq!(cadence.next(u64::MAX), u64::MAX);
        }
    }
}
