use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::world::DEFAULT_SURFACE_FRICTION;
use crate::{
    Aabb, BlockPhysicsFlags, CollisionWorld, SurfaceResponse, Vec3, WorldCollisionIdentity,
    WorldQueryError,
};

use super::MovementEnvironment;
use crate::fluid::liquid_contact;

pub const MAX_BLOCK_SAMPLES_PER_TICK: usize = 64;

pub(super) struct SampledEnvironment {
    pub movement: MovementEnvironment,
    /// New water contact seen by the resolved move's fall check.
    pub entered_water: bool,
    /// The climbable feet block lets a sneaking player slide.
    pub no_climb_hold: bool,
    pub friction: f64,
    pub identity: WorldCollisionIdentity,
    pub block_samples: usize,
    /// This tick's descent through a climbable block, which removes scaffolding support.
    pub descend_through: bool,
    /// Primary physics and liquid materials already read this tick, sorted by cell.
    cells: Vec<([i32; 3], CachedPhysics)>,
    /// Move multiplier of the berry-bush and powder-snow cells the body is inside.
    pub stuck: StuckContact,
    /// Response of the block under the friction probe, which selects soul sand acceleration.
    pub friction_surface: SurfaceResponse,
    /// Honey at the feet cell, or below integer-aligned feet, scales the jump.
    pub honey_jump: bool,
}

impl SampledEnvironment {
    /// An empty sample whose reads start from `identity`, for ticks that skip
    /// the movement sampler.
    pub(super) fn unsampled(identity: WorldCollisionIdentity) -> Self {
        Self {
            movement: MovementEnvironment::default(),
            entered_water: false,
            no_climb_hold: false,
            friction: DEFAULT_SURFACE_FRICTION,
            identity,
            block_samples: 0,
            descend_through: false,
            cells: Vec::new(),
            stuck: StuckContact::default(),
            friction_surface: SurfaceResponse::None,
            honey_jump: false,
        }
    }

    /// Hands the initial reads to the move, which accumulates any later cache misses.
    pub(super) fn take_identity(&mut self) -> WorldCollisionIdentity {
        WorldCollisionIdentity {
            registry: self.identity.registry,
            chunks: std::mem::take(&mut self.identity.chunks),
        }
    }

