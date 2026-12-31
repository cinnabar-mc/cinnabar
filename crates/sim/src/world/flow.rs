//! Vanilla liquid-cell flow direction.

use std::collections::BTreeSet;

use super::{
    BlockPhysicsFlags, ChunkKey, CollisionQuery, CollisionRegistry, PaletteWorld, Vec3,
    WorldQueryError, section::SectionCache,
};

pub(super) const NORMALIZATION_THRESHOLD: f32 = 0.0001;
const FALLING_DOWNWARD_COMPONENT: f32 = -6.0;
// Planar faces in vanilla order north, east, south, west; face masks are 1 << facing.
const DIRECTIONS: [(usize, i32, u8); 4] = [(2, -1, 2), (0, 1, 5), (2, 1, 3), (0, -1, 4)];

/// Vanilla material and liquid detection facts, independent of meshes.
///
/// `blocked_faces` is the block's liquid-detection mask of faces that stop flow.
/// `allowed_faces` records the faces the block lets liquid flow through.
/// Missing registrations preserve an unknown result rather than infer these
/// facts from collision boxes or render face coverage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlowBlockFacts {
    pub blocks_motion: bool,
    pub is_solid: bool,
    pub blocked_faces: u8,
    pub allowed_faces: u8,
    /// A stair also closes the side its front neighbor turns into an inner corner.
    pub stairs: bool,
    pub liquid_depth: Option<u8>,
}

impl CollisionRegistry {
    /// Retains independently established native flow facts for a runtime ID.
    pub fn set_flow_facts(&mut self, runtime_id: u32, facts: FlowBlockFacts) -> bool {
        let Some(block) = std::sync::Arc::make_mut(&mut self.blocks).get_mut(runtime_id) else {
            return false;
        };
        block.lava_blocked_faces = None;
        block.flow = Some(facts);
        true
    }

    /// Custom liquid detection distinguishes water from lava on the same block.
    pub fn set_custom_flow(
        &mut self,
        runtime_id: u32,
        mut facts: FlowBlockFacts,
        [water, lava]: [u8; 2],
    ) {
        if let Some(block) = std::sync::Arc::make_mut(&mut self.blocks).get_mut(runtime_id) {
            facts.blocked_faces = water;
            block.flow = Some(facts);
            block.lava_blocked_faces = Some(lava);
        }
    }

    /// Whether a block's material is solid; `None` for a block without flow facts.
    pub fn material_is_solid(&self, runtime_id: u32) -> Option<bool> {
        Some(self.blocks.get(runtime_id)?.flow?.is_solid)
    }

