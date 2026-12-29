//! The block shapes a move meets.
//!
//! Vanilla gathers the shapes around a body once per tick and keeps them with the tick. A
//! replay meets the kept shapes again, even once the blocks have changed, and reads the world
//! only where it moves outside the kept volume.

use std::sync::Arc;

use super::{PlayerState, STEP_HEIGHT, depenetration::encloses};
use crate::{
    Aabb, ActorMover, CollisionQuery, CollisionWorld, ProvenancedCollider, Vec3, WorldQueryError,
};

/// Sneak support extends slightly below the ordinary step height, rounded before translation.
pub(super) const SNEAK_SUPPORT_DEPTH: f64 = (STEP_HEIGHT as f32 * 1.01_f32) as f64;
/// Squared distance, two blocks, from where a tick first ran at which its replay meets the world
/// instead.
const MAX_REPLAY_OFFSET_SQUARED: f64 = 4.0;

/// The block shapes one tick's move met. Actors and unloaded columns are never kept.
#[derive(Debug)]
struct MetShapes {
    /// Where the body stood before the move.
    origin: Vec3,
    volume: Aabb,
    shapes: Box<[ProvenancedCollider]>,
}

/// The shapes a tick kept. Equal states may have kept different ones, since a replayed tick holds
/// on to those of its first run.
#[derive(Debug, Clone, Default)]
pub struct KeptShapes(Option<Arc<MetShapes>>);

impl PartialEq for KeptShapes {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl KeptShapes {
    pub(crate) const NONE: Self = Self(None);
}

/// One tick's requested move.
#[derive(Debug, Clone, Copy)]
pub(super) struct Move {
    pub mover: ActorMover,
    pub origin: Vec3,
    pub start: Aabb,
    pub velocity: Vec3,
    pub step_height: f64,
}

/// Answers the collision queries of one tick's move.
pub(super) struct MoveShapes<'a, W> {
    world: &'a W,
    mover: ActorMover,
    /// The gathered volume and its colliders. Absent when the volume cannot be read, which
    /// leaves each query to the world.
    gathered: Option<(Aabb, CollisionQuery<Vec<ProvenancedCollider>>)>,
}

impl<'a, W: CollisionWorld> MoveShapes<'a, W> {
    /// Gathers and keeps the shapes a tick that first runs can meet.
    pub(super) fn first(world: &'a W, request: Move, kept: &mut KeptShapes) -> Self {
        let shapes = Self::gather(world, request);
        *kept = KeptShapes(shapes.gathered.as_ref().map(|(volume, query)| {
            Arc::new(MetShapes {
                origin: request.origin,
                volume: *volume,
                shapes: query
                    .value
                    .iter()
                    .filter(|collider| collider.block.is_some())
                    .copied()
                    .collect(),
            })
        }));
        shapes
    }

    /// Gathers the shapes a replayed tick meets, given the ones its first run kept.
    pub(super) fn again(world: &'a W, request: Move, kept: &KeptShapes) -> Self {
        let mut shapes = Self::gather(world, request);
        if let Some((volume, query)) = &mut shapes.gathered
            && let Some(met) = kept.0.as_ref().filter(|met| {
                (met.origin - request.origin).length_squared() < MAX_REPLAY_OFFSET_SQUARED
            })
        {
            query.value.retain(|collider| {
                collider.block.is_none() || !encloses(met.volume, overlap(collider.aabb, *volume))
            });
            query.value.splice(
                0..0,
                met.shapes
                    .iter()
                    .filter(|collider| collider.aabb.intersects(*volume))
                    .copied(),
            );
        }
        shapes
    }

    /// The shapes `next` meets from `start`, kept with it.
    pub(super) fn of_player(
        world: &'a W,
        next: &mut PlayerState,
        start: Aabb,
        step_height: f64,
    ) -> Self {
        let request = Move {
            mover: ActorMover::Player,
            origin: next.position,
            start,
            velocity: next.velocity,
            step_height,
        };
        if next.replayed_terrain.is_some() {
            Self::again(world, request, &next.kept_shapes)
        } else {
            Self::first(world, request, &mut next.kept_shapes)
        }
    }

    fn gather(world: &'a W, request: Move) -> Self {
        let volume = volume(request);
        Self {
            gathered: read(world, request.mover, volume)
                .ok()
                .map(|query| (volume, query)),
            world,
            mover: request.mover,
        }
    }

    /// Leaves every query to `world`.
    #[cfg(test)]
    pub(super) const fn unread(world: &'a W) -> Self {
        Self {
            world,
            mover: ActorMover::Player,
            gathered: None,
        }
    }

    pub(super) const fn world(&self) -> &'a W {
        self.world
    }

    /// The colliders that meet `query`.
    pub(super) fn within(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<Vec<ProvenancedCollider>>, WorldQueryError> {
        let Some((_, gathered)) = self
            .gathered
            .as_ref()
            .filter(|(volume, _)| encloses(*volume, query))
        else {
            return read(self.world, self.mover, query);
        };
        crate::world::validate_collision_query(query)?;
        Ok(CollisionQuery {
            value: gathered
                .value
                .iter()
                .filter(|collider| collider.aabb.intersects(query))
                .copied()
                .collect(),
            identity: gathered.identity.clone(),
        })
    }
}

fn read(
    world: &impl CollisionWorld,
    mover: ActorMover,
    query: Aabb,
) -> Result<CollisionQuery<Vec<ProvenancedCollider>>, WorldQueryError> {
    crate::world::validate_collision_query(query)?;
    match mover {
        ActorMover::Player => world.collision_boxes_with_provenance(query),
        ActorMover::Boat => world.collision_boxes_for_boat(query),
    }
}

/// The part of `shape` inside `volume`, which it meets.
fn overlap(shape: Aabb, volume: Aabb) -> Aabb {
    Aabb::new(
        shape.min.component_max(volume.min),
        shape.max.component_min(volume.max),
    )
}

/// Everything a move can reach, with the floor under it, its sneak support and its auto-step.
fn volume(request: Move) -> Aabb {
    let Move {
        start,
        velocity,
        step_height,
        ..
    } = request;
    let support = match request.mover {
        ActorMover::Player => SNEAK_SUPPORT_DEPTH as f32,
        ActorMover::Boat => 0.0,
    };
    let mut volume = start.swept(velocity);
    let below = (0.2_f32 + (velocity.y as f32).abs()).max(support);
    let above = (step_height as f32).max(0.08) + (velocity.y as f32).max(0.0);
    volume.min.y = f64::from((start.min.y as f32 - below).next_down());
    volume.max.y = f64::from((start.max.y as f32 + above).next_up());
    volume
}
