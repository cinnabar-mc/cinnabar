//! Piston arms and the blocks they move, pushing movers.
//!
//! Each tick that a native client piston actor's progress changes (`PistonBlockActor::tick`),
//! its attached blocks move the actors around them, the farthest along the motion first. Then
//! `_moveCollidedEntities` pushes the actors inside the one-block cube at the arm's new
//! progress: the piston's position moved `progress` blocks along its facing.

use std::collections::{BTreeMap, BTreeSet};

use assets::block_shapes::PISTON_DIRECTIONS;
use world::ChunkKey;

use super::{Aabb, CollisionQuery, PaletteWorld, Vec3, WorldQueryError, block_floor};

/// Height above a block moved sideways within which a mover's feet ride on it.
const CARRY_HEIGHT: f32 = 0.05;

/// Blocks from a mover beyond which a moved block cannot meet it during one tick's pushes.
const MOVED_BLOCK_REACH: i32 = 4;

/// A piston arm or moved block that advanced on the simulated tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PistonPush {
    /// The space the arm's head or the moved block takes up, which pushes what it overlaps.
    pub cube: Aabb,
    /// Where it pushes: an arm's facing even while it retracts, a moved block's own motion.
    pub direction: [i32; 3],
    /// The space above a block moved sideways, whose movers ride along instead of being pushed.
    pub carry: Option<Aabb>,
    /// Whether the moved block reverses the vertical velocity of the movers it overlaps.
    pub bounces: bool,
}

impl PistonPush {
    /// The half block a mover standing on the moved block rides along with it. Native takes a
    /// mover whose horizontal centre is over the block and whose feet are not below its top.
    #[must_use]
    pub fn carried(&self, mover: Aabb, position: Vec3) -> Option<Vec3> {
        let carry = self.carry.filter(|carry| carry.intersects(mover))?;
        let above = |axis: usize| (carry.min[axis]..=carry.max[axis]).contains(&position[axis]);
        (mover.min.y as f32 >= carry.min.y as f32 && above(0) && above(2)).then(|| {
            let [x, y, z] = self.direction.map(|direction| f64::from(direction) * 0.5);
            Vec3::new(x, y, z)
        })
    }

    /// The move that takes `mover` clear of the cube, as native
    /// `_moveCollidedEntitiesHelper` computes it in `f32`: the first nonzero facing axis
    /// carries the mover's trailing face to the cube's leading face. `None` when the mover
    /// does not overlap the cube.
    #[must_use]
    pub fn delta(&self, mover: Aabb) -> Option<Vec3> {
        if !self.cube.intersects(mover) {
            return None;
        }
        let axis = (0..3).find(|&axis| self.direction[axis] != 0)?;
        let distance = if self.direction[axis] > 0 {
            self.cube.max[axis] as f32 - mover.min[axis] as f32
        } else {
            self.cube.min[axis] as f32 - mover.max[axis] as f32
        };
        let mut delta = Vec3::ZERO;
        delta[axis] = f64::from(distance);
        Some(delta)
    }
}

