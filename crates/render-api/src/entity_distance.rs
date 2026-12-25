//! The persisted Entity Distance choice.

/// Share of the normal draw distance used for entities other than players.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EntityDistance(i32);

impl EntityDistance {
    pub const MIN_PERCENT: i32 = 50;
    pub const MAX_PERCENT: i32 = 100;
    pub const STEP_PERCENT: i32 = 5;
    /// The default: every entity keeps its normal draw distance.
    pub const FULL: Self = Self(Self::MAX_PERCENT);

    /// Decodes a saved percentage, clamping values outside the slider's range.
    #[must_use]
    pub fn from_percent(percent: i32) -> Self {
        Self(percent.clamp(Self::MIN_PERCENT, Self::MAX_PERCENT))
    }

    #[must_use]
    pub const fn is_full(self) -> bool {
        self.0 == Self::MAX_PERCENT
    }

    /// Scales a distance; the full distance returns `blocks` unchanged.
    #[must_use]
    pub fn scale(self, blocks: f32) -> f32 {
        if self.is_full() {
            blocks
        } else {
            blocks * self.0 as f32 / Self::MAX_PERCENT as f32
        }
    }
}

impl Default for EntityDistance {
    fn default() -> Self {
        Self::FULL
    }
}

#[cfg(test)]
mod tests {
    use super::EntityDistance;

    #[test]
    fn full_distance_is_exact_and_saved_values_stay_in_range() {
        assert_eq!(EntityDistance::default(), EntityDistance::FULL);
        assert_eq!(EntityDistance::FULL.scale(72.0), 72.0);
        assert_eq!(EntityDistance::from_percent(50).scale(72.0), 36.0);
        assert_eq!(EntityDistance::from_percent(-1).scale(72.0), 36.0);
        assert!(EntityDistance::from_percent(i32::MAX).is_full());
    }
}
