use std::{borrow::Cow, sync::Arc};

use super::{Aabb, BlockPhysics, CollisionRegistry, PaletteWorld, Vec3, WorldQueryError};
use assets::block_shapes::SelectionContext;

/// Registry cardinal direction, in the native door direction order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoorFacing {
    South,
    West,
    North,
    East,
}

/// Door properties retained from the block registry for paired-half collision queries.
#[derive(Debug, Clone)]
pub struct DoorState {
    /// Compiled class identity, shared by every state of the same door.
    pub family: [u8; 32],
    pub facing: DoorFacing,
    pub upper: bool,
    pub open: bool,
    pub hinge_right: bool,
}

impl CollisionRegistry {
    /// Attaches paired-door behavior to an existing registered runtime ID.
    pub fn set_door_state(&mut self, runtime_id: u32, state: DoorState) -> bool {
        let Some(block) = Arc::make_mut(&mut self.blocks).get_mut(runtime_id) else {
            return false;
        };
        block.door = Some(state);
        block.include_offset_halo(&mut self.offset_halo);
        true
    }

    /// Marks a block whose box stretches with the lid of the shulker box actor in its cell.
    /// Returns whether the id is registered.
    pub fn set_shulker_box(&mut self, runtime_id: u32) -> bool {
        let Some(block) = Arc::make_mut(&mut self.blocks).get_mut(runtime_id) else {
            return false;
        };
        block.shulker_box = true;
        true
    }
}

