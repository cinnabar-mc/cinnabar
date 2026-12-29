//! Collision query contract shared by live palettes and synthetic worlds.

use std::ops::ControlFlow;

use super::{
    Aabb, ActorMover, BlockPhysicsFacts, BlockPhysicsFlags, BlockPhysicsSample, CollisionQuery,
    CollisionRegistryIdentity, CollisionSnapshot, DEFAULT_SURFACE_FRICTION, LenientCollisionBoxes,
    LenientSkipCounts, ProvenancedCollider, SurfaceResponse, Vec3, WorldQueryError,
};

/// The nearest camera hit and the cells skipped along one segment.
pub type CameraSegmentEntry = Result<(Option<f64>, LenientSkipCounts), WorldQueryError>;

pub trait CollisionWorld {
    /// Requires terrain at the movement origin before prediction or anchor recovery.
    /// Worlds without streamed terrain need no availability check.
    fn ensure_movement_origin(&self, _feet: Vec3) -> Result<(), WorldQueryError> {
        Ok(())
    }

    /// Registry provenance for ticks that read no terrain. Bare shape adapters remain neutral.
    fn registry_identity(&self) -> CollisionRegistryIdentity {
        CollisionQuery::synthetic(()).identity.registry
    }

    /// Native liquid velocity impulse for the preceding collision pose. Worlds
    /// without liquid-state authority may omit it; palette snapshots retain the
    /// same neighbor sampling and immutable identity as live prediction.
    fn liquid_current(&self, _aabb: Aabb) -> Result<Option<CollisionQuery<Vec3>>, WorldQueryError> {
        Ok(None)
    }

    /// Primary air material, when the adapter retains palette material identity.
    fn primary_is_air(
        &self,
        _block: [i32; 3],
    ) -> Result<Option<CollisionQuery<bool>>, WorldQueryError> {
        Ok(None)
    }

    /// Whether the block pushes no body out of its own cell. Unknown ids are not one-way.
    fn is_one_way(&self, _runtime_id: u64) -> bool {
        false
    }

    /// Whether replacing the block lifts a body standing on it. Unknown ids lift none.
    fn raises_occupant(&self, _runtime_id: u64) -> bool {
        false
    }

    /// Retains the world read by this tick when the adapter supports historical replay.
    fn snapshot(&self) -> Option<CollisionSnapshot> {
        None
    }

    /// Shows the world as the client simulation tick `tick` leaves it, so piston arms stand
    /// at that tick's progress. Worlds without tick-dependent geometry ignore it.
    fn begin_tick(&self, _tick: u64) {}

    /// Where the slime blocks that pistons moved on the shown tick stand near `query`. Worlds
    /// without piston actors move none.
    fn moved_slime(
        &self,
        _query: Aabb,
    ) -> Result<Option<CollisionQuery<Vec<Aabb>>>, WorldQueryError> {
        Ok(None)
    }

    /// Whether a column that has not arrived lies within eight blocks of the volume a move covers.
    /// Worlds without streamed terrain miss none.
    fn is_near_absent_column(&self, _volume: Aabb) -> bool {
        false
    }

    /// Deepest overlap, per axis in blocks, that the solid actors around `body` let a
    /// `mover` be ejected from. Zero without any, which leaves its own limit in force.
    fn actor_ejection_limit(&self, _mover: ActorMover, _body: Aabb) -> [f32; 3] {
        [0.0; 3]
    }

    /// The boxes of the solid actors that block `mover` and meet `query`, which the collision
    /// queries report without a block.
    fn actor_boxes(&self, _mover: ActorMover, _query: Aabb) -> Vec<Aabb> {
        Vec::new()
    }

    /// Mobs other than the player whose box meets `region`.
    fn mobs_within(&self, _region: Aabb) -> u32 {
        0
    }

    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError>;

    /// Visits the colliders of [`Self::collision_boxes`] in order until `visitor` breaks, without
    /// an identity. Terrain past a break goes unchecked, so a query can succeed where
    /// [`Self::collision_boxes`] fails. Discard visited values if the query fails.
    fn visit_colliders(
        &self,
        query: Aabb,
        visitor: &mut dyn FnMut(Aabb) -> ControlFlow<()>,
    ) -> Result<(), WorldQueryError> {
        let _ = self
            .collision_boxes(query)?
            .value
            .into_iter()
            .try_for_each(visitor);
        Ok(())
    }

    /// Camera-only lenient companion to [`Self::collision_boxes`]: a cell with an
    /// unregistered runtime id or an unloaded chunk is skipped and tallied, not
    /// fatal, so a third-person boom still stops at known solids instead of
    /// collapsing near unknown blocks or chunk edges. Framing/bounds errors stay
    /// fatal; the strict authority contract of [`Self::collision_boxes`] is
    /// untouched. The default gives whole-region leniency for bare-AABB worlds;
    /// the palette adapter overrides it to skip per cell.
    fn collision_boxes_camera_lenient(
        &self,
        query: Aabb,
    ) -> Result<LenientCollisionBoxes, WorldQueryError> {
        match self.collision_boxes(query) {
            Ok(boxes) => Ok(LenientCollisionBoxes {
                value: boxes.value,
                skipped: LenientSkipCounts::default(),
            }),
            Err(WorldQueryError::UnknownRuntimeId { .. }) => Ok(LenientCollisionBoxes {
                skipped: LenientSkipCounts {
                    unknown_runtime_id: 1,
                    unloaded_chunk: 0,
                },
                ..Default::default()
            }),
            Err(WorldQueryError::UnloadedChunk(_)) => Ok(LenientCollisionBoxes {
                skipped: LenientSkipCounts {
                    unknown_runtime_id: 0,
                    unloaded_chunk: 1,
                },
                ..Default::default()
            }),
            Err(other) => Err(other),
        }
    }

