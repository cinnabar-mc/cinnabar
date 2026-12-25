//! The view pose's positions: what gameplay reads, and what drawing adds to it.

use bevy::{math::DVec3, prelude::Vec3};

use super::LocalViewPose;

/// A 32-bit position and what rounding took from it, for drawing only.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct RoundedPosition {
    pub(super) rounded: Vec3,
    remainder: Vec3,
}

impl RoundedPosition {
    /// A position that lost nothing to rounding, as far as its writer knows.
    pub(super) const fn new(rounded: Vec3) -> Self {
        Self {
            rounded,
            remainder: Vec3::ZERO,
        }
    }

    /// Keeps what rounding took from `exact`, which was published as this position.
    fn refine(&mut self, exact: DVec3) {
        self.remainder = (exact - self.rounded.as_dvec3()).as_vec3();
    }
}

impl LocalViewPose {
    /// The eye before 32-bit rounding, for drawing only.
    #[must_use]
    pub fn exact_eye_translation(self) -> DVec3 {
        let remainder = match self.sleeping {
            Some(_) => Vec3::ZERO,
            None => self.eye.remainder,
        };
        self.eye_translation().as_dvec3() + remainder.as_dvec3()
    }

    /// What 32-bit rounding took from `feet`, for drawing only. Feet from another sample than
    /// this pose have no remainder.
    #[must_use]
    pub fn feet_remainder(self, feet: Vec3) -> Vec3 {
        if self.sleeping.is_none() && feet == self.feet.rounded {
            self.feet.remainder
        } else {
            Vec3::ZERO
        }
    }

    /// Keeps, for drawing only, what rounding took from the origins that
    /// [`Self::set_subject_position`] published from these exact ones.
    pub fn set_exact_subject_position(&mut self, eye: DVec3, feet: DVec3) {
        if eye.is_finite() && feet.is_finite() {
            self.eye.refine(eye);
            self.feet.refine(feet);
        }
    }
}
