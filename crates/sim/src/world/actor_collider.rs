//! Solid actors as movement colliders.

use crate::{Aabb, Vec3};

/// Reach, in blocks past its box on every side, of a solid actor's ejection limit.
const EJECTION_REACH: Vec3 = Vec3::new(2.0, 2.0, 2.0);

/// The box of one solid actor and how it ejects the movers around it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActorCollider {
    pub bounds: Aabb,
    /// Deepest overlap, per axis in blocks, that nearby movers are still ejected from, whether
    /// they overlap this actor or terrain.
    pub ejection_limit: [f32; 3],
}

/// The largest limit on each axis among the `colliders` within reach of `mover`.
pub(super) fn ejection_limit(colliders: &[ActorCollider], mover: Aabb) -> [f32; 3] {
    let reach = Aabb::new(mover.min - EJECTION_REACH, mover.max + EJECTION_REACH);
    colliders
        .iter()
        .filter(|collider| collider.bounds.intersects(reach))
        .fold([0.0; 3], |limit, collider| {
            std::array::from_fn(|axis| limit[axis].max(collider.ejection_limit[axis]))
        })
}