impl PaletteWorld<'_> {
    /// The arms and moved blocks that advance on `tick`'s update and can meet `query`, by
    /// piston position. Pistons in unloaded columns, or whose block cannot be read, push
    /// nothing.
    pub(super) fn moved_pistons(
        &self,
        query: Aabb,
        tick: u64,
    ) -> Result<CollisionQuery<Vec<PistonPush>>, WorldQueryError> {
        super::validate_collision_query(query)?;
        let (floor, ceiling) = (block_floor(query.min)?, block_floor(query.max)?);
        // An arm's cube lies at most one block from its piston along each axis.
        let min = floor.map(|value| value.saturating_sub(1));
        let max = ceiling.map(|value| value.saturating_add(1));
        let pistons: BTreeMap<_, _> = self
            .store
            .piston_actors_in(self.dimension, min, max)
            .chain(
                self.store
                    .moving_piston_actors(self.dimension)
                    .filter(|(_, actor)| !actor.piston_attached().is_empty())
                    .filter_map(|(key, actor)| Some((key, *actor.piston_motion()?))),
            )
            .filter_map(|(key, motion)| {
                let step = motion.step_at(tick);
                step.moved().then_some((key, step))
            })
            .collect();
        let near = |cell: &[i32; 3], reach| {
            (0..3).all(|axis| {
                (floor[axis].saturating_sub(reach)..=ceiling[axis].saturating_add(reach))
                    .contains(&cell[axis])
            })
        };
        let mut pushes = Vec::new();
        let mut columns = BTreeSet::new();
        let mut reachable = query;
        let margin = (query.max - query.min).component_max(Vec3::ONE) + Vec3::ONE;
        for (key, step) in pistons {
            let position = [key.x, key.y, key.z];
            let Some(actor) = self.store.block_entity(key) else {
                continue;
            };
            let origin = Vec3::new(key.x.into(), key.y.into(), key.z.into());
            // Earlier pushes can bring the arm into range. Attached cells can move one block either way.
            if !near(&position, MOVED_BLOCK_REACH)
                && !Aabb::new(origin - Vec3::ONE, origin + Vec3::ONE * 2.0).intersects(reachable)
                && !actor
                    .piston_attached()
                    .iter()
                    .any(|cell| near(cell, MOVED_BLOCK_REACH + 1))
            {
                continue;
            }
            let column = ChunkKey::new(self.dimension, key.x >> 4, key.z >> 4);
            if self.store.collision_revision(column).is_none() {
                continue;
            }
            columns.insert(column);
            let first = pushes.len();
            let Some(facing) = self
                .primary_runtime_id(position)
                .ok()
                .and_then(|id| self.registry.physics(id))
                .and_then(|physics| physics.actor_facing)
            else {
                continue;
            };
            let direction = PISTON_DIRECTIONS[usize::from(facing)];
            let motion_direction = if step.progress > step.last_progress {
                direction
            } else {
                direction.map(std::ops::Neg::neg)
            };
            let mut cells: Vec<[i32; 3]> = actor
                .piston_attached()
                .iter()
                .map(|attached| {
                    std::array::from_fn(|axis| {
                        attached[axis].saturating_add(motion_direction[axis])
                    })
                })
                .filter(|cell| near(cell, MOVED_BLOCK_REACH))
                .collect();
            cells.sort_by_key(|cell| std::cmp::Reverse(along(*cell, motion_direction)));
            for cell in cells {
                columns.insert(ChunkKey::new(self.dimension, cell[0] >> 4, cell[2] >> 4));
                pushes.extend(self.moved_block_push(cell, motion_direction, tick));
            }
            let min = std::array::from_fn::<_, 3, _>(|axis| {
                step.progress * direction[axis] as f32 + position[axis] as f32
            });
            pushes.push(PistonPush {
                cube: Aabb::new(
                    Vec3::new(min[0].into(), min[1].into(), min[2].into()),
                    Vec3::new(
                        (min[0] + 1.0).into(),
                        (min[1] + 1.0).into(),
                        (min[2] + 1.0).into(),
                    ),
                ),
                direction,
                carry: None,
                bounces: false,
            });
            for push in &pushes[first..] {
                if push.cube.intersects(reachable)
                    || push.carry.is_some_and(|carry| carry.intersects(reachable))
                {
                    // Allow the body to clear any face, including a step up while moving sideways.
                    reachable.min = reachable.min.component_min(push.cube.min - margin);
                    reachable.max = reachable.max.component_max(push.cube.max + margin);
                }
            }
        }
        columns.retain(|column| self.store.collision_revision(*column).is_some());
        Ok(CollisionQuery {
            value: pushes,
            identity: self.identity_for_chunks(columns)?,
        })
    }

    /// The push of the moving block at `cell`, whose piston moves it along `direction` on
    /// `tick`'s update.
    fn moved_block_push(
        &self,
        cell: [i32; 3],
        direction: [i32; 3],
        tick: u64,
    ) -> Option<PistonPush> {
        let block = self.moving_block(cell, |motion| motion.step_at(tick))?;
        let origin = Vec3::new(cell[0].into(), cell[1].into(), cell[2].into());
        let place = |bounds: Aabb| {
            let bounds = bounds.translated(origin);
            Aabb::new(bounds.min.rounded(), bounds.max.rounded())
        };
        let carry = (direction[1] == 0).then(|| {
            let from = place(block.previous_bounds());
            let top = from.max.y as f32;
            Aabb::new(
                Vec3::new(from.min.x, top.into(), from.min.z),
                Vec3::new(from.max.x, (top + CARRY_HEIGHT).into(), from.max.z),
            )
        });
        Some(PistonPush {
            cube: place(block.collision()),
            direction,
            carry,
            bounces: block.bounces,
        })
    }
}

/// How far `cell` lies along `direction`.
fn along(cell: [i32; 3], direction: [i32; 3]) -> i64 {
    (0..3)
        .map(|axis| i64::from(cell[axis]) * i64::from(direction[axis]))
        .sum()
}

#[cfg(test)]
mod tests;
