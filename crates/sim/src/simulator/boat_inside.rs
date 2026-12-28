//! What the blocks a boat is inside do to it: bubble columns, honey, cobwebs, powder snow and
//! lily pads.

use crate::{
    Aabb, BlockPhysicsFlags, CollisionWorld, SurfaceResponse, WorldCollisionIdentity,
    WorldQueryError,
};

use super::{
    environment::{self, StuckContact},
    inside::{BUBBLE_DOWN, BUBBLE_UP, COBWEB, HONEY_HORIZONTAL, HONEY_MIN_VERTICAL},
};

const LILY_PAD: f32 = 0.5;

/// Applies the blocks a boat that moved from `start` to `body` is inside to `velocity`, and
/// returns the multiplier that a cobweb or powder snow puts on the next move.
pub(super) fn after_move(
    world: &impl CollisionWorld,
    start: Aabb,
    body: Aabb,
    velocity: &mut [f32; 3],
    identity: &mut WorldCollisionIdentity,
) -> Result<Option<[f32; 3]>, WorldQueryError> {
    let cells = environment::inside_cells(body)?;
    let mut stuck = StuckContact::default();
    let (mut honey, mut lily_pads) = (0, 0);
    visit(world, cells, identity, |block, layers, identity| {
        stuck.merge(StuckContact::of(layers));
        let push = match layers[0].surface_response {
            SurfaceResponse::BubbleUp => BUBBLE_UP,
            SurfaceResponse::BubbleDown => BUBBLE_DOWN,
            SurfaceResponse::Honey => {
                honey += 1;
                return Ok(());
            }
            SurfaceResponse::LilyPad => {
                lily_pads += 1;
                return Ok(());
            }
            _ => return Ok(()),
        };
        // The top of a column does not push boats.
        let above = [block[0], block[1] + 1, block[2]];
        if !environment::probes_air(world, above, identity)? {
            let (step, limit) = push[1];
            let pushed = velocity[1] + step;
            velocity[1] = if step > 0.0 {
                pushed.min(limit)
            } else {
                pushed.max(limit)
            };
        }
        Ok(())
    })?;
    if honey > 0 && !touches_water(world, start, identity)? {
        for _ in 0..honey {
            velocity[0] *= HONEY_HORIZONTAL;
            velocity[1] = velocity[1].max(HONEY_MIN_VERTICAL);
            velocity[2] *= HONEY_HORIZONTAL;
        }
    }
    for _ in 0..lily_pads {
        *velocity = velocity.map(|axis| axis * LILY_PAD);
    }
    // Berry bushes slow no boats.
    Ok(if stuck.cobweb {
        Some(environment::merge_stuck(stuck.snow, COBWEB))
    } else {
        stuck.snow
    })
}

/// Whether `body` touches water.
fn touches_water(
    world: &impl CollisionWorld,
    body: Aabb,
    identity: &mut WorldCollisionIdentity,
) -> Result<bool, WorldQueryError> {
    let cells = (
        environment::block_at(body.min)?,
        environment::block_at(body.max)?,
    );
    let mut touches = false;
    visit(world, cells, identity, |block, layers, _| {
        touches |= layers
            .iter()
            .any(|facts| facts.flags.contains(BlockPhysicsFlags::WATER))
            && crate::fluid::liquid_contact(body, block, true);
        Ok(())
    })?;
    Ok(touches)
}

/// Reads the layers of every cell between two corners, in x, y, z order.
fn visit(
    world: &impl CollisionWorld,
    (low, high): ([i32; 3], [i32; 3]),
    identity: &mut WorldCollisionIdentity,
    mut read: impl FnMut(
        [i32; 3],
        &[crate::BlockPhysicsFacts],
        &mut WorldCollisionIdentity,
    ) -> Result<(), WorldQueryError>,
) -> Result<(), WorldQueryError> {
    for x in low[0]..=high[0] {
        for y in low[1]..=high[1] {
            for z in low[2]..=high[2] {
                let mut reads = None;
                let layers = world.sample_layers([x, y, z], &mut reads)?;
                if let Some(reads) = reads {
                    identity.merge_in_place(&reads)?;
                }
                read([x, y, z], layers.as_ref(), identity)?;
            }
        }
    }
    Ok(())
}