    /// The `liquid_depth` of a liquid block, zero for a source.
    pub fn liquid_depth(&self, runtime_id: u32) -> Option<u8> {
        self.blocks.get(runtime_id)?.flow?.liquid_depth
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LiquidMaterial {
    Water,
    Lava,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LiquidCell {
    pub(super) material: LiquidMaterial,
    pub(super) depth: u8,
    pub(super) depth_known: bool,
}

impl LiquidCell {
    fn effective_depth(self) -> i32 {
        if self.depth < 8 {
            i32::from(self.depth)
        } else {
            0
        }
    }
}

struct Samples<'a, 'world> {
    world: &'a PaletteWorld<'world>,
    chunks: BTreeSet<ChunkKey>,
    section: &'a mut SectionCache<'world>,
}

impl Samples<'_, '_> {
    fn record(&mut self, [x, _, z]: [i32; 3]) {
        self.chunks
            .insert(ChunkKey::new(self.world.dimension, x >> 4, z >> 4));
    }

    fn liquid(&mut self, block: [i32; 3]) -> Result<Option<LiquidCell>, WorldQueryError> {
        self.record(block);
        let runtime_id = self.world.layers_at(block, self.section)?.liquid();
        let physics = self
            .world
            .registry
            .physics(runtime_id)
            .ok_or(WorldQueryError::UnknownRuntimeId { runtime_id, block })?;
        let material = if physics.flags.contains(BlockPhysicsFlags::WATER) {
            LiquidMaterial::Water
        } else if physics.flags.contains(BlockPhysicsFlags::LAVA) {
            LiquidMaterial::Lava
        } else {
            return Ok(None);
        };
        let depth = match physics.flow {
            // A bubble column is not water by itself.
            Some(FlowBlockFacts {
                liquid_depth: None, ..
            }) => return Ok(None),
            // Missing facts keep the material but provide no current authority.
            facts => facts.and_then(|facts| facts.liquid_depth),
        };
        Ok(Some(LiquidCell {
            material,
            depth: depth.unwrap_or_default(),
            depth_known: depth.is_some(),
        }))
    }

    fn primary(
        &mut self,
        block: [i32; 3],
        material: LiquidMaterial,
    ) -> Result<Option<FlowBlockFacts>, WorldQueryError> {
        self.record(block);
        let runtime_id = self.world.primary_runtime_id(block)?;
        let physics = self
            .world
            .registry
            .physics(runtime_id)
            .ok_or(WorldQueryError::UnknownRuntimeId { runtime_id, block })?;
        Ok(physics
            .flow
            .map(|mut facts| {
                if material == LiquidMaterial::Lava
                    && let Some(mask) = physics.lava_blocked_faces
                {
                    facts.blocked_faces = mask;
                }
                facts
            })
            .or_else(|| {
                (runtime_id == self.world.registry.air_runtime_id).then_some(FlowBlockFacts {
                    blocks_motion: false,
                    is_solid: false,
                    blocked_faces: 0,
                    allowed_faces: 0x3f,
                    stairs: false,
                    liquid_depth: None,
                })
            }))
    }

    /// Tests whether liquid crosses a horizontal face of the block at `block`.
    fn admits(
        &mut self,
        block: [i32; 3],
        facts: FlowBlockFacts,
        material: LiquidMaterial,
        facing: u8,
    ) -> Result<bool, WorldQueryError> {
        if !facts.admits(facing) {
            return Ok(false);
        }
        let Some((axis, step, back)) = facts.stair_back() else {
            return Ok(true);
        };
        if facing == back ^ 1 {
            return Ok(true);
        }
        let front = self.primary(neighbor(block, axis, -step)?, material)?;
        Ok(front
            .and_then(FlowBlockFacts::stair_back)
            .is_none_or(|(_, _, corner)| corner != facing))
    }

    fn finish<T>(self, value: T) -> Result<CollisionQuery<T>, WorldQueryError> {
        Ok(CollisionQuery {
            value,
            identity: self.world.identity_for_chunks(self.chunks)?,
        })
    }
}

fn neighbor(mut block: [i32; 3], axis: usize, step: i32) -> Result<[i32; 3], WorldQueryError> {
    block[axis] = block[axis]
        .checked_add(step)
        .ok_or(WorldQueryError::CoordinateOutOfRange)?;
    Ok(block)
}

impl FlowBlockFacts {
    fn admits(self, facing: u8) -> bool {
        let mask = 1 << facing;
        self.blocked_faces & mask == 0 && self.allowed_faces & mask != 0
    }

    /// Returns the direction of a stair's back, which its shape closes.
    fn stair_back(self) -> Option<(usize, i32, u8)> {
        self.stairs
            .then(|| {
                DIRECTIONS
                    .into_iter()
                    .find(|(_, _, facing)| self.allowed_faces & (1 << facing) == 0)
            })
            .flatten()
    }
}

fn normalize([x, y, z]: [f32; 3]) -> [f32; 3] {
    // Vanilla sums (X² + Y²) + Z² in this order.
    let length = (x * x + y * y + z * z).sqrt();
    if length >= NORMALIZATION_THRESHOLD {
        [x / length, y / length, z / length]
    } else {
        [0.0; 3]
    }
}

pub(super) fn liquid_at<'world>(
    world: &PaletteWorld<'world>,
    block: [i32; 3],
    section: &mut SectionCache<'world>,
) -> Result<CollisionQuery<Option<LiquidCell>>, WorldQueryError> {
    let mut samples = Samples {
        world,
        chunks: BTreeSet::new(),
        section,
    };
    let value = samples.liquid(block)?;
    samples.finish(value)
}

pub(super) fn flow_at<'world>(
    world: &PaletteWorld<'world>,
    block: [i32; 3],
    material: LiquidMaterial,
    section: &mut SectionCache<'world>,
) -> Result<Option<CollisionQuery<Vec3>>, WorldQueryError> {
    let mut samples = Samples {
        world,
        chunks: BTreeSet::new(),
        section,
    };
    let cell = samples
        .liquid(block)?
        .filter(|cell| cell.material == material);
    if cell.is_some_and(|cell| !cell.depth_known) {
        return Ok(None);
    }
    let depth = cell.map_or(-1, LiquidCell::effective_depth);
    let mut flow = [0.0_f32; 3];
    for (axis, step, facing) in DIRECTIONS {
        let next = neighbor(block, axis, step)?;
        let other = samples
            .liquid(next)?
            .filter(|cell| cell.material == material);
        if let Some(other) = other {
            if !other.depth_known {
                return Ok(None);
            }
            let Some(other_facts) = samples.primary(next, material)? else {
                return Ok(None);
            };
            let Some(current_facts) = samples.primary(block, material)? else {
                return Ok(None);
            };
            if samples.admits(next, other_facts, material, facing ^ 1)?
                && samples.admits(block, current_facts, material, facing)?
            {
                flow[axis] += ((other.effective_depth() - depth) * step) as f32;
                continue;
            }
        }
        let obstruction = samples.primary(next, material)?;
        if obstruction.is_some_and(|facts| facts.blocks_motion) {
            continue;
        }
        let below = samples
            .liquid(neighbor(next, 1, -1)?)?
            .filter(|cell| cell.material == material);
        if let Some(below) = below {
            if obstruction.is_none() || !below.depth_known {
                return Ok(None);
            }
            flow[axis] += ((below.effective_depth() - depth + 8) * step) as f32;
        }
    }
    if cell.is_some_and(|cell| cell.depth >= 8) {
        let mut unknown = false;
        let mut solid = false;
        for (axis, step, _) in DIRECTIONS {
            let next = neighbor(block, axis, step)?;
            for probe in [next, neighbor(next, 1, 1)?] {
                match samples.primary(probe, material)? {
                    Some(facts) if facts.is_solid => {
                        solid = true;
                        break;
                    }
                    Some(_) => {}
                    None => unknown = true,
                }
            }
            if solid {
                break;
            }
        }
        if solid {
            flow = normalize(flow);
            flow[1] += FALLING_DOWNWARD_COMPONENT;
        } else if unknown {
            return Ok(None);
        }
    }
    let [x, y, z] = normalize(flow);
    Ok(Some(samples.finish(Vec3::new(
        f64::from(x),
        f64::from(y),
        f64::from(z),
    ))?))
}
