//! Draws a rider where its streamed mount's frame puts its seat, off the ticked pose.

use super::*;

impl LocalViewPose {
    /// The eye the camera is drawn from: [`Self::eye_translation`], moved to where a streamed
    /// mount's frame draws its rider. Never an origin for picks or interactions.
    #[must_use]
    pub fn render_eye_translation(self) -> Vec3 {
        match self.sleeping {
            Some(pose) => pose.eye,
            None => self.eye_translation + self.ride_render_offset,
        }
    }

    /// The feet the body is drawn at, by the same rule as [`Self::render_eye_translation`].
    #[must_use]
    pub fn render_feet_translation(self) -> Vec3 {
        match self.sleeping {
            Some(pose) => pose.feet,
            None => self.feet_translation + self.ride_render_offset,
        }
    }

    /// Draws the rider `offset` away from the ticked pose, as streamed mount motion eases it
    /// between ticks. Presentation only: gameplay reads keep the ticked eye and feet. A
    /// non-finite offset clears it.
    pub fn set_ride_render_offset(&mut self, offset: Vec3) {
        self.ride_render_offset = if offset.is_finite() {
            offset
        } else {
            Vec3::ZERO
        };
    }
}
