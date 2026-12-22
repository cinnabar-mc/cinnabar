//! The lift of an erupting geyser: potent sulfur under one to four source water blocks.

use crate::{
    Aabb, BlockPhysicsFacts, BlockPhysicsFlags, CollisionWorld, SurfaceResponse, Vec3,
    fluid::is_source,
};

/// Cells searched downward from the feet for the first block with collision.
const SEARCH_DEPTH: i32 = 24;
/// Upward velocity gained each tick below the plume's speed limit.
const LIFT: f32 = 0.2;
/// Speed limit for each depth of water over the vent.
const SPEED_LIMITS: [f32; 4] = [0.4, 0.5, 0.6, 0.7];
/// Plume height above the water surface for each water block over the vent.
const PLUME_PER_WATER_BLOCK: i32 = 5;

/// Material facts of a cell's two block layers.
struct Cell {
    primary: BlockPhysicsFacts,
    extra: Option<BlockPhysicsFacts>,
}

impl Cell {
    fn read(world: &impl CollisionWorld, block: [i32; 3]) -> Option<Self> {
        let mut layers = [None; 2];
        let mut index = 0;
        world
            .visit_block_materials(block, &mut |facts| {
                if let Some(layer) = layers.get_mut(index) {
                    *layer = Some(facts);
                }
                index += 1;
            })
            .ok()?;
        let [primary, extra] = layers;
        Some(Self {
            primary: primary?,
            extra,
        })
    }

    fn passable(&self) -> bool {
        self.primary.flags.contains(BlockPhysicsFlags::PASSABLE)
    }

    fn holds_source_water(&self) -> bool {
        let source_water = |facts: BlockPhysicsFacts| {
            facts.flags.contains(BlockPhysicsFlags::WATER) && is_source(facts)
        };
        source_water(self.primary) || (self.extra.is_some_and(source_water) && self.passable())
    }

    fn lets_the_plume_out(&self) -> bool {
        !is_source(self.primary) && !self.extra.is_some_and(is_source) && self.passable()
    }
}

/// Lifts a body whose centre column holds an erupting vent close enough below it.
///
/// The column shares a chunk with the body's centre, so the tick's identity already covers it.
pub(super) fn lift(world: &impl CollisionWorld, player: Aabb, velocity: &mut Vec3) {
    let Some(depth) = plume_depth(world, player) else {
        return;
    };
    let vertical = velocity.y as f32;
    if vertical < SPEED_LIMITS[depth - 1] {
        velocity.y = f64::from(vertical + LIFT);
    }
}

/// Water blocks over the vent whose plume reaches `player`.
///
/// The search goes far below the body, so a cell that cannot be read yet holds no vent rather
/// than failing the tick.
fn plume_depth(world: &impl CollisionWorld, player: Aabb) -> Option<usize> {
    let centre = |min: f64, max: f64| {
        let min = min as f32;
        ((max as f32 - min) * 0.5 + min).floor() as i32
    };
    let feet = player.min.y as f32;
    let x = centre(player.min.x, player.max.x);
    let z = centre(player.min.z, player.max.z);
    let mut y = feet.floor() as i32;
    let lowest = y - SEARCH_DEPTH;
    let mut cell = Cell::read(world, [x, y, z])?;
    while cell.passable() && y > lowest {
        y -= 1;
        cell = Cell::read(world, [x, y, z])?;
    }
    if cell.primary.surface_response != SurfaceResponse::Geyser {
        return None;
    }
    let mut depth = 0;
    while depth < SPEED_LIMITS.len() as i32
        && Cell::read(world, [x, y + depth + 1, z])?.holds_source_water()
    {
        depth += 1;
    }
    if depth == 0 || !Cell::read(world, [x, y + depth + 1, z])?.lets_the_plume_out() {
        return None;
    }
    let top = y + depth + PLUME_PER_WATER_BLOCK * depth + 1;
    (top as f32 > feet).then_some(depth as usize)
}
