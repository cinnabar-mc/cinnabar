use serde::{Deserialize, Serialize};

use crate::Vec3;

pub const PLAYER_WIDTH: f64 = 0.6;
pub const PLAYER_HEIGHT: f64 = 1.8;

/// Face penetrations within this distance count as contact rather than overlap.
const FACE_CONTACT_TOLERANCE: f32 = 1.0e-6;
/// Axes below this squared float displacement do not supply a clipping plane.
const CLIP_AXIS_EPSILON_SQUARED: f32 = 1e-7;

/// Axis-aligned collision box with inclusive contact faces.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    #[must_use]
    pub const fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }

    #[must_use]
    pub fn player_at(feet: Vec3) -> Self {
        Self::player_with_height_at(feet, PLAYER_HEIGHT)
    }

    /// Player box with a pose-dependent height (sneaking, swimming, crawling).
    #[must_use]
    pub fn player_with_height_at(feet: Vec3, height: f64) -> Self {
        // Vanilla builds and retains full-width faces.
        let half_width = PLAYER_WIDTH as f32 * 0.5;
        let [x, y, z] = [feet.x as f32, feet.y as f32, feet.z as f32];
        Self::new(
            Vec3::new(
                f64::from(x - half_width),
                f64::from(y),
                f64::from(z - half_width),
            ),
            Vec3::new(
                f64::from(x + half_width),
                f64::from(y + height as f32),
                f64::from(z + half_width),
            ),
        )
    }

    #[must_use]
    pub fn translated(self, delta: Vec3) -> Self {
        Self::new(self.min + delta, self.max + delta)
    }

    #[must_use]
    pub fn swept(self, delta: Vec3) -> Self {
        let end = self.translated(delta);
        Self::new(
            self.min.component_min(end.min),
            self.max.component_max(end.max),
        )
    }

    #[must_use]
    pub fn grown(self, amount: f64) -> Self {
        let amount = Vec3::new(amount, amount, amount);
        Self::new(self.min - amount, self.max + amount)
    }

    #[must_use]
    pub fn intersects(self, rhs: Self) -> bool {
        (self.max.x as f32) > (rhs.min.x as f32)
            && (self.min.x as f32) < (rhs.max.x as f32)
            && (self.max.y as f32) > (rhs.min.y as f32)
            && (self.min.y as f32) < (rhs.max.y as f32)
            && (self.max.z as f32) > (rhs.min.z as f32)
            && (self.min.z as f32) < (rhs.max.z as f32)
    }

    /// Returns the closest float face intercept, retaining axis order on ties.
    /// With `include_interior`, a start inside the box is itself a hit; otherwise only faces count.
    pub fn clip_segment_point(
        self,
        origin: Vec3,
        endpoint: Vec3,
        include_interior: bool,
    ) -> Option<Vec3> {
        let origin = [origin.x as f32, origin.y as f32, origin.z as f32];
        let end = [endpoint.x as f32, endpoint.y as f32, endpoint.z as f32];
        let min = [self.min.x as f32, self.min.y as f32, self.min.z as f32];
        let max = [self.max.x as f32, self.max.y as f32, self.max.z as f32];
        if !origin
            .into_iter()
            .chain(end)
            .chain(min)
            .chain(max)
            .all(f32::is_finite)
            || (0..3).any(|axis| min[axis] >= max[axis])
        {
            return None;
        }
        let widen = |point: [f32; 3]| {
            Vec3::new(
                f64::from(point[0]),
                f64::from(point[1]),
                f64::from(point[2]),
            )
        };
        if include_interior && (0..3).all(|axis| (min[axis]..=max[axis]).contains(&origin[axis])) {
            return Some(widen(origin));
        }
        let delta: [f32; 3] = std::array::from_fn(|axis| end[axis] - origin[axis]);
        let mut closest: Option<([f32; 3], f32)> = None;
        for axis in 0..3 {
            if delta[axis] * delta[axis] < CLIP_AXIS_EPSILON_SQUARED {
                continue;
            }
            for plane in [min[axis], max[axis]] {
                let fraction = (plane - origin[axis]) / delta[axis];
                if !(0.0..=1.0).contains(&fraction) {
                    continue;
                }
                let point = std::array::from_fn(|i| origin[i] + delta[i] * fraction);
                if (0..3).any(|i| i != axis && !(min[i]..=max[i]).contains(&point[i])) {
                    continue;
                }
                let [x, y, z] = std::array::from_fn(|i| point[i] - origin[i]);
                let distance = z * z + y * y + x * x;
                if closest.is_none_or(|(_, previous)| distance < previous) {
                    closest = Some((point, distance));
                }
            }
        }
        closest.map(|(point, _)| widen(point))
    }

    /// Fraction of the closed segment `origin..origin + delta` at which it first touches this box.
    #[must_use]
    pub fn segment_entry(self, origin: Vec3, delta: Vec3) -> Option<f64> {
        let origin = origin.rounded();
        let delta = (origin + delta) - origin;
        let origin = [origin.x as f32, origin.y as f32, origin.z as f32];
        let delta = [delta.x as f32, delta.y as f32, delta.z as f32];
        let low = [self.min.x as f32, self.min.y as f32, self.min.z as f32];
        let high = [self.max.x as f32, self.max.y as f32, self.max.z as f32];
        let mut entry = 0.0_f32;
        let mut exit = 1.0_f32;
        for axis in 0..3 {
            if delta[axis] == 0.0 {
                if origin[axis] < low[axis] || origin[axis] > high[axis] {
                    return None;
                }
                continue;
            }
            let first = (low[axis] - origin[axis]) / delta[axis];
            let second = (high[axis] - origin[axis]) / delta[axis];
            entry = entry.max(first.min(second));
            exit = exit.min(first.max(second));
            if entry > exit {
                return None;
            }
        }
        (exit >= 0.0 && entry <= 1.0).then(|| f64::from(entry.clamp(0.0, 1.0)))
    }

    #[must_use]
    pub fn is_zero_volume(self) -> bool {
        self.min == self.max
    }

    /// Whether the box has no thickness on some axis, which vanilla's clip never collides with.
    #[must_use]
    pub(crate) fn is_flat(self) -> bool {
        (0..3).any(|axis| self.min[axis] as f32 >= self.max[axis] as f32)
    }

    /// Clips this moving box's velocity against one stationary box using the
    /// bedsim/Oomph swept-AABB algorithm.
    #[must_use]
    pub fn clip_against(self, stationary: Self, velocity: Vec3) -> Vec3 {
        self.clip_with_limit(stationary, velocity, f32::INFINITY).0
    }

    /// [`Self::clip_against`], except that an overlap deeper than `limit` leaves `velocity`
    /// untouched. The returned depth is zero unless the boxes already overlap.
    pub(crate) fn clip_with_limit(
        self,
        stationary: Self,
        velocity: Vec3,
        limit: f32,
    ) -> (Vec3, f32) {
        if stationary.is_flat() {
            return (velocity, 0.0);
        }

        let mut axis_penetrations = [0.0; 3];
        let mut signed_penetrations = [0.0; 3];
        let mut normal_directions = [0.0; 3];
        let mut separating_axes = 0;
        let mut separating_axis = 0;

        for axis in 0..3 {
            let mut min_penetration = self.max[axis] as f32 - stationary.min[axis] as f32;
            let mut max_penetration = stationary.max[axis] as f32 - self.min[axis] as f32;
            if min_penetration.abs() <= FACE_CONTACT_TOLERANCE {
                min_penetration = 0.0;
            }
            if max_penetration.abs() <= FACE_CONTACT_TOLERANCE {
                max_penetration = 0.0;
            }

            let min_positive = min_penetration.max(0.0);
            let max_positive = max_penetration.max(0.0);
            if min_positive == 0.0 {
                axis_penetrations[axis] = 0.0;
                signed_penetrations[axis] = min_penetration;
                normal_directions[axis] = -1.0;
                separating_axes += 1;
                separating_axis = axis;
            } else if max_positive == 0.0 {
                axis_penetrations[axis] = 0.0;
                signed_penetrations[axis] = max_penetration;
                normal_directions[axis] = 1.0;
                separating_axes += 1;
                separating_axis = axis;
            } else if min_positive < max_positive {
                axis_penetrations[axis] = min_positive;
                signed_penetrations[axis] = min_positive;
                normal_directions[axis] = -1.0;
            } else {
                axis_penetrations[axis] = max_positive;
                signed_penetrations[axis] = max_positive;
                normal_directions[axis] = 1.0;
            }

            if separating_axes > 1 {
                return (velocity, 0.0);
            }
        }

        if separating_axes == 0 {
            let mut best_axis = 0;
            for axis in 1..3 {
                if axis_penetrations[axis] < axis_penetrations[best_axis] {
                    best_axis = axis;
                }
            }
            let depth = axis_penetrations[best_axis];
            if limit < depth {
                return (velocity, depth);
            }
            let desired = depth * normal_directions[best_axis];
            let mut depenetrated = velocity;
            depenetrated[best_axis] = if desired > 0.0 {
                f64::from(desired.max(velocity[best_axis] as f32))
            } else {
                f64::from(desired.min(velocity[best_axis] as f32))
            };
            return (depenetrated, depth);
        }

        let swept_penetration = signed_penetrations[separating_axis]
            - normal_directions[separating_axis] * velocity[separating_axis] as f32;
        if swept_penetration <= 0.0 {
            return (velocity, 0.0);
        }
        let mut clipped = velocity;
        clipped[separating_axis] =
            f64::from(signed_penetrations[separating_axis] * normal_directions[separating_axis]);
        (clipped, 0.0)
    }

    /// Pure minimal-translation vector separating two fully overlapping
    /// boxes along their smallest penetration axis, or `None` when they are
    /// already separated under exactly [`Self::clip_against`]'s epsilon
    /// rules (touching counts as separated).
    ///
    /// Mirrors the fully-overlapped branch of [`Self::clip_against`]; kept
    /// deliberately separate so the pinned swept-clip byte behavior cannot
    /// drift with recovery-policy evolution.
    #[must_use]
    pub fn overlap_minimal_translation(self, stationary: Self) -> Option<Vec3> {
        if stationary.is_flat() {
            return None;
        }

        let mut axis_penetrations = [0.0; 3];
        let mut normal_directions = [0.0; 3];
        for axis in 0..3 {
            let mut min_penetration = self.max[axis] as f32 - stationary.min[axis] as f32;
            let mut max_penetration = stationary.max[axis] as f32 - self.min[axis] as f32;
            if min_penetration.abs() <= FACE_CONTACT_TOLERANCE {
                min_penetration = 0.0;
            }
            if max_penetration.abs() <= FACE_CONTACT_TOLERANCE {
                max_penetration = 0.0;
            }
            let min_positive = min_penetration.max(0.0);
            let max_positive = max_penetration.max(0.0);
            if min_positive == 0.0 || max_positive == 0.0 {
                // A single separated axis already proves non-overlap; the
                // swept branches of `clip_against` own that case instead.
                return None;
            }
            if min_positive < max_positive {
                axis_penetrations[axis] = min_positive;
                normal_directions[axis] = -1.0;
            } else {
                axis_penetrations[axis] = max_positive;
                normal_directions[axis] = 1.0;
            }
        }

        let mut best_axis = 0;
        for axis in 1..3 {
            if axis_penetrations[axis] < axis_penetrations[best_axis] {
                best_axis = axis;
            }
        }
        let mut translation = Vec3::ZERO;
        translation[best_axis] =
            f64::from(axis_penetrations[best_axis] * normal_directions[best_axis]);
        Some(translation)
    }
}