impl PaletteWorld<'_> {
    /// Resolves block-local collision shapes and position offsets without mutating the world.
    /// Proposed primary cells are visible to paired lookups.
    pub fn collision_shapes_with_updates(
        &self,
        position: [i32; 3],
        runtime_id: u32,
        updates: &[([i32; 3], u32)],
    ) -> Result<Cow<'_, [Aabb]>, WorldQueryError> {
        let physics =
            self.registry
                .physics(runtime_id)
                .ok_or(WorldQueryError::UnknownRuntimeId {
                    runtime_id,
                    block: position,
                })?;
        let shapes: Cow<'_, [Aabb]> =
            match self.resolved_door_shape_with_updates(position, physics, updates)? {
                Some(shape) => Cow::Owned(vec![shape]),
                None => Cow::Borrowed(&physics.shapes),
            };
        let cell_offset = Vec3::new(position[0] as f64, position[1] as f64, position[2] as f64);
        let offset = physics.shape_offset(position) - cell_offset;
        if offset == Vec3::ZERO {
            Ok(shapes)
        } else {
            Ok(Cow::Owned(
                shapes
                    .iter()
                    .map(|shape| shape.translated(offset))
                    .collect(),
            ))
        }
    }

    /// Resolves a door's lower facing/open state and upper hinge, or a piston arm's
    /// actor-placed pieces, at query time.
    pub(super) fn block_collision_shapes<'a>(
        &self,
        position: [i32; 3],
        physics: &'a BlockPhysics,
        query: Aabb,
    ) -> Result<Cow<'a, [Aabb]>, WorldQueryError> {
        let Some(_) = &physics.door else {
            if physics.selection_context == SelectionContext::PistonArm {
                // Native collision scans reach one cell beyond the query and add arm pieces
                // only from the arm's own cell, so a retracting arm's sleeve that pokes past
                // its piston is not found from two cells away; the halo stays unwidened.
                return self.piston_arm_collision(position, physics);
            }
            if physics.selection_context == SelectionContext::MovingBlock {
                return Ok(self
                    .moving_block_collision(position)
                    .map_or(Cow::Borrowed(&[][..]), |shape| Cow::Owned(vec![shape])));
            }
            if let Some(stretched) = self.stretched_shulker_box(position, physics) {
                return Ok(Cow::Owned(vec![stretched]));
            }
            return Ok(Cow::Borrowed(&physics.shapes));
        };
        let offset = Vec3::new(position[0] as f64, position[1] as f64, position[2] as f64);
        if !Aabb::new(Vec3::ZERO, Vec3::ONE)
            .translated(offset)
            .intersects(query)
        {
            return Ok(Cow::Borrowed(&[]));
        }
        Ok(Cow::Owned(vec![
            self.resolved_door_shape(position, physics)?
                .expect("door physics has one resolved shape"),
        ]))
    }

    /// Resolves fallback pick geometry for blocks without compiled selection shapes.
    ///
    /// Shulker boxes keep their closed cube for picks even while their collision box stretches.
    pub(super) fn block_fallback_pick_shapes<'a>(
        &self,
        position: [i32; 3],
        physics: &'a BlockPhysics,
        query: Aabb,
    ) -> Result<Cow<'a, [Aabb]>, WorldQueryError> {
        if physics.shulker_box {
            return Ok(Cow::Borrowed(&physics.shapes));
        }
        self.block_collision_shapes(position, physics, query)
    }

    /// The box of the shulker box at `position` while its lid reaches out of the cell. `None`
    /// unless `physics` is that of the cell's primary block: the actor can outlive a predicted
    /// break, and water shares its cell.
    fn stretched_shulker_box(&self, position: [i32; 3], physics: &BlockPhysics) -> Option<Aabb> {
        if !physics.shulker_box {
            return None;
        }
        let [x, y, z] = position;
        let key = world::BlockEntityKey::new(self.dimension, x, y, z);
        let lid = self.store.shulker_lid_on(key, self.tick())?;
        let primary = self.primary_runtime_id(position).ok()?;
        if !std::ptr::eq(self.registry.physics(primary)?, physics) {
            return None;
        }
        let reach = f64::from(lid.reach_at(self.tick()));
        let direction = lid.direction()?.map(f64::from);
        let mut stretched = Aabb::new(Vec3::ZERO, Vec3::ONE);
        for (axis, step) in direction.into_iter().enumerate() {
            stretched.min[axis] += step.min(0.0) * reach;
            stretched.max[axis] += step.max(0.0) * reach;
        }
        Some(stretched)
    }

    /// Resolves the paired door plane on the stack for frequent visibility queries.
    pub(super) fn resolved_door_shape(
        &self,
        position: [i32; 3],
        physics: &BlockPhysics,
    ) -> Result<Option<Aabb>, WorldQueryError> {
        self.resolved_door_shape_with_updates(position, physics, &[])
    }

    /// Uses proposed paired halves when present, otherwise reads the committed world.
    fn resolved_door_shape_with_updates(
        &self,
        position: [i32; 3],
        physics: &BlockPhysics,
        updates: &[([i32; 3], u32)],
    ) -> Result<Option<Aabb>, WorldQueryError> {
        let Some(door) = &physics.door else {
            return Ok(None);
        };
        let mut neighbor = position;
        neighbor[1] = neighbor[1]
            .checked_add(if door.upper { -1 } else { 1 })
            .ok_or(WorldQueryError::CoordinateOutOfRange)?;
        let runtime_id = match updates.iter().find(|(cell, _)| *cell == neighbor) {
            Some((_, runtime_id)) => *runtime_id,
            None => self.primary_runtime_id(neighbor)?,
        };
        let paired = self
            .registry
            .physics(runtime_id)
            .and_then(|block| block.door.as_ref())
            .filter(|other| other.family == door.family);
        let (facing, open, hinge) = paired.map_or((DoorFacing::South, false, false), |other| {
            let (lower, upper) = if door.upper {
                (other, door)
            } else {
                (door, other)
            };
            (lower.facing, lower.open, upper.hinge_right)
        });
        Ok(Some(door_box(facing, open, hinge)))
    }
}

/// Builds the current native door plane after resolving its paired state.
fn door_box(facing: DoorFacing, open: bool, hinge_right: bool) -> Aabb {
    let blocked = assets::door::DoorPose {
        direction: facing as u32,
        open,
        hinge_right,
        upper: false,
    }
    .plane();
    let thickness = f64::from(assets::door::THICKNESS);
    let far = f64::from(1.0_f32 - thickness as f32);
    let mut min = Vec3::ZERO;
    let mut max = Vec3::ONE;
    match blocked {
        0 => max.z = thickness,
        1 => min.x = far,
        2 => min.z = far,
        _ => max.x = thickness,
    }
    Aabb::new(min, max)
}
