//! The part of the player camera's position that its 32-bit transform cannot hold.

use bevy::{
    math::DVec3,
    prelude::{Component, Vec3},
};

/// What rounding took from the camera's position. A [`Transform`](bevy::prelude::Transform) steps by
/// 1/64 block beyond 131,072 blocks, which shakes the whole picture; the renderer shifts the eye by
/// this remainder, and every other reader keeps the rounded transform.
///
/// It belongs to one rounded position, so a writer that moves the camera without updating it leaves
/// a camera without remainder, never a displaced one.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraPositionRemainder {
    rounded: Vec3,
    remainder: Vec3,
}

impl CameraPositionRemainder {
    /// The remainder of a camera at `exact` whose transform holds `rounded`.
    #[must_use]
    pub fn new(exact: DVec3, rounded: Vec3) -> Self {
        Self {
            rounded,
            remainder: (exact - rounded.as_dvec3()).as_vec3(),
        }
    }

    /// The world-space remainder of a camera whose transform holds `translation`.
    #[must_use]
    pub fn at(self, translation: Vec3) -> Vec3 {
        if self.rounded == translation && self.remainder.is_finite() {
            self.remainder
        } else {
            Vec3::ZERO
        }
    }

    /// The exact position of a camera whose transform holds `translation`.
    #[must_use]
    pub fn exact(self, translation: Vec3) -> DVec3 {
        translation.as_dvec3() + self.at(translation).as_dvec3()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_remainder_completes_only_the_position_it_was_taken_from() {
        let exact = DVec3::new(150_000.004, 64.62, -99_999.997);
        let rounded = exact.as_vec3();
        let remainder = CameraPositionRemainder::new(exact, rounded);
        assert!(remainder.exact(rounded).distance(exact) < 1e-9);
        // Another system moved the camera without knowing its exact position.
        let moved = rounded + Vec3::X;
        assert_eq!(remainder.at(moved), Vec3::ZERO);
        assert_eq!(remainder.exact(moved), moved.as_dvec3());
    }
}