/// PROVISIONAL bounded recovery policy for spawn anchors installed inside
/// solids — explicitly NOT a vanilla-parity claim and not part of the pinned
/// tick equations.
///
/// Iteratively applies each overlapping collider's
/// [`Aabb::overlap_minimal_translation`] to the `height`-tall player box until no
/// collider overlaps, [`max_iterations`] is exhausted, or the net feet
/// displacement would exceed `max_displacement_blocks`. Returns the adjusted
/// feet origin only when the final box is provably clear under the same
/// epsilon rules as [`Aabb::clip_against`]; `None` lets the caller fail
/// closed instead of transmitting depenetration garbage.
#[must_use]
pub fn depenetrate_player(
    feet: Vec3,
    height: f64,
    colliders: &[Aabb],
    max_iterations: usize,
    max_displacement_blocks: f64,
) -> Option<Vec3> {
    if !feet.is_finite() || !max_displacement_blocks.is_finite() {
        return None;
    }
    let origin = feet;
    let mut feet = feet;
    for _ in 0..max_iterations {
        let player = Aabb::player_with_height_at(feet, height);
        let mut deepest: Option<(f64, Vec3)> = None;
        for collider in colliders.iter().copied() {
            if !collider.min.is_finite() || !collider.max.is_finite() {
                continue;
            }
            let Some(translation) = player.overlap_minimal_translation(collider) else {
                continue;
            };
            let magnitude_squared = translation.length_squared();
            if magnitude_squared == 0.0 {
                continue;
            }
            if deepest.is_none_or(|(best, _)| magnitude_squared < best) {
                deepest = Some((magnitude_squared, translation));
            }
        }
        let Some((_, translation)) = deepest else {
            // No collider overlaps this box: provably clear.
            return Some(feet);
        };
        feet += translation;
        if !feet.is_finite()
            || (feet - origin).length_squared() > max_displacement_blocks * max_displacement_blocks
        {
            return None;
        }
    }
    let player = Aabb::player_with_height_at(feet, height);
    colliders
        .iter()
        .all(|collider| player.overlap_minimal_translation(*collider).is_none())
        .then_some(feet)
}

