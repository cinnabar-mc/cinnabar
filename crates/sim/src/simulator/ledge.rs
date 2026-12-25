//! Detect a ledge along the player's intended path before horizontal collision stops them.

use super::{MovementInput, PlayerState, STEP_HEIGHT, apply_relative_movement};
use crate::{Aabb, CollisionWorld, Vec3, aabb::FACE_CONTACT_TOLERANCE};
use std::ops::ControlFlow;

impl PlayerState {
    /// A grounded player can jump onto a ledge too tall to step over if there is room
    /// to stand one block higher. The ceiling may still clip the top of the jump.
    pub fn approaching_ledge(&self, input: &MovementInput, world: &impl CollisionWorld) -> bool {
        if !self.on_ground || self.jump_delay != 0 {
            return false;
        }
        // A few ticks of lead at walking speed, scaled down for short stick deflections.
        let mut travel = Vec3::ZERO;
        apply_relative_movement(
            &mut travel,
            input.strafe,
            input.forward,
            input.yaw_degrees,
            0.45,
        );
        if travel == Vec3::ZERO {
            return false;
        }
        let body = Aabb::player_at(self.position);
        let path = body.swept(travel);
        let headroom = path.translated(Vec3::new(0.0, 1.0, 0.0));
        let mut ledge = false;
        let query = Aabb::new(path.min, headroom.max);
        let result = world.visit_colliders(query, &mut |solid| {
            if !crosses_footprint(body, travel, solid) {
                return ControlFlow::Continue(());
            }
            // A grounded network position may be a fraction below the landing face.
            if solid.intersects(headroom)
                && solid.max.y - headroom.min.y > f64::from(FACE_CONTACT_TOLERANCE)
            {
                ledge = false;
                return ControlFlow::Break(());
            }
            ledge |= solid.intersects(path) && solid.max.y - self.position.y > STEP_HEIGHT;
            ControlFlow::Continue(())
        });
        result.is_ok() && ledge
    }
}

/// Whether the moving footprint enters the solid on both horizontal axes at the same time.
/// Touching a parallel wall is outside the path. A diagonal path can clip just a corner.
fn crosses_footprint(body: Aabb, travel: Vec3, solid: Aabb) -> bool {
    let (mut enter, mut leave) = (0.0_f64, 1.0_f64);
    let tolerance = f64::from(FACE_CONTACT_TOLERANCE);
    for (low, high, near, far, delta) in [
        (body.min.x, body.max.x, solid.min.x, solid.max.x, travel.x),
        (body.min.z, body.max.z, solid.min.z, solid.max.z, travel.z),
    ] {
        if delta.abs() <= tolerance {
            if high <= near + tolerance || low >= far - tolerance {
                return false;
            }
        } else {
            let a = (near + tolerance - high) / delta;
            let b = (far - tolerance - low) / delta;
            enter = enter.max(a.min(b));
            leave = leave.min(a.max(b));
        }
    }
    enter < leave
}
