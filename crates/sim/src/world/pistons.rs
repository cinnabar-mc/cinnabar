//! Slime blocks that pistons move into actors.

use std::collections::BTreeSet;

use assets::block_shapes::{PISTON_DIRECTIONS, SelectionContext};
use world::ChunkKey;

use super::{
    Aabb, CollisionQuery, PaletteWorld, SurfaceResponse, Vec3, WorldQueryError, block_floor,
    moving_block::{MovingBlock, union},
};

/// An attached block that left its cell before the server said so.
#[derive(Debug, Clone, Copy)]
pub(super) struct CarriedBlock {
    pub(super) from: [i32; 3],
    to: [i32; 3],
    pub(super) piston: [i32; 3],
    pub(super) runtime_id: u32,
    pub(super) shape: Aabb,
    bounces: bool,
}

/// Whether a block a piston moves out of `attached` may reach the cells `floor..=ceiling`. It
/// stands up to one cell off, halfway into a second.
fn within_piston_reach(attached: [i32; 3], floor: [i32; 3], ceiling: [i32; 3]) -> bool {
    (0..3).all(|axis| {
        (floor[axis].saturating_sub(2)..=ceiling[axis].saturating_add(2)).contains(&attached[axis])
    })
}

/// The lowest corner of `cell`.
fn corner(cell: [i32; 3]) -> Vec3 {
    let [x, y, z] = cell.map(f64::from);
    Vec3::new(x, y, z)
}

impl PaletteWorld<'_> {
    /// The blocks near the cells `floor..=ceiling` that pistons have carried off before the
    /// server's updates replaced them, as the client moves them by itself.
    ///
    /// Distant pistons are left out, so they cannot use up a query's chunks.
    pub(super) fn carried_blocks(&self, floor: [i32; 3], ceiling: [i32; 3]) -> Vec<CarriedBlock> {
        let mut blocks = Vec::new();
        for (key, actor) in self.store.moving_piston_actors(self.dimension) {
            let Some((motion, expanding)) = actor
                .piston_motion()
                .and_then(|motion| Some((motion, motion.extends()?)))
            else {
                continue;
            };
            let mut attached = actor
                .piston_attached()
                .iter()
                .copied()
                .filter(|cell| within_piston_reach(*cell, floor, ceiling))
                .peekable();
            if attached.peek().is_none() {
                continue;
            }
            let position = [key.x, key.y, key.z];
            let Some(facing) = self
                .primary_runtime_id(position)
                .ok()
                .and_then(|id| self.registry.physics(id))
                .and_then(|physics| physics.actor_facing)
            else {
                continue;
            };
            let facing_direction = PISTON_DIRECTIONS[usize::from(facing)];
            let direction = facing_direction.map(|axis| if expanding { axis } else { -axis });
            for from in attached {
                let Some((runtime_id, physics)) = self
                    .primary_runtime_id(from)
                    .ok()
                    .filter(|id| *id != self.registry.air_runtime_id)
                    .and_then(|id| Some((id, self.registry.physics(id)?)))
                    .filter(|(_, physics)| {
                        physics.selection_context != SelectionContext::MovingBlock
                    })
                else {
                    continue;
                };
                let Some(bounds) = physics.shapes.iter().copied().reduce(union) else {
                    continue;
                };
                let entered =
                    std::array::from_fn(|axis| from[axis].saturating_add(direction[axis]));
                let block = MovingBlock::new(
                    bounds,
                    facing_direction,
                    expanding,
                    motion.step_at(self.tick()),
                    physics.surface_response == SurfaceResponse::Slime,
                );
                blocks.push(CarriedBlock {
                    from,
                    to: entered,
                    piston: position,
                    runtime_id,
                    shape: block.collision().translated(corner(entered)),
                    bounces: block.bounces && motion.step_at(self.tick()).moved(),
                });
            }
        }
        blocks
    }

    /// Where the slime blocks that pistons moved on the shown tick stand, among those whose
    /// cells `query` reaches into. Pistons in unloaded columns, or whose block cannot be read,
    /// move none.
    pub(super) fn slime_moved_near(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        super::validate_collision_query(query)?;
        let (floor, ceiling) = (block_floor(query.min)?, block_floor(query.max)?);
        // A block halfway into its cell still reaches back into the one it leaves.
        let near = |cell: &[i32; 3]| {
            (0..3).all(|axis| {
                (floor[axis].saturating_sub(1)..=ceiling[axis].saturating_add(1))
                    .contains(&cell[axis])
            })
        };
        let mut slime = Vec::new();
        let mut columns = BTreeSet::new();
        for (key, actor) in self.store.moving_piston_actors(self.dimension) {
            let Some(step) = actor
                .piston_motion()
                .map(|motion| motion.step_at(self.tick()))
                .filter(|step| step.moved())
            else {
                continue;
            };
            // Distant pistons leave no trace, so they cannot use up the query's chunks.
            if !actor
                .piston_attached()
                .iter()
                .any(|cell| within_piston_reach(*cell, floor, ceiling))
            {
                continue;
            }
            let column = ChunkKey::new(self.dimension, key.x >> 4, key.z >> 4);
            if self.store.collision_revision(column).is_none() {
                continue;
            }
            columns.insert(column);
            let Some(facing) = self
                .primary_runtime_id([key.x, key.y, key.z])
                .ok()
                .and_then(|id| self.registry.physics(id))
                .and_then(|physics| physics.actor_facing)
            else {
                continue;
            };
            let sign = if step.progress > step.last_progress {
                1
            } else {
                -1
            };
            let direction = PISTON_DIRECTIONS[usize::from(facing)].map(|axis| axis * sign);
            for cell in actor
                .piston_attached()
                .iter()
                .map(|attached| {
                    std::array::from_fn(|axis| attached[axis].saturating_add(direction[axis]))
                })
                .filter(near)
            {
                columns.insert(ChunkKey::new(self.dimension, cell[0] >> 4, cell[2] >> 4));
                slime.extend(
                    self.moving_block(cell, |motion| motion.step_at(self.tick()))
                        .filter(|block| block.bounces)
                        .map(|block| {
                            let bounds = block.collision().translated(corner(cell));
                            Aabb::new(bounds.min.rounded(), bounds.max.rounded())
                        }),
                );
            }
        }
        // A block whose moving block the server already sent counts as that one alone.
        slime.extend(
            self.carried_blocks(floor, ceiling)
                .into_iter()
                .filter(|block| block.bounces && self.moving_block_piston(block.to).is_none())
                .map(|block| block.shape),
        );
        columns.retain(|column| self.store.collision_revision(*column).is_some());
        Ok(CollisionQuery {
            value: slime,
            identity: self.identity_for_chunks(columns)?,
        })
    }
}
