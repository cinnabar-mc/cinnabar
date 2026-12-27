//! Solid actors as movement colliders.

use crate::{Aabb, Vec3};

/// Reach, in blocks past its box on every side, of a solid actor's ejection limit.
const EJECTION_REACH: Vec3 = Vec3::new(2.0, 2.0, 2.0);

/// What moves against solid actors; each kind is blocked by its own set of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorMover {
    /// Blocked by collidable actors.
    Player,
    /// Blocked by stackable actors.
    Boat,
}

/// The box of one solid actor and how it ejects the movers around it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActorCollider {
    pub bounds: Aabb,
    pub collidable: bool,
    pub stackable: bool,
    /// Whether players collide only while the top is no higher than their feet, as with a
    /// falling block.
    pub falling_block: bool,
    /// Deepest overlap, per axis in blocks, that nearby movers are still ejected from, whether
    /// they overlap this actor or terrain.
    pub ejection_limit: [f32; 3],
}

impl ActorCollider {
    pub(super) fn blocks(&self, mover: ActorMover) -> bool {
        match mover {
            ActorMover::Player => self.collidable && !self.falling_block,
            ActorMover::Boat => self.stackable,
        }
    }
}

/// The largest limit on each axis among the `colliders` that block `mover` within reach of its `body`.
pub(super) fn ejection_limit(
    colliders: &[ActorCollider],
    mover: ActorMover,
    body: Aabb,
) -> [f32; 3] {
    let reach = Aabb::new(body.min - EJECTION_REACH, body.max + EJECTION_REACH);
    colliders
        .iter()
        .filter(|collider| {
            (collider.blocks(mover) || (mover == ActorMover::Player && collider.falling_block))
                && collider.bounds.intersects(reach)
        })
        .fold([0.0; 3], |limit, collider| {
            std::array::from_fn(|axis| limit[axis].max(collider.ejection_limit[axis]))
        })
}