    /// A rounded probe can reach beyond the sampled body. Any missing cell requires a full read.
    pub(super) fn current_known_dry(&self, body: Aabb) -> bool {
        if self.movement.in_water || self.movement.in_lava {
            return false;
        }
        for material in [BlockPhysicsFlags::LAVA, BlockPhysicsFlags::WATER] {
            let Ok((min, max)) = body.current_cells(material == BlockPhysicsFlags::WATER) else {
                return false;
            };
            for x in min[0]..=max[0] {
                for y in min[1]..=max[1] {
                    for z in min[2]..=max[2] {
                        let Ok(index) = self.cells.binary_search_by_key(&[x, y, z], |cell| cell.0)
                        else {
                            return false;
                        };
                        if self.cells[index].1.liquids.contains(material) {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    /// Reads primary physics without spending the shared budget twice on a cached cell.
    pub(super) fn primary(
        &mut self,
        world: &(impl CollisionWorld + ?Sized),
        block: [i32; 3],
    ) -> Result<(crate::BlockPhysicsFacts, Option<WorldCollisionIdentity>), WorldQueryError> {
        self.read_cell(world, block)
            .map(|(facts, identity)| (facts.primary, identity))
    }

    /// Reads liquid materials from every layer, retaining the fresh read's identity.
    pub(super) fn liquids(
        &mut self,
        world: &(impl CollisionWorld + ?Sized),
        block: [i32; 3],
    ) -> Result<(BlockPhysicsFlags, Option<WorldCollisionIdentity>), WorldQueryError> {
        self.read_cell(world, block)
            .map(|(facts, identity)| (facts.liquids, identity))
    }

    /// Reads the slowing blocks of one cell, which an earlier read may have cached.
    pub(super) fn stuck_contact(
        &mut self,
        world: &(impl CollisionWorld + ?Sized),
        block: [i32; 3],
    ) -> Result<StuckContact, WorldQueryError> {
        self.read_cell(world, block).map(|(facts, _)| facts.stuck)
    }

    /// Reuses a cell or records one complete material read within the tick's budget.
    fn read_cell(
        &mut self,
        world: &(impl CollisionWorld + ?Sized),
        block: [i32; 3],
    ) -> Result<(CachedPhysics, Option<WorldCollisionIdentity>), WorldQueryError> {
        match self.cells.binary_search_by(|(cell, _)| cell.cmp(&block)) {
            Ok(index) => Ok((self.cells[index].1, None)),
            Err(index) => {
                let (layers, identity) = sample_block(world, block, &mut self.block_samples)?;
                let facts = CachedPhysics::from_layers(layers.as_ref());
                self.cells.insert(index, (block, facts));
                Ok((facts, Some(identity)))
            }
        }
    }
}

#[derive(Clone, Copy)]
struct CachedPhysics {
    primary: crate::BlockPhysicsFacts,
    liquids: BlockPhysicsFlags,
    stuck: StuckContact,
}

impl CachedPhysics {
    /// Keeps primary behavior separate from liquid materials in secondary layers.
    fn from_layers(layers: &[crate::BlockPhysicsFacts]) -> Self {
        Self {
            primary: layers[0],
            liquids: BlockPhysicsFlags::from_bits(layers.iter().fold(0, |bits, facts| {
                (bits | facts.flags.bits()) & BlockPhysicsFlags::KNOWN_BITS
            }))
            .expect("known physics flag mask stays valid"),
            stuck: StuckContact::of(layers),
        }
    }
}

/// Reads all layers of one cell without exceeding the tick's shared physics budget.
fn sample_block(
    world: &(impl CollisionWorld + ?Sized),
    block: [i32; 3],
    block_samples: &mut usize,
) -> Result<(crate::PhysicsLayers, WorldCollisionIdentity), WorldQueryError> {
    if *block_samples == MAX_BLOCK_SAMPLES_PER_TICK {
        return Err(WorldQueryError::QueryExtentExceeded);
    }
    let mut identity = None;
    let layers = world.sample_layers(block, &mut identity)?;
    *block_samples += 1;
    Ok((
        layers,
        identity.expect("a successful sample records its authority"),
    ))
}

/// Reads one primary block without exceeding the tick's shared physics budget.
pub(super) fn sample_primary(
    world: &(impl CollisionWorld + ?Sized),
    block: [i32; 3],
    block_samples: &mut usize,
) -> Result<crate::CollisionQuery<crate::BlockPhysicsFacts>, WorldQueryError> {
    let (layers, identity) = sample_block(world, block, block_samples)?;
    Ok(crate::CollisionQuery {
        value: layers.as_ref()[0],
        identity,
    })
}

/// Samples the current body and preceding liquid-sensing pose, without sweeping motion.
/// `origin_height` is how far above the feet the mover keeps its own position.
pub(super) fn sample(
    world: &(impl CollisionWorld + ?Sized),
    position: Vec3,
    origin_height: f64,
    width: f64,
    height: f64,
    liquid_contact_height: Option<f64>,
) -> Result<SampledEnvironment, WorldQueryError> {
    let player = Aabb::standing_at(position, width, height);
    let liquid_player = Aabb::standing_at(position, width, liquid_contact_height.unwrap_or(height));
    let contact = Aabb::new(
        player.min.component_min(liquid_player.min),
        player.max.component_max(liquid_player.max),
    );
    crate::world::validate_collision_query(contact)?;
    let origin = Vec3::new(
        f64::from(position.x as f32),
        f64::from(position.y as f32 + origin_height as f32),
        f64::from(position.z as f32),
    );
    world.ensure_movement_origin(origin)?;
    let min = block_at(contact.min)?;
    let max = inclusive_max_block_at(contact.max)?;
    let support = block_below(position)?;
    let feet = block_at(position)?;
    let inside = inside_cells(player)?;
    let feet_aligned = position.y as f32 == (position.y as f32).floor();
    let friction_block = block_at(Vec3::new(
        f64::from(position.x as f32),
        f64::from(position.y as f32 - 0.1_f32),
        f64::from(position.z as f32),
    ))?;
    let mut blocks = BTreeSet::from([support, friction_block, feet]);
    for x in min[0]..=max[0] {
        for y in min[1]..=max[1] {
            for z in min[2]..=max[2] {
                if blocks.insert([x, y, z]) && blocks.len() > MAX_BLOCK_SAMPLES_PER_TICK {
                    return Err(WorldQueryError::QueryExtentExceeded);
                }
            }
        }
    }

    let block_samples = blocks.len();
    let mut cells = Vec::with_capacity(block_samples);
    let mut identity: Option<WorldCollisionIdentity> = None;
    let mut movement = MovementEnvironment::default();
    let mut friction = DEFAULT_SURFACE_FRICTION;
    let mut no_climb_hold = false;
    let mut stuck = StuckContact::default();
    let mut friction_surface = SurfaceResponse::None;
    let (mut feet_honey, mut feet_carpet, mut support_honey) = (false, false, false);
    for block in blocks {
        let sample = world.sample_layers(block, &mut identity)?;
        let layers = sample.as_ref();
        let cached = CachedPhysics::from_layers(layers);
        cells.push((block, cached));
        let reads = identity
            .as_mut()
            .expect("successful sample records its authority");
        if block == friction_block && !probes_air(world, block, reads)? {
            friction = cached.primary.friction;
            friction_surface = cached.primary.surface_response;
        }
        // Climbing reads only the block at the feet cell, never body contact.
        if block == feet {
            let flags = cached.primary.flags;
            movement.on_climbable = flags.contains(BlockPhysicsFlags::CLIMBABLE);
            no_climb_hold = flags.contains(BlockPhysicsFlags::NO_CLIMB_HOLD);
        }
        let honey = cached.primary.surface_response == SurfaceResponse::Honey;
        feet_honey |= block == feet && honey;
        feet_carpet |= block == feet && cached.primary.surface_response == SurfaceResponse::Carpet;
        support_honey |= block == support && honey;
        if block == support {
            let response = active_surface_response(&cached.primary, player, block);
            if response != SurfaceResponse::None {
                movement.surface_response = response;
            }
        }
        if contains(inside, block) {
            stuck.merge(cached.stuck);
        }
        for facts in layers {
            let body_contact = fluid_intersects(player, block, 1.0);
            let active_response = if contains(inside, block)
                && matches!(
                    facts.surface_response,
                    SurfaceResponse::Honey
                        | SurfaceResponse::BubbleUp
                        | SurfaceResponse::BubbleDown
                ) {
                active_surface_response(facts, player, block)
            } else {
                SurfaceResponse::None
            };
            if movement.surface_response == SurfaceResponse::None
                && active_response != SurfaceResponse::None
            {
                movement.surface_response = active_response;
            }
            // Stuck-block slowdown belongs to the displacement phase, not acceleration.
            let stuck_block = facts.flags.contains(BlockPhysicsFlags::COBWEB)
                || facts.flags.contains(BlockPhysicsFlags::POWDER_SNOW)
                || is_slowdown_plant(facts);
            if !stuck_block && (body_contact || (block == support && facts.flags.bits() == 0)) {
                movement.horizontal_speed_factor = movement
                    .horizontal_speed_factor
                    .min(facts.horizontal_speed_factor);
                movement.vertical_speed_factor = movement
                    .vertical_speed_factor
                    .min(facts.vertical_speed_factor);
            }
            movement.in_water |= facts.flags.contains(BlockPhysicsFlags::WATER)
                && liquid_contact(liquid_player, block, true);
            movement.in_lava |= facts.flags.contains(BlockPhysicsFlags::LAVA)
                && liquid_contact(liquid_player, block, false);
            // Inside-block effects use the inset body, independently of solid boxes.
            movement.in_cobweb |=
                facts.flags.contains(BlockPhysicsFlags::COBWEB) && contains(inside, block);
            movement.in_powder_snow |=
                contains(inside, block) && facts.flags.contains(BlockPhysicsFlags::POWDER_SNOW);
        }
    }
    let identity = identity.expect("the support block guarantees one bounded sample");
    Ok(SampledEnvironment {
        movement,
        entered_water: false,
        no_climb_hold,
        friction,
        identity,
        block_samples,
        descend_through: false,
        cells,
        stuck,
        friction_surface,
        // Integer-aligned feet and carpets also read the block below the feet cell.
        honey_jump: feet_honey || ((feet_aligned || feet_carpet) && support_honey),
    })
}

/// Vanilla keeps the default friction over air, such as with the feet probe past a block edge.
pub(super) fn probes_air(
    world: &(impl CollisionWorld + ?Sized),
    block: [i32; 3],
    identity: &mut WorldCollisionIdentity,
) -> Result<bool, WorldQueryError> {
    let Some(air) = world.primary_is_air(block)? else {
        return Ok(false);
    };
    identity.merge_in_place(&air.identity)?;
    Ok(air.value)
}

/// Whether blocks other than air stand half a body height above and below the network position
/// of a player with feet at `feet`.
pub(super) fn blocks_above_and_below(
    world: &impl CollisionWorld,
    feet: Vec3,
    height: f64,
    identity: &mut WorldCollisionIdentity,
) -> Result<bool, WorldQueryError> {
    let centre = f64::from(feet.y as f32 + super::PLAYER_NETWORK_OFFSET);
    let half = f64::from(height as f32) * 0.5;
    for y in [centre + half, centre - half] {
        let block = block_at(Vec3::new(feet.x, f64::from(y as f32), feet.z))?;
        if probes_air(world, block, identity)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Checks a bounded volume against the same block-physics authority used for
/// movement, returning every queried identity so an exit probe cannot treat an
/// unloaded or mismatched liquid region as clear.
pub(super) fn contains_liquid(
    world: &impl CollisionWorld,
    query: Aabb,
    samples: &mut usize,
) -> Result<(bool, WorldCollisionIdentity), WorldQueryError> {
    crate::world::validate_collision_query(query)?;
    let min = block_at(query.min)?;
    let max = inclusive_max_block_at(query.max)?;
    let mut identity: Option<WorldCollisionIdentity> = None;
    let mut contains = false;
    for x in min[0]..=max[0] {
        for y in min[1]..=max[1] {
            for z in min[2]..=max[2] {
                if *samples == MAX_BLOCK_SAMPLES_PER_TICK {
                    return Err(WorldQueryError::QueryExtentExceeded);
                }
                *samples += 1;
                let block = [x, y, z];
                let sample = world.sample_layers(block, &mut identity)?;
                contains |= sample
                    .as_ref()
                    .iter()
                    .take(2)
                    .any(crate::BlockPhysicsFacts::is_liquid);
            }
        }
    }
    Ok((
        contains,
        identity.expect("a finite non-empty probe samples at least one block"),
    ))
}

/// A collision-free block with reduced speed factors (berry bush class).
fn is_slowdown_plant(facts: &crate::BlockPhysicsFacts) -> bool {
    let special = BlockPhysicsFlags::WATER.bits()
        | BlockPhysicsFlags::LAVA.bits()
        | BlockPhysicsFlags::COBWEB.bits()
        | BlockPhysicsFlags::POWDER_SNOW.bits()
        | BlockPhysicsFlags::SCAFFOLDING.bits();
    facts.flags.contains(BlockPhysicsFlags::PASSABLE)
        && facts.flags.bits() & special == 0
        && (facts.horizontal_speed_factor < 1.0 || facts.vertical_speed_factor < 1.0)
}

/// Slowing blocks a body is inside. The move that follows consumes the contact, so the slowdown
/// outlasts a block removed or replaced between two ticks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StuckContact {
    pub cobweb: bool,
    /// Merged multiplier of powder snow.
    pub snow: Option<[f32; 3]>,
    /// Merged multiplier of berry bushes, which replays repeat as the tick first met them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bush: Option<[f32; 3]>,
}

impl StuckContact {
    pub(super) fn of(layers: &[crate::BlockPhysicsFacts]) -> Self {
        let mut contact = Self::default();
        for facts in layers {
            if facts.flags.contains(BlockPhysicsFlags::COBWEB) {
                contact.cobweb = true;
                continue;
            }
            let slowed = if facts.flags.contains(BlockPhysicsFlags::POWDER_SNOW) {
                &mut contact.snow
            } else if is_slowdown_plant(facts) {
                &mut contact.bush
            } else {
                continue;
            };
            let horizontal = facts.horizontal_speed_factor as f32;
            *slowed = Some(merge_stuck(
                *slowed,
                [horizontal, facts.vertical_speed_factor as f32, horizontal],
            ));
        }
        contact
    }

    /// Merged multiplier of every slowing block other than cobwebs.
    pub fn other(self) -> Option<[f32; 3]> {
        match (self.snow, self.bush) {
            (Some(snow), Some(bush)) => Some(merge_stuck(Some(snow), bush)),
            (snow, bush) => snow.or(bush),
        }
    }

    pub fn merge(&mut self, next: Self) {
        self.cobweb |= next.cobweb;
        for (slowed, next) in [(&mut self.snow, next.snow), (&mut self.bush, next.bush)] {
            if let Some(next) = next {
                *slowed = Some(merge_stuck(*slowed, next));
            }
        }
    }
}

/// The first stuck block sets the multiplier; later ones keep the per-axis minimum.
pub(super) fn merge_stuck(current: Option<[f32; 3]>, next: [f32; 3]) -> [f32; 3] {
    match current {
        Some(current) if current.iter().any(|axis| axis.abs() >= f32::EPSILON) => {
            [0, 1, 2].map(|axis| current[axis].min(next[axis]))
        }
        _ => next,
    }
}

/// Cells the body occupies for block-inside effects: the box shrunk by 0.001 on every side.
pub(super) fn inside_cells(player: Aabb) -> Result<([i32; 3], [i32; 3]), WorldQueryError> {
    const SHRINK: f32 = 0.001;
    let low = block_at(Vec3::new(
        f64::from(player.min.x as f32 + SHRINK),
        f64::from(player.min.y as f32 + SHRINK),
        f64::from(player.min.z as f32 + SHRINK),
    ))?;
    let high = block_at(Vec3::new(
        f64::from(player.max.x as f32 - SHRINK),
        f64::from(player.max.y as f32 - SHRINK),
        f64::from(player.max.z as f32 - SHRINK),
    ))?;
    Ok((low, high))
}

pub(super) fn contains((low, high): ([i32; 3], [i32; 3]), block: [i32; 3]) -> bool {
    (0..3).all(|axis| low[axis] <= block[axis] && block[axis] <= high[axis])
}

fn active_surface_response(
    facts: &crate::BlockPhysicsFacts,
    player: Aabb,
    block: [i32; 3],
) -> SurfaceResponse {
    match facts.surface_response {
        SurfaceResponse::BubbleUp | SurfaceResponse::BubbleDown
            if !(facts.flags.contains(BlockPhysicsFlags::WATER)
                && fluid_intersects(player, block, facts.fluid_height_blocks)) =>
        {
            SurfaceResponse::None
        }
        // Carpets only redirect the jump probe, and lily pads only slow boats.
        SurfaceResponse::Carpet | SurfaceResponse::LilyPad => SurfaceResponse::None,
        response => response,
    }
}

/// Tests contact with a block-height volume after rounding its top and actor faces.
fn fluid_intersects(player: Aabb, block: [i32; 3], height: f64) -> bool {
    let low = [
        player.min.x as f32,
        player.min.y as f32,
        player.min.z as f32,
    ];
    let high = [
        player.max.x as f32,
        player.max.y as f32,
        player.max.z as f32,
    ];
    let block = block.map(|coordinate| coordinate as f32);
    height > 0.0
        && low[0] < block[0] + 1.0
        && high[0] > block[0]
        && low[1] < block[1] + height as f32
        && high[1] > block[1]
        && low[2] < block[2] + 1.0
        && high[2] > block[2]
}

#[cfg(test)]
mod precision_tests {
    use super::*;

    #[test]
    fn support_cell_subtraction_rounds_before_flooring() {
        assert_eq!(
            block_below(Vec3::new(0.0, 16_777_216.0, 0.0)).unwrap(),
            [0, 16_777_216, 0]
        );
    }

    #[test]
    fn touching_the_rounded_liquid_surface_does_not_count_as_submerged() {
        let bounds = Aabb::new(
            Vec3::new(0.25, f64::from(64.1_f32), 0.25),
            Vec3::new(0.75, 65.0, 0.75),
        );
        let height = f64::from(0.1_f32);
        assert!(bounds.min.y < 64.0 + height);
        assert!(!fluid_intersects(bounds, [0, 64, 0], height));
        let below = Aabb::new(
            Vec3::new(0.25, f64::from(64.1_f32.next_down()), 0.25),
            bounds.max,
        );
        assert!(fluid_intersects(below, [0, 64, 0], height));
    }
}

/// Samples support after subtracting the half-block offset in simulation precision.
pub(super) fn block_below(position: Vec3) -> Result<[i32; 3], WorldQueryError> {
    block_at(position - Vec3::new(0.0, 0.5, 0.0))
}

pub(super) fn block_at(position: Vec3) -> Result<[i32; 3], WorldQueryError> {
    let values = [position.x.floor(), position.y.floor(), position.z.floor()];
    if values.into_iter().any(|value| {
        !value.is_finite() || value < f64::from(i32::MIN) || value > f64::from(i32::MAX)
    }) {
        return Err(WorldQueryError::CoordinateOutOfRange);
    }
    Ok(values.map(|value| value as i32))
}

/// Converts an exclusive AABB maximum to its final included block using
/// `ceil(max) - 1`, without subtracting an inexact floating-point epsilon.
fn inclusive_max_block_at(maximum: Vec3) -> Result<[i32; 3], WorldQueryError> {
    let mut blocks = [0; 3];
    for (index, value) in [maximum.x, maximum.y, maximum.z].into_iter().enumerate() {
        if !value.is_finite() || value < f64::from(i32::MIN) || value > f64::from(i32::MAX) {
            return Err(WorldQueryError::CoordinateOutOfRange);
        }
        let block = value.ceil() - 1.0;
        if block < f64::from(i32::MIN) || block > f64::from(i32::MAX) {
            return Err(WorldQueryError::CoordinateOutOfRange);
        }
        blocks[index] = block as i32;
    }
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two liquid probes have different vertical and horizontal contact margins.
    #[test]
    fn liquid_contact_uses_native_shrink_and_clamps_low_poses_to_their_center() {
        let near_surface = Aabb::player_at(Vec3::new(0.5, 0.5995, 0.5));
        assert!(!liquid_contact(near_surface, [0, 0, 0], true));
        assert!(liquid_contact(near_surface, [0, 0, 0], false));
        let near_side = Aabb::player_at(Vec3::new(1.25, 0.0, 0.5));
        assert!(liquid_contact(near_side, [0, 0, 0], true));
        assert!(!liquid_contact(near_side, [0, 0, 0], false));
        let swimmer = Aabb::player_with_height_at(Vec3::new(0.5, 0.6, 0.5), 0.6);
        assert!(liquid_contact(swimmer, [0, 0, 0], true));
    }
}
