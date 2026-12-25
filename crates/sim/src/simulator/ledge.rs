//! Detect a ledge along the player's intended path before horizontal collision stops them.

use super::{
    DEFAULT_JUMP_HEIGHT, MovementInput, NORMAL_GRAVITY, NORMAL_GRAVITY_MULTIPLIER, PlayerState,
    STEP_HEIGHT, apply_relative_movement, inside,
};
use crate::{Aabb, CollisionWorld, PLAYER_HEIGHT, Vec3, aabb::FACE_CONTACT_TOLERANCE};
use std::ops::ControlFlow;

/// Peak rise of a normal ground jump, before effects or surface modifiers.
const JUMP_RISE: f64 = {
    let mut rise = 0.0;
    let mut speed = DEFAULT_JUMP_HEIGHT;
    while speed > 0.0 {
        rise += speed;
        speed = (speed - NORMAL_GRAVITY) * NORMAL_GRAVITY_MULTIPLIER;
    }
    rise
};

impl PlayerState {
    /// Look for a ledge above step height with room to stand on its actual top.
    /// A low ceiling can clip the jump arc without preventing the landing.
    pub fn approaching_ledge(&self, input: &MovementInput, world: &impl CollisionWorld) -> bool {
        if !self.on_ground
            || self.jump_delay != 0
            || self
                .stuck
                .and_then(|contact| inside::stuck_multiplier(contact, input))
                .is_some()
        {
            return false;
        }
        // A few ticks of lead at walking speed, reduced for slow movement such as item use.
        let [strafe, forward] = input.processed_controls().move_vector;
        let mut travel = Vec3::ZERO;
        apply_relative_movement(&mut travel, strafe, forward, input.yaw_degrees, 0.45);
        if travel == Vec3::ZERO {
            return false;
        }
        let body = self.collision_box(PLAYER_HEIGHT);
        let feet = body.min.y;
        let tolerance = f64::from(FACE_CONTACT_TOLERANCE);
        let mut landing = feet;
        let mut ceiling = f64::INFINITY;
        let path = body.swept(Vec3::new(travel.x, JUMP_RISE, travel.z));
        let result = world.visit_colliders(path, &mut |solid| {
            if solid.max.y <= feet || !crosses_footprint(body, travel, solid) {
                return ControlFlow::Continue(());
            }
            if solid.max.y <= feet + JUMP_RISE + tolerance {
                landing = landing.max(solid.max.y);
            } else {
                ceiling = ceiling.min(solid.min.y);
            }
            // More solids can only narrow the gap.
            if ceiling + tolerance < landing + PLAYER_HEIGHT {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
        result.is_ok()
            && landing > feet + STEP_HEIGHT
            && ceiling + tolerance >= landing + PLAYER_HEIGHT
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
