use super::super::{super::section::SectionCache, crossing_order, simultaneous_crossing};
use super::{
    BlockLayers, CameraBlockHit, FloatRay, InspectedCells, RayReads, TraversalState, ray_box,
    validate_ray,
};
use crate::{Aabb, BlockPhysicsFlags, PaletteWorld, Vec3, WorldQueryError};
use world::SubChunkKey;

impl<'world> PaletteWorld<'world> {
    /// Aim sampling clips cell cubes; visibility clips outlines. Both retain the actual outline.
    pub fn camera_aim_ray(
        &self,
        origin: Vec3,
        end: Vec3,
        max_steps: u32,
        outlines: bool,
        liquids: bool,
    ) -> Result<Option<CameraBlockHit>, WorldQueryError> {
        let origin = origin.rounded();
        let end = end.rounded();
        let direction = end - origin;
        let length = f64::from((direction.length_squared() as f32).sqrt());
        validate_ray(origin, direction, length)?;
        // Preserve the supplied endpoint instead of rebuilding it from a normalized ray.
        let mut state = TraversalState::new(origin, direction, 1.0)?;
        let halo = self.registry.selection_ray_halo();
        let mut inspected = outlines.then(|| InspectedCells::new(state.ray, halo));
        let mut reads = RayReads::camera();
        let mut section = SectionCache::default();
        let mut pending = None;
        let mut additional = Vec::new();
        let mut inspect = |state: &TraversalState| -> Result<_, WorldQueryError> {
            let Some(inspected) = &mut inspected else {
                let layers = self.camera_aim_layers(state.cell, &mut section)?;
                return Ok(self
                    .camera_aim_cell(state.cell, layers, origin, direction, false, liquids)?
                    .map(|(_, hit)| hit));
            };
            let cutoff = state.next_crossing().min(1.0);
            let crossing = std::array::from_fn(|axis| {
                if simultaneous_crossing(state.next[axis], cutoff) {
                    state.step[axis]
                } else {
                    0
                }
            });
            let mut best = None;
            // A newly visible owner may have been clipped several steps before its intercept.
            let mut waiting = |&(fraction, hit): &(f32, CameraBlockHit)| {
                if !(0..3)
                    .all(|i| (halo[i].0..=halo[i].1).contains(&(hit.block_pos[i] - state.cell[i])))
                {
                    return false;
                }
                if crossing_order(fraction, cutoff).is_gt() {
                    return true;
                }
                offer(&mut best, hit);
                false
            };
            pending = pending.filter(&mut waiting);
            additional.retain(waiting);
            inspected.visit(
                self,
                &mut reads,
                state.cell,
                crossing,
                |block, section, _| {
                    let layers =
                        BlockLayers::new(section.blocks, block, self.registry.air_runtime_id);
                    if let Some((fraction, hit)) =
                        self.camera_aim_cell(block, layers, origin, direction, true, liquids)?
                    {
                        if crossing_order(fraction, cutoff).is_gt() {
                            if pending.is_none() {
                                pending = Some((fraction, hit));
                            } else {
                                additional.push((fraction, hit));
                            }
                        } else {
                            offer(&mut best, hit);
                        }
                    }
                    Ok(())
                },
            )?;
            Ok(best)
        };
        if let Some(hit) = inspect(&state)? {
            return Ok(Some(hit));
        }
        let end_cell = [
            end.x.floor() as i32,
            end.y.floor() as i32,
            end.z.floor() as i32,
        ];
        for _ in 0..max_steps {
            if state.cell == end_cell {
                break;
            }
            let axis = if state.next[0] < state.next[1] && state.next[0] < state.next[2] {
                0
            } else if state.next[1] < state.next[2] {
                1
            } else {
                2
            };
            if state.next[axis] > 1.0 {
                break;
            }
            state.advance_axis(axis)?;
            if let Some(hit) = inspect(&state)? {
                return Ok(Some(hit));
            }
        }
        Ok(None)
    }

    /// Liquid targeting is disabled when the cached eye occupies a primary liquid block.
    pub fn camera_eye_in_liquid(&self, eye: Vec3) -> Result<bool, WorldQueryError> {
        let eye = eye.rounded();
        validate_ray(eye, Vec3::ONE, 1.0)?;
        let block = [
            eye.x.floor() as i32,
            eye.y.floor() as i32,
            eye.z.floor() as i32,
        ];
        let id = self
            .camera_aim_layers(block, &mut SectionCache::default())?
            .get(0)
            .expect("a loaded cell has a primary layer");
        let physics = self
            .registry
            .physics(id)
            .ok_or(WorldQueryError::UnknownRuntimeId {
                runtime_id: id,
                block,
            })?;
        Ok(is_liquid(physics.flags))
    }

