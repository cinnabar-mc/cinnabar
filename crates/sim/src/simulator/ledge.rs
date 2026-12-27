//! Detect a ledge along the player's intended path before horizontal collision stops them.

use super::{
    DEFAULT_JUMP_HEIGHT, DEFAULT_MOVEMENT_SPEED, MovementInput, NORMAL_GRAVITY,
    NORMAL_GRAVITY_MULTIPLIER, PlayerState, STEP_HEIGHT, apply_relative_movement,
    effective_movement_speed, effects, ground_jump_velocity, inside,
};
use crate::{Aabb, CollisionWorld, PLAYER_HEIGHT, Vec3, aabb::FACE_CONTACT_TOLERANCE};
use std::ops::ControlFlow;

// Cover Jump Boost II while bounding both the prediction and the terrain scan.
const MAX_AUTO_JUMP_RISE: f64 = 2.6;
const DEFAULT_JUMP_RISE: f64 = jump_rise(DEFAULT_JUMP_HEIGHT, NORMAL_GRAVITY_MULTIPLIER as f32);

/// Predict the ascent only. Slow falling first affects the descent.
const fn jump_rise(mut speed: f32, retention: f32) -> f64 {
    let mut rise = 0.0;
    while speed > 0.0 {
        rise += speed as f64;
        if rise >= MAX_AUTO_JUMP_RISE {
            return MAX_AUTO_JUMP_RISE;
        }
        speed = effects::gravity_step(speed, NORMAL_GRAVITY as f32, retention);
    }
    rise
}

impl PlayerState {
    /// Look for a ledge above step height with room to stand on its actual top.
    /// A low ceiling can clip the jump arc without preventing the landing.
    pub fn approaching_ledge(
        &self,
        input: &MovementInput,
        world: &(impl CollisionWorld + ?Sized),
    ) -> bool {
        if !self.on_ground
            || self.jump_delay != 0
            || !input.vertical_physics.has_gravity
            || input.effects.levitation.is_some()
            || self
                .stuck
                .and_then(|contact| inside::stuck_multiplier(contact, input))
                .is_some()
        {
            return false;
        }
        // Shorten the lead for slow movement, but keep sprinting within walking reach.
        let ground_speed = effective_movement_speed(input);
        if !ground_speed.is_finite() || ground_speed <= 0.0 {
            return false;
        }
        let lookahead = 0.45 * f64::from((ground_speed / DEFAULT_MOVEMENT_SPEED as f32).min(1.0));
        let [strafe, forward] = input.processed_controls().move_vector;
        let mut travel = Vec3::ZERO;
        apply_relative_movement(&mut travel, strafe, forward, input.yaw_degrees, lookahead);
        if travel == Vec3::ZERO {
            return false;
        }
        let speed = ground_jump_velocity(input.effects);
        let retention = input.vertical_physics.vertical_drag_retention();
        let rise = if speed == DEFAULT_JUMP_HEIGHT && retention == NORMAL_GRAVITY_MULTIPLIER as f32
        {
            DEFAULT_JUMP_RISE
        } else {
            jump_rise(speed, retention)
        };
        if rise <= STEP_HEIGHT {
            return false;
        }
        let body = self.collision_box(PLAYER_HEIGHT);
        let feet = body.min.y;
        let tolerance = f64::from(FACE_CONTACT_TOLERANCE);
        let mut landing = feet;
        let mut ceiling = f64::INFINITY;
        let mut blocked = false;
        let path = body.swept(Vec3::new(travel.x, rise, travel.z));
        let result = world.visit_colliders(path, &mut |solid| {
            if solid.max.y <= feet || !crosses_footprint(body, travel, solid) {
                return ControlFlow::Continue(());
            }
            // A boost can reach above head height. Only jump for an obstacle in the
            // walking path, and never treat the roof above takeoff as a landing.
            let overhead = solid.min.y >= body.max.y - tolerance;
            blocked |= !overhead && solid.max.y > feet + STEP_HEIGHT;
            if solid.max.y <= feet + rise + tolerance
                && !(overhead && crosses_footprint(body, Vec3::ZERO, solid))
            {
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
        result.is_ok() && blocked && ceiling + tolerance >= landing + PLAYER_HEIGHT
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
