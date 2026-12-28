//! Farmland and mud lift whoever stands on them when another block takes their place, as when
//! farmland is trampled to dirt. Any other block leaves the player embedded in its successor.

use serde::{Deserialize, Serialize};

use super::{PlayerState, state::TickTerrain};
use crate::{
    Aabb, CollisionWorld, ProvenancedCollider, Vec3, WorldCollisionIdentity, WorldQueryError,
};

/// Raising blocks whose cells the body ended its move in. A player's width reaches four at most.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RaisingFloor([Option<[i32; 3]>; 4]);

impl RaisingFloor {
    pub(super) const NONE: Self = Self([None; 4]);

    /// Collects the raising blocks among `colliders` whose cells `body` occupies.
    pub(super) fn under(
        world: &impl CollisionWorld,
        body: Aabb,
        colliders: &[ProvenancedCollider],
    ) -> Self {
        let mut cells = colliders
            .iter()
            .filter(|collider| {
                collider
                    .runtime_id
                    .is_some_and(|id| world.raises_occupant(id))
            })
            .filter_map(|collider| collider.block)
            .filter(|cell| cell_bounds(*cell).intersects(body));
        Self(std::array::from_fn(|_| cells.next()))
    }

    /// Whether the body ended its move clear of raising blocks.
    pub(super) fn is_empty(&self) -> bool {
        self.0[0].is_none()
    }
}

/// Stands `next` on the blocks that replaced its raising floor since the preceding tick, unless
/// the server has placed it elsewhere. A replayed tick repeats the lift it first had, wherever
/// the body now is.
/// Returns the identity of the terrain read.
pub(super) fn lift(
    world: &impl CollisionWorld,
    next: &mut PlayerState,
) -> Result<Option<WorldCollisionIdentity>, WorldQueryError> {
    if let Some(replayed) = next.replayed_terrain {
        next.raising_floor = RaisingFloor::NONE;
        next.terrain = TickTerrain {
            lift: replayed.lift,
            ..TickTerrain::NONE
        };
        if replayed.lift > 0.0 {
            next.set_position(Vec3 {
                y: next.position.y + replayed.lift,
                ..next.position
            });
        }
        return Ok(None);
    }
    let mut identity: Option<WorldCollisionIdentity> = None;
    let mut top = next.position.y;
    let body = next.collision_box(next.moving_height(crate::PLAYER_HEIGHT));
    for cell in std::mem::take(&mut next.raising_floor)
        .0
        .into_iter()
        .flatten()
        .filter(|cell| cell_bounds(*cell).intersects(body))
    {
        let floor = world.collision_boxes_with_provenance(cell_bounds(cell))?;
        identity = Some(match identity {
            Some(read) => read.merge(&floor.identity)?,
            None => floor.identity,
        });
        let successor = || {
            floor
                .value
                .iter()
                .filter(|collider| collider.block == Some(cell))
        };
        let replaced = !successor().any(|collider| {
            collider
                .runtime_id
                .is_some_and(|id| world.raises_occupant(id))
        });
        if replaced {
            top = successor().fold(top, |top, collider| top.max(collider.aabb.max.y));
        }
    }
    next.terrain = TickTerrain {
        lift: top - next.position.y,
        ..TickTerrain::NONE
    };
    if next.terrain.lift > 0.0 {
        next.set_position(Vec3 {
            y: top,
            ..next.position
        });
    }
    Ok(identity)
}

/// The unit cube of `cell`.
fn cell_bounds(cell: [i32; 3]) -> Aabb {
    let corner = Vec3::new(f64::from(cell[0]), f64::from(cell[1]), f64::from(cell[2]));
    Aabb::new(corner, corner + Vec3::ONE)
}
