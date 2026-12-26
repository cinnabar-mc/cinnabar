//! Slime blocks that pistons move into actors.

use std::collections::BTreeSet;

use assets::block_shapes::PISTON_DIRECTIONS;
use world::ChunkKey;

use super::{Aabb, CollisionQuery, PaletteWorld, Vec3, WorldQueryError, block_floor};

impl PaletteWorld<'_> {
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
                            let origin = cell.map(f64::from);
                            let bounds = block
                                .collision()
                                .translated(Vec3::new(origin[0], origin[1], origin[2]));
                            Aabb::new(bounds.min.rounded(), bounds.max.rounded())
                        }),
                );
            }
        }
        columns.retain(|column| self.store.collision_revision(*column).is_some());
        Ok(CollisionQuery {
            value: slime,
            identity: self.identity_for_chunks(columns)?,
        })
    }
}
