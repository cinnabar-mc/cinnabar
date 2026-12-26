//! The lift of an erupting geyser: potent sulfur under one to four source water blocks.

use crate::{
    Aabb, BlockPhysicsFacts, BlockPhysicsFlags, CollisionWorld, MovementInput, PlayerState,
    SurfaceResponse, Vec3, fluid::is_source,
};

/// Cells searched downward from the feet for a vent, the tallest plume's reach.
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
        let liquid = |facts: BlockPhysicsFacts| {
            facts.flags.contains(BlockPhysicsFlags::WATER)
                || facts.flags.contains(BlockPhysicsFlags::LAVA)
        };
        !liquid(self.primary) && !self.extra.is_some_and(liquid) && self.passable()
    }
}

impl PlayerState {
    /// Whether an erupting vent grants this body the geyser boost on the coming tick. Unlike the
    /// lift, any overlap with the plume below its topmost block counts, whatever lies between.
    #[must_use]
    pub fn in_geyser_plume(&self, input: &MovementInput, world: &impl CollisionWorld) -> bool {
        let body = self.collision_box(self.moving_height(self.hitbox_height(*input)));
        let [low, high] = [body.min, body.max]
            .map(|corner| [corner.x, corner.y, corner.z].map(|axis| axis as f32));
        let first = low.map(|axis| axis.floor() as i32);
        let last = high.map(|axis| (axis.ceil() as i32).saturating_sub(1));
        (first[0]..=last[0]).any(|x| {
            (first[2]..=last[2]).any(|z| {
                let bottom = first[1].saturating_sub(SEARCH_DEPTH);
                world.may_have_surface([x, bottom, z], last[1], SurfaceResponse::Geyser)
                    && (bottom..=last[1]).any(|y| {
                        vent_depth(world, [x, y, z])
                            .is_some_and(|depth| (y + plume_height(depth)) as f32 > low[1])
                    })
            })
        })
    }
}

/// Lifts a boosted body whose centre column holds an erupting vent close enough below it.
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
    if !world.may_have_surface([x, lowest, z], y, SurfaceResponse::Geyser) {
        return None;
    }
    while y > lowest && Cell::read(world, [x, y, z])?.passable() {
        y -= 1;
    }
    let depth = vent_depth(world, [x, y, z])?;
    ((y + plume_height(depth) + 1) as f32 > feet).then_some(depth)
}

/// Blocks from a vent under `depth` water blocks to the top of its boost.
const fn plume_height(depth: usize) -> i32 {
    depth as i32 * (1 + PLUME_PER_WATER_BLOCK)
}

/// Source water blocks over the erupting vent at `vent`, or `None` when it throws no plume.
fn vent_depth(world: &impl CollisionWorld, [x, y, z]: [i32; 3]) -> Option<usize> {
    if Cell::read(world, [x, y, z])?.primary.surface_response != SurfaceResponse::Geyser {
        return None;
    }
    let mut depth = 0;
    while depth < SPEED_LIMITS.len() as i32
        && Cell::read(world, [x, y + depth + 1, z])?.holds_source_water()
    {
        depth += 1;
    }
    (depth > 0 && Cell::read(world, [x, y + depth + 1, z])?.lets_the_plume_out())
        .then_some(depth as usize)
}