    /// Visits camera colliders in scan order; live palettes borrow shapes without allocating.
    fn visit_collision_boxes_camera_lenient(
        &self,
        query: Aabb,
        visitor: &mut dyn FnMut(Aabb),
    ) -> Result<LenientSkipCounts, WorldQueryError> {
        let boxes = self.collision_boxes_camera_lenient(query)?;
        for shape in boxes.value {
            visitor(shape);
        }
        Ok(boxes.skipped)
    }

    /// Earliest fraction of the closed segment `origin..origin + delta` inside a camera collider,
    /// with the same leniency as [`Self::visit_collision_boxes_camera_lenient`].
    /// Live palettes walk only the cells along the segment, so cost is linear in its length.
    fn camera_segment_entry(
        &self,
        origin: Vec3,
        delta: Vec3,
    ) -> Result<(Option<f64>, LenientSkipCounts), WorldQueryError> {
        let end = origin + delta;
        let mut entry: Option<f64> = None;
        let skipped = self.visit_collision_boxes_camera_lenient(
            Aabb::new(origin.component_min(end), origin.component_max(end)),
            &mut |shape| {
                if let Some(hit) = shape.segment_entry(origin, delta) {
                    entry = Some(entry.map_or(hit, |best| best.min(hit)));
                }
            },
        )?;
        Ok((entry, skipped))
    }

    /// Clips a boom's eight parallel corner rays independently, in the supplied order.
    fn camera_segment_entries(&self, origins: [Vec3; 8], delta: Vec3) -> [CameraSegmentEntry; 8] {
        origins.map(|origin| self.camera_segment_entry(origin, delta))
    }

    /// Per-collider provenance companion to [`Self::collision_boxes`].
    ///
    /// The default derives every entry from [`Self::collision_boxes`] with
    /// both provenance facts absent; adapters that can attribute each emitted
    /// instance to its source palette cell override this method. Bounds,
    /// ordering, identity, and the error contract stay exactly those of the
    /// box-only surface either way.
    fn collision_boxes_with_provenance(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<Vec<ProvenancedCollider>>, WorldQueryError> {
        let boxes = self.collision_boxes(query)?;
        Ok(CollisionQuery {
            identity: boxes.identity,
            value: boxes
                .value
                .into_iter()
                .map(|aabb| ProvenancedCollider {
                    aabb,
                    block: None,
                    runtime_id: None,
                    cell_has_scaffolding: None,
                })
                .collect(),
        })
    }

    /// Colliders for a mover's own move, from the same scan as
    /// [`Self::collision_boxes_with_provenance`], plus the powder snow cells and
    /// falling blocks whose collision depends on the mover. The default reports neither.
    fn collision_boxes_for_mover(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<super::MoverColliders>, WorldQueryError> {
        let colliders = self.collision_boxes_with_provenance(query)?;
        Ok(CollisionQuery {
            identity: colliders.identity,
            value: super::MoverColliders {
                colliders: colliders.value,
                powder_snow: Vec::new(),
                falling_blocks: Vec::new(),
            },
        })
    }

    /// Colliders for a boat's move. The solid actors among them may differ from a player's.
    fn collision_boxes_for_boat(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<Vec<ProvenancedCollider>>, WorldQueryError> {
        self.collision_boxes_with_provenance(query)
    }

    /// Visits material facts from the primary layer upward, without retaining an identity.
    /// All layers are checked, including those after a visitor has found its answer.
    /// Discard visited values if the query fails. Palette worlds allocate no sample storage.
    fn visit_block_materials(
        &self,
        block: [i32; 3],
        visitor: &mut dyn FnMut(BlockPhysicsFacts),
    ) -> Result<(), WorldQueryError> {
        for facts in self.block_physics(block)?.layers {
            visitor(facts);
        }
        Ok(())
    }

    /// Reads all layers and folds their authority into this query's previous reads.
    fn sample_layers(
        &self,
        block: [i32; 3],
        identity: &mut Option<super::WorldCollisionIdentity>,
    ) -> Result<super::PhysicsLayers, WorldQueryError> {
        let sample = self.block_physics(block)?;
        super::WorldCollisionIdentity::accumulate(identity, sample.identity)?;
        Ok(super::PhysicsLayers::Owned(sample.layers))
    }

    /// False only if no primary block in this vertical span could provide the response.
    fn may_have_surface(&self, _bottom: [i32; 3], _top: i32, _surface: SurfaceResponse) -> bool {
        true
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        let origin = Vec3::new(
            f64::from(block[0]),
            f64::from(block[1]),
            f64::from(block[2]),
        );
        Ok(BlockPhysicsSample {
            layers: Box::new([BlockPhysicsFacts {
                friction: DEFAULT_SURFACE_FRICTION,
                horizontal_speed_factor: 1.0,
                vertical_speed_factor: 1.0,
                fluid_height_blocks: 0.0,
                flags: BlockPhysicsFlags::default(),
                surface_response: SurfaceResponse::None,
            }]),
            identity: self
                .collision_boxes(Aabb::new(origin, origin + Vec3::ONE))?
                .identity,
        })
    }
}
