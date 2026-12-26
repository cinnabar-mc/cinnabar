//! Borrowed visibility queries share interaction geometry without allocating hit provenance.

use super::{
    super::section::BlockLayers, Candidate, FloatRay, InspectedCells, RayReads, TraversalState,
    candidate_precedes, crossing_order, ray_box, ray_union_box, validate_ray,
};
use crate::{Aabb, PaletteWorld, Vec3, WorldQueryError};
use std::borrow::Cow;

mod aim;

/// A rendered-camera intercept; interaction authority must still use a revision-bearing query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraBlockHit {
    pub block_pos: [i32; 3],
    pub face: u8,
    pub hit_local: Vec3,
    pub runtime_id: u32,
    pub distance: f64,
    /// Absolute bounds of the intercepted selection shape.
    pub selection_bounds: Aabb,
    /// Flowing primary liquids obstruct aim rays but cannot become targets.
    pub targetable: bool,
}

impl PaletteWorld<'_> {
    /// Finds a selection-shape intercept without retaining chunk revisions.
    pub fn camera_visibility_ray(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f64,
    ) -> Result<Option<CameraBlockHit>, WorldQueryError> {
        let origin = origin.rounded();
        let max_distance = f64::from(max_distance as f32);
        let direction = validate_ray(origin, direction, max_distance)?;
        let mut state = TraversalState::new(origin, direction, max_distance)?;
        let mut best = None;
        let mut bounds = Aabb::new(Vec3::ZERO, Vec3::ZERO);
        let ray = state.ray;
        let mut reads = RayReads::camera();
        let mut inspected = InspectedCells::new(ray, self.registry.selection_ray_halo());
        let mut inspect = |cell, best: &mut Option<Candidate>| {
            inspected.visit(self, &mut reads, cell, [0; 3], |block, section, _| {
                if let Some(chunk) = section.blocks.filter(|chunk| !chunk.storages().is_empty()) {
                    for id in
                        BlockLayers::new(Some(chunk), block, self.registry.air_runtime_id).iter()
                    {
                        self.inspect_camera_block(block, id, ray, direction, best, &mut bounds)?;
                    }
                }
                Ok(())
            })
        };
        loop {
            inspect(state.cell, &mut best)?;
            let next = state.next_crossing();
            if best
                .as_ref()
                .is_some_and(|hit| crossing_order(hit.fraction, next).is_lt())
                || next > 1.0
            {
                break;
            }
            for cell in state.advance(next)? {
                inspect(cell, &mut best)?;
            }
        }
        Ok(best.map(|hit| CameraBlockHit {
            block_pos: hit.block_pos,
            face: hit.face,
            hit_local: hit.hit_local,
            runtime_id: hit.runtime_id,
            distance: hit.distance,
            selection_bounds: bounds,
            targetable: true,
        }))
    }

    /// Tests the current paired-door plane or the registered selection shapes.
    fn inspect_camera_block(
        &self,
        block: [i32; 3],
        runtime_id: u32,
        ray: FloatRay,
        direction: Vec3,
        best: &mut Option<Candidate>,
        bounds: &mut Aabb,
    ) -> Result<(), WorldQueryError> {
        let physics = self
            .registry
            .physics(runtime_id)
            .ok_or(WorldQueryError::UnknownRuntimeId { runtime_id, block })?;
        if !self.may_pick(physics) {
            return Ok(());
        }
        let door = if physics.pick_shapes.is_none() {
            self.resolved_door_shape(block, physics)?
        } else {
            None
        };
        let shapes = if physics.pick_shapes.is_some() {
            self.selection_shapes_at(block, physics)?
        } else {
            Cow::Borrowed(
                door.as_slice()
                    .first()
                    .map_or(&*physics.shapes, |_| door.as_slice()),
            )
        };
        let offset = Vec3::new(
            f64::from(block[0]),
            f64::from(block[1]),
            f64::from(block[2]),
        );
        let shape_offset = physics.shape_offset(block);
        for (shape_index, &shape) in shapes.iter().enumerate() {
            if shape.min.x == shape.max.x
                || shape.min.y == shape.max.y
                || shape.min.z == shape.max.z
            {
                continue;
            }
            let shape = shape.translated(shape_offset);
            let Some((fraction, distance, face, point)) =
                ray_union_box(ray, direction, shape, &shapes, shape_offset)
            else {
                continue;
            };
            let local = point - offset;
            let candidate = Candidate {
                block_pos: block,
                runtime_id,
                shape_index,
                distance,
                fraction,
                face,
                hit_local: Vec3::new(
                    local.x.clamp(0.0, 1.0),
                    local.y.clamp(0.0, 1.0),
                    local.z.clamp(0.0, 1.0),
                ),
                hit_world: point,
                overlay: None,
            };
            if best
                .as_ref()
                .is_none_or(|previous| candidate_precedes(&candidate, previous))
            {
                *best = Some(candidate);
                *bounds = shape;
            }
        }
        Ok(())
    }
}