#[cfg(test)]
mod tests {
    use super::{Aabb, Vec3};

    #[test]
    fn segment_fraction_is_rounded_before_widening() {
        let bounds = Aabb::new(Vec3::new(1.0, 0.0, 0.0), Vec3::new(2.0, 1.0, 1.0));
        assert_eq!(
            bounds.segment_entry(Vec3::new(0.0, 0.5, 0.5), Vec3::new(3.0, 0.0, 0.0)),
            Some(f64::from(1.0_f32 / 3.0))
        );
    }

    #[test]
    fn overlap_translation_matches_the_clip_against_overlap_branch() {
        let fixtures: &[(&str, Aabb, Aabb)] = &[
            (
                "feet inside one block",
                Aabb::new(
                    Vec3::new(-0.2999, 0.5, -0.2999),
                    Vec3::new(0.2999, 2.3, 0.2999),
                ),
                Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0)),
            ),
            (
                "off-center embedment",
                Aabb::new(Vec3::new(0.2, 0.1, 0.2), Vec3::new(0.9, 1.4, 0.95)),
                Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0)),
            ),
            (
                "deep box embedment",
                Aabb::new(Vec3::new(-5.0, -5.0, -5.0), Vec3::new(5.0, 5.0, 5.0)),
                Aabb::new(Vec3::new(-6.0, -6.0, -6.0), Vec3::new(6.0, 6.0, 6.0)),
            ),
        ];
        for (name, moving, stationary) in fixtures {
            let translation = moving
                .overlap_minimal_translation(*stationary)
                .unwrap_or_else(|| panic!("{name} must report full overlap"));
            assert_eq!(
                translation,
                moving.clip_against(*stationary, Vec3::ZERO),
                "{name}: the pure query must agree with the pinned clip branch",
            );
        }
    }

    #[test]
    fn touching_and_separated_boxes_report_no_overlap_translation() {
        let floor = Aabb::new(Vec3::new(-64.0, -1.0, -64.0), Vec3::new(64.0, 0.0, 64.0));
        let resting = Aabb::player_at(Vec3::new(0.0, 0.0, 0.0));
        assert_eq!(resting.overlap_minimal_translation(floor), None);
        let airborne = Aabb::player_at(Vec3::new(0.0, 0.25, 0.0));
        assert_eq!(airborne.overlap_minimal_translation(floor), None);
        let zero_volume = Aabb::new(Vec3::ONE, Vec3::ONE);
        assert_eq!(resting.overlap_minimal_translation(zero_volume), None);
    }

    /// A sub-microblock wall overlap cannot supply a floor while the player falls beside it.
    #[test]
    fn near_contact_does_not_turn_wall_into_landing() {
        let wall = Aabb::new(Vec3::new(1.0, 0.0, 0.0), Vec3::new(2.0, 1.0, 1.0));
        let falling = Aabb::new(
            Vec3::new(0.0, 1.25, 0.0),
            Vec3::new(f64::from(1.000_000_5_f32), 2.25, 1.0),
        );
        let down = Vec3::new(0.0, -0.5, 0.0);
        assert_eq!(falling.clip_against(wall, down), down);
    }

    /// Nearly touching faces are separate for overlap recovery, while larger overlaps still resolve.
    #[test]
    fn near_contact_does_not_create_a_depenetration() {
        let wall = Aabb::new(Vec3::new(1.0, 0.0, 0.0), Vec3::new(2.0, 1.0, 1.0));
        let mut moving = Aabb::new(
            Vec3::new(0.0, 0.25, 0.0),
            Vec3::new(f64::from(1.000_000_5_f32), 1.25, 1.0),
        );
        assert_eq!(moving.clip_against(wall, Vec3::ZERO), Vec3::ZERO);
        assert_eq!(moving.overlap_minimal_translation(wall), None);
        moving.max.x = f64::from(1.000_002_f32);
        assert!(moving.overlap_minimal_translation(wall).is_some());
        assert!(moving.clip_against(wall, Vec3::ZERO).x < 0.0);
    }
    /// Pick containment and native actor refresh use different starts for the same clipped box.
    #[test]
    fn surface_clipping_keeps_the_exit_face_when_the_segment_starts_inside() {
        let bounds = Aabb::new(Vec3::ZERO, Vec3::ONE);
        let origin = Vec3::new(0.5, 0.5, 0.5);
        let endpoint = Vec3::new(0.5, 0.5, -1.0);
        assert_eq!(
            bounds.clip_segment_point(origin, endpoint, true),
            Some(origin)
        );
        assert_eq!(
            bounds.clip_segment_point(origin, endpoint, false),
            Some(Vec3::new(0.5, 0.5, 0.0))
        );
        assert_eq!(
            bounds.clip_segment_point(origin, Vec3::new(0.6, 0.5, 0.5), false),
            None
        );
        assert_eq!(
            bounds.clip_segment_point(Vec3::new(0.5, 0.5, 0.0), endpoint, false),
            Some(Vec3::new(0.5, 0.5, 0.0))
        );
    }

    /// A nearly parallel axis does not supply a segment-clipping face.
    #[test]
    fn shallow_axis_does_not_supply_a_pick_face() {
        let bounds = Aabb::new(Vec3::new(0.000015, 0.0, 1.0), Vec3::new(1.0, 2.0, 1.6));
        let hit = bounds
            .clip_segment_point(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.00003, 1.0, 3.0), true)
            .unwrap();
        assert_eq!((hit.z as f32).to_bits(), 0x3fcc_ccce);
        assert!(hit.x >= f64::from(0.000015_f32));
    }

    /// Surface contacts include closed endpoints and optional interior origins.
    #[test]
    fn segment_hits_include_endpoints_and_inside_origins() {
        let bounds = Aabb::new(Vec3::new(1.0, 0.0, 0.0), Vec3::new(2.0, 2.0, 2.0));
        let origin = Vec3::new(0.0, 1.0, 1.0);
        assert_eq!(
            bounds.clip_segment_point(origin, Vec3::ONE, true),
            Some(Vec3::ONE)
        );
        assert_eq!(
            bounds.clip_segment_point(Vec3::ONE, Vec3::new(3.0, 3.0, 3.0), true),
            Some(Vec3::ONE)
        );
        assert_eq!(
            bounds.clip_segment_point(origin, Vec3::new(0.9, 1.0, 1.0), true),
            None
        );
    }
}
