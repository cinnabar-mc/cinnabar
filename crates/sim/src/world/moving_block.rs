//! Collision of the blocks a piston moves.
//!
//! A moving block stands in the cell it moves to and collides with the carried block's bounds
//! in whole cells: native floors the block's sliding position before it asks the carried block
//! for its shape. It fills both the cell the last piston update started from and the cell it
//! reached.

use assets::block_shapes::{PISTON_DIRECTIONS, SelectionContext};
use world::{ChunkKey, PistonMotion, PistonStep, ShapeActor};

use super::{Aabb, PaletteWorld, SurfaceResponse, Vec3};

/// A block a piston moves, resolved to the bounds it carries.
#[derive(Debug, Clone, Copy)]
pub(super) struct MovingBlock {
    bounds: Aabb,
    slide: Option<Slide>,
    /// Whether the carried block throws back the actors it pushes.
    pub(super) bounces: bool,
}

/// The motion of the piston that owns a moving block.
#[derive(Debug, Clone, Copy)]
struct Slide {
    direction: [i32; 3],
    expanding: bool,
    step: PistonStep,
}

impl MovingBlock {
    /// A block with `bounds` whose piston faces `direction`.
    pub(super) fn new(
        bounds: Aabb,
        direction: [i32; 3],
        expanding: bool,
        step: PistonStep,
        bounces: bool,
    ) -> Self {
        Self {
            bounds,
            slide: Some(Slide {
                direction,
                expanding,
                step,
            }),
            bounces,
        }
    }

    /// The carried bounds relative to the moving block's cell with the piston at `progress`.
    fn bounds_at(&self, progress: impl Fn(PistonStep) -> f32) -> Aabb {
        let Some(slide) = self.slide else {
            return self.bounds;
        };
        let progress = progress(slide.step) - if slide.expanding { 1.0 } else { 0.0 };
        let cell = slide
            .direction
            .map(|direction| f64::from((direction as f32 * progress).floor()));
        self.bounds.translated(Vec3::new(cell[0], cell[1], cell[2]))
    }

    /// The bounds in the cell the last piston update started from.
    pub(super) fn previous_bounds(&self) -> Aabb {
        self.bounds_at(|step| step.last_progress)
    }

    /// The bounds across the cells the last piston update started from and reached.
    pub(super) fn collision(&self) -> Aabb {
        let (previous, current) = (self.previous_bounds(), self.bounds_at(|step| step.progress));
        union(previous, current)
    }
}

impl PaletteWorld<'_> {
    /// The local collision of the moving block at `position`, or `None` when its actor is
    /// absent or carries a block without collision.
    pub(super) fn moving_block_collision(&self, position: [i32; 3]) -> Option<Aabb> {
        let block = self.moving_block(position, |motion| motion.step_at(self.tick()))?;
        Some(block.collision())
    }

    /// The piston that owns the moving block at `position`.
    pub(super) fn moving_block_piston(&self, position: [i32; 3]) -> Option<[i32; 3]> {
        match self.selection_actor(position)?.shape_actor() {
            ShapeActor::Moving { piston, .. } => Some(*piston),
            _ => None,
        }
    }

    /// Whether `runtime_id` at `position` is a moving block that a landing body bounces off.
    ///
    /// Bedrock asks the cell at the lower corner of the block's collision. A push along a positive
    /// axis starts in the cell before, which holds no slime any more.
    pub(super) fn carries_slime(&self, runtime_id: u32, position: [i32; 3]) -> bool {
        let moving = |cell| self.moving_block(cell, |motion| motion.step_at(self.tick()));
        self.registry
            .physics(runtime_id)
            .is_some_and(|physics| physics.selection_context == SelectionContext::MovingBlock)
            && moving(position).is_some_and(|block| {
                let corner = block.collision().min;
                let steps = [corner.x, corner.y, corner.z].map(|axis| axis.floor() as i32);
                match steps {
                    [0, 0, 0] => block.bounces,
                    _ => moving(std::array::from_fn(|axis| position[axis] + steps[axis]))
                        .is_some_and(|block| block.bounces),
                }
            })
    }

    /// Resolves the moving block at `position` with its piston at `step` of its motion. A piston
    /// that is unloaded or has no actor leaves the block at rest in its own cell.
    pub(super) fn moving_block(
        &self,
        position: [i32; 3],
        step: impl Fn(PistonMotion) -> PistonStep,
    ) -> Option<MovingBlock> {
        let actor = self.selection_actor(position)?;
        let ShapeActor::Moving {
            state_identity,
            piston,
            expanding,
        } = actor.shape_actor()
        else {
            return None;
        };
        let carried = self.registry.shape_physics(state_identity)?;
        let bounds = carried.shapes.iter().copied().reduce(union)?;
        let slide = self
            .piston_motion(*piston)
            .map(|(direction, motion)| Slide {
                direction,
                expanding: *expanding,
                step: step(motion),
            });
        Some(MovingBlock {
            bounds,
            slide,
            bounces: carried.surface_response == SurfaceResponse::Slime,
        })
    }

    /// The facing and motion of the piston at `position` in a loaded column.
    fn piston_motion(&self, position: [i32; 3]) -> Option<([i32; 3], PistonMotion)> {
        let column = ChunkKey::new(self.dimension, position[0] >> 4, position[2] >> 4);
        self.store.collision_revision(column)?;
        let facing = self
            .registry
            .physics(self.primary_runtime_id(position).ok()?)?
            .actor_facing?;
        let motion = *self.selection_actor(position)?.piston_motion()?;
        Some((PISTON_DIRECTIONS[usize::from(facing)], motion))
    }
}

/// The smallest box around both boxes.
pub(super) fn union(a: Aabb, b: Aabb) -> Aabb {
    Aabb::new(a.min.component_min(b.min), a.max.component_max(b.max))
}
