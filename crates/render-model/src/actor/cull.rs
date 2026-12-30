use crate::dropped_item::ROUNDING_ALLOWANCE;
use glam::{Mat4, Vec3, Vec4};

pub const MAX_ACTOR_RENDER_DISTANCE_BLOCKS: f32 = 192.0;

/// Vanilla gathers non-player render candidates no farther than this from the camera on any
/// axis (`min(radius, 72)`); players are added apart.
pub const ACTOR_CANDIDATE_RADIUS_BLOCKS: f32 = 72.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActorCullView {
    pub clip_from_world: Mat4,
    pub camera_position: Vec3,
    pub max_distance: f32,
}

impl ActorCullView {
    /// Tests actor distance independently of model scale, failing open for invalid views.
    pub fn contains_distance(&self, feet: [f32; 3]) -> bool {
        if !self.is_valid() {
            return true;
        }
        let distance = (Vec3::from_array(feet) + Vec3::Y).distance_squared(self.camera_position);
        distance.partial_cmp(&(self.max_distance * self.max_distance))
            != Some(std::cmp::Ordering::Greater)
    }

    /// Whether the box from `low` to `high` may be in view. Far from the origin 32-bit positions are
    /// coarse and drawing moves both the box and the eye by what rounding took, so only a box
    /// outside by more than rounding explains is out of view.
    pub fn may_see_box(&self, low: Vec3, high: Vec3) -> bool {
        clip_may_see_box(self.clip_from_world, low, high)
    }

    /// Whether the view can safely reject an actor using distance or clip bounds.
    pub(super) fn is_valid(&self) -> bool {
        self.clip_from_world.is_finite()
            && self.camera_position.is_finite()
            && self.max_distance.is_finite()
            && self.max_distance > 0.0
    }
}

/// Only a plane separating the full box by more than projection roundoff can reject it.
pub(crate) fn clip_may_see_box(clip: Mat4, low: Vec3, high: Vec3) -> bool {
    let [x, y, z, w] = [0, 1, 2, 3].map(|row| clip.row(row));
    let magnitude = low.abs().max(high.abs()).extend(1.0) * ROUNDING_ALLOWANCE;
    let beyond = |plane: Vec4, rounding: Vec4| {
        let farthest = Vec3::select(plane.truncate().cmpge(Vec3::ZERO), high, low);
        plane.dot(farthest.extend(1.0)) < -rounding.dot(magnitude)
    };
    let [ax, ay, az, aw] = [x, y, z, w].map(Vec4::abs);
    !(beyond(w + x, aw + ax)
        || beyond(w - x, aw + ax)
        || beyond(w + y, aw + ay)
        || beyond(w - y, aw + ay)
        || beyond(z, az)
        || beyond(w - z, aw + az)
        || beyond(w, aw))
}