    /// Cube sampling and liquid probes read only the current cell, with strict availability.
    fn camera_aim_layers(
        &self,
        block: [i32; 3],
        section: &mut SectionCache<'world>,
    ) -> Result<BlockLayers<'world>, WorldQueryError> {
        let key = SubChunkKey::new(self.dimension, block[0] >> 4, block[1] >> 4, block[2] >> 4);
        let loaded = section
            .get(self, key)
            .ok_or(WorldQueryError::UnloadedChunk(key.chunk()))?;
        Ok(BlockLayers::new(
            loaded,
            block,
            self.registry.air_runtime_id,
        ))
    }

    /// Extra liquid layers win after the origin cell; the initial cell only tests primary outline.
    fn camera_aim_cell(
        &self,
        block: [i32; 3],
        layers: BlockLayers<'_>,
        origin: Vec3,
        direction: Vec3,
        outlines: bool,
        liquids: bool,
    ) -> Result<Option<(f32, CameraBlockHit)>, WorldQueryError> {
        let origin_cell = [
            origin.x.floor() as i32,
            origin.y.floor() as i32,
            origin.z.floor() as i32,
        ];
        let initial = block == origin_cell;
        let extra = if liquids && !initial {
            layers
                .get(1)
                .filter(|&id| id != self.registry.air_runtime_id)
        } else {
            None
        };
        let id = extra
            .or_else(|| layers.get(0))
            .expect("a loaded cell has a primary layer");
        if id == self.registry.air_runtime_id {
            return Ok(None);
        }
        let physics = self
            .registry
            .physics(id)
            .ok_or(WorldQueryError::UnknownRuntimeId {
                runtime_id: id,
                block,
            })?;
        let context = assets::block_shapes::PickContext {
            liquids,
            ..self.pick_context
        };
        let admitted = match physics.pick_rule {
            assets::block_shapes::PickRule::Liquid
            | assets::block_shapes::PickRule::LiquidSource => liquids,
            rule => rule.allows(context, physics.flow.and_then(|flow| flow.liquid_depth)),
        };
        if !admitted {
            return Ok(None);
        }
        let liquid = is_liquid(physics.flags);
        if liquid && !liquids {
            return Ok(None);
        }
        let offset = Vec3::new(
            f64::from(block[0]),
            f64::from(block[1]),
            f64::from(block[2]),
        );
        let cube = Aabb::new(offset, offset + Vec3::ONE);
        let outline = if liquid {
            cube
        } else {
            let Some(outline) = self.block_outline_from_physics(block, physics)? else {
                return Ok(None);
            };
            outline
        };
        if (initial || outlines)
            && (0..3)
                .all(|axis| origin[axis] >= outline.min[axis] && origin[axis] <= outline.max[axis])
        {
            return Ok(None);
        }
        let Some((fraction, distance, face, point)) = ray_box(
            FloatRay::new(origin, direction, 1.0),
            direction,
            if initial || outlines { outline } else { cube },
        ) else {
            return Ok(None);
        };
        Ok(Some((
            fraction,
            CameraBlockHit {
                block_pos: block,
                face,
                hit_local: point - offset,
                runtime_id: id,
                distance,
                selection_bounds: outline,
                targetable: initial
                    || extra.is_some()
                    || !liquid
                    || physics
                        .flow
                        .is_some_and(|flow| flow.liquid_depth == Some(0)),
            },
        )))
    }
}

/// Resolves eligible outlines in the same distance and owner order on every step.
fn offer(best: &mut Option<CameraBlockHit>, hit: CameraBlockHit) {
    if best.as_ref().is_none_or(|old| {
        crossing_order(hit.distance, old.distance)
            .then_with(|| hit.block_pos.cmp(&old.block_pos))
            .then_with(|| hit.runtime_id.cmp(&old.runtime_id))
            .then_with(|| hit.face.cmp(&old.face))
            .is_lt()
    }) {
        *best = Some(hit);
    }
}

/// Both liquid materials use a full-block outline independently of flow height.
fn is_liquid(flags: BlockPhysicsFlags) -> bool {
    flags.contains(BlockPhysicsFlags::WATER) || flags.contains(BlockPhysicsFlags::LAVA)
}

#[cfg(test)]
impl PaletteWorld<'_> {
    /// Reclips every owner of every step with that step's cutoff, without sharing cells or hits.
    pub(in crate::world) fn direct_outline(
        &self,
        origin: Vec3,
        end: Vec3,
        steps: u32,
    ) -> Result<Option<CameraBlockHit>, WorldQueryError> {
        let direction = end - origin;
        let mut state = TraversalState::new(origin, direction, 1.0)?;
        let [x, y, z] = self.registry.selection_ray_halo();
        for step in 0..=steps {
            let mut best = None;
            let next = state.next_crossing();
            for x in x.0..=x.1 {
                for y in y.0..=y.1 {
                    for z in z.0..=z.1 {
                        let block = super::super::checked_offset(state.cell, [x, y, z])?;
                        let mut section = SectionCache::default();
                        let layers = self.camera_aim_layers(block, &mut section)?;
                        if let Some((fraction, hit)) =
                            self.camera_aim_cell(block, layers, origin, direction, true, false)?
                            && !crossing_order(fraction, next.min(1.0)).is_gt()
                        {
                            offer(&mut best, hit);
                        }
                    }
                }
            }
            if best.is_some()
                || step == steps
                || next > 1.0
                || (0..3).all(|i| state.cell[i] == end[i].floor() as i32)
            {
                return Ok(best);
            }
            let axis = (0..3).rev().find(|&i| state.next[i] == next).unwrap();
            state.advance_axis(axis)?;
        }
        unreachable!()
    }
}
