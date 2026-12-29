//! The velocity a collision leaves.

use super::{MovementInput, collision::ResolvedMotion, inside};
use crate::{Aabb, CollisionWorld, SurfaceResponse, Vec3};

/// The move that ran into something.
pub(super) struct Impact {
    /// The velocity before the collision.
    pub velocity: Vec3,
    /// The volume the requested move covers.
    pub volume: Aabb,
    /// The block a downward collision landed on.
    pub surface: SurfaceResponse,
}

/// Stops or reflects `velocity` on the axes `motion` collided on.
///
/// Like in vanilla, a column near the move that has not arrived changes every collision: the
/// horizontal speed outlasts it, and nothing bounces.
pub(super) fn settle(
    world: &impl CollisionWorld,
    motion: &ResolvedMotion,
    impact: Impact,
    input: &MovementInput,
    velocity: &mut Vec3,
) {
    let collisions = motion.collisions;
    if !(collisions.x || collisions.y || collisions.z) {
        return;
    }
    let before = impact.velocity;
    let after = if world.is_near_absent_column(impact.volume) {
        Vec3::new(before.x, 0.0, before.z)
    } else {
        let reflected = |axis| input.vertical_physics.reflected(axis, input.sneaking);
        Vec3::new(
            reflected(before.x),
            inside::rebound(impact.surface, before.y, input),
            reflected(before.z),
        )
    };
    if collisions.x {
        velocity.x = after.x;
    }
    if collisions.y {
        velocity.y = after.y;
    }
    if collisions.z {
        velocity.z = after.z;
    }
}
